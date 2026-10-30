use crate::cache::PartWriter;
use crate::stream::http::client;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const MAX_SEGMENT_BYTES: u64 = 64 * 1024 * 1024;
const SEGMENT_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct FetchPlan {
    pub init_url: String,
    pub segment_urls: Vec<String>,
    pub segment_starts: Vec<f64>,
    pub total_seconds: Option<f64>,
    pub actual_quality: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    Network(String),
    Expired,
    RateLimited(Option<u64>),
    Status(u16),
    TooLarge(u64),
    Cancelled,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Network(message) => write!(formatter, "rede: {message}"),
            FetchError::Expired => formatter.write_str("url expirada"),
            FetchError::RateLimited(seconds) => match seconds {
                Some(seconds) => write!(formatter, "rate limited: {seconds}s"),
                None => formatter.write_str("rate limited"),
            },
            FetchError::Status(status) => write!(formatter, "status {status}"),
            FetchError::TooLarge(bytes) => write!(formatter, "segmento grande demais: {bytes}"),
            FetchError::Cancelled => formatter.write_str("cancelado"),
        }
    }
}

impl std::error::Error for FetchError {}

pub struct SegmentFetcher;

type FetchFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, FetchError>> + Send>>;
type Fetcher = Arc<dyn Fn(String, Arc<AtomicBool>) -> FetchFuture + Send + Sync>;

fn network_fetch(url: String, cancel: Arc<AtomicBool>) -> FetchFuture {
    Box::pin(async move { fetch_with_retry(&url, &cancel).await })
}

impl SegmentFetcher {
    pub fn spawn(
        runtime: &tokio::runtime::Handle,
        plan: FetchPlan,
        start_index: usize,
        writer: Option<Arc<Mutex<Option<PartWriter>>>>,
        cancel: Arc<AtomicBool>,
    ) -> (mpsc::Receiver<Result<Vec<u8>, FetchError>>, JoinHandle<()>) {
        Self::spawn_with(
            runtime,
            plan,
            start_index,
            writer,
            cancel,
            Arc::new(network_fetch),
        )
    }

    #[cfg(test)]
    pub(crate) fn spawn_memory(
        runtime: &tokio::runtime::Handle,
        plan: FetchPlan,
        start_index: usize,
        cancel: Arc<AtomicBool>,
        segments: Arc<Vec<Vec<u8>>>,
    ) -> (mpsc::Receiver<Result<Vec<u8>, FetchError>>, JoinHandle<()>) {
        let fetch: Fetcher = Arc::new(move |url, _cancel| {
            let segments = segments.clone();
            Box::pin(async move {
                let index = url
                    .rsplit('/')
                    .next()
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or(FetchError::Status(404))?;
                match segments.get(index) {
                    Some(bytes) if bytes.is_empty() => std::future::pending().await,
                    Some(bytes) => Ok(bytes.clone()),
                    None => Err(FetchError::Status(404)),
                }
            })
        });
        Self::spawn_with(runtime, plan, start_index, None, cancel, fetch)
    }

    fn spawn_with(
        runtime: &tokio::runtime::Handle,
        plan: FetchPlan,
        start_index: usize,
        writer: Option<Arc<Mutex<Option<PartWriter>>>>,
        cancel: Arc<AtomicBool>,
        fetch: Fetcher,
    ) -> (mpsc::Receiver<Result<Vec<u8>, FetchError>>, JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(3);
        let task = runtime.spawn(async move {
            let mut completed = true;
            for index in start_index..plan.segment_urls.len() {
                if cancel.load(Ordering::SeqCst) {
                    completed = false;
                    break;
                }
                let Some(url) = plan.segment_urls.get(index) else {
                    completed = false;
                    break;
                };
                match fetch(url.clone(), cancel.clone()).await {
                    Ok(bytes) => {
                        if let Some(writer) = &writer {
                            if let Ok(mut guard) = writer.lock() {
                                if let Some(writer) = guard.as_mut() {
                                    let _ = writer.append(&bytes);
                                }
                            }
                        }
                        if tx.send(Ok(bytes)).await.is_err() {
                            completed = false;
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                        completed = false;
                        break;
                    }
                }
            }
            if let Some(writer) = writer {
                if let Ok(mut guard) = writer.lock() {
                    if let Some(writer) = guard.take() {
                        if completed {
                            let _ = writer.commit("m4a");
                        } else {
                            let mut writer = writer;
                            writer.invalidate();
                        }
                    }
                }
            }
        });
        (rx, task)
    }
}

pub async fn fetch_bytes(url: &str) -> Result<Vec<u8>, FetchError> {
    fetch_with_retry(url, &AtomicBool::new(false)).await
}

async fn fetch_with_retry(url: &str, cancel: &AtomicBool) -> Result<Vec<u8>, FetchError> {
    let mut last = FetchError::Network("sem tentativa".to_string());
    for attempt in 0..3 {
        if cancel.load(Ordering::SeqCst) {
            return Err(FetchError::Cancelled);
        }
        match fetch_once(url).await {
            Ok(bytes) => return Ok(bytes),
            Err(FetchError::RateLimited(seconds)) => {
                last = FetchError::RateLimited(seconds);
                let wait = seconds.unwrap_or(1).min(10);
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
            Err(error @ (FetchError::Network(_) | FetchError::Status(500..=599))) => {
                last = error;
                let backoff = 250u64 << attempt;
                let jitter = rand::random::<u64>() % 50;
                tokio::time::sleep(Duration::from_millis(backoff + jitter)).await;
            }
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

async fn fetch_once(url: &str) -> Result<Vec<u8>, FetchError> {
    let response = client().get(url).send().await.map_err(network_error)?;
    let status = response.status().as_u16();
    if status == 403 || status == 410 {
        return Err(FetchError::Expired);
    }
    if status == 429 {
        let seconds = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        return Err(FetchError::RateLimited(seconds));
    }
    if !(200..300).contains(&status) {
        return Err(FetchError::Status(status));
    }
    if let Some(length) = response.content_length() {
        if length > MAX_SEGMENT_BYTES {
            return Err(FetchError::TooLarge(length));
        }
    }
    let bytes = tokio::time::timeout(SEGMENT_DEADLINE, response.bytes())
        .await
        .map_err(|_| FetchError::Network("timeout do segmento".to_string()))?
        .map_err(network_error)?;
    if bytes.len() as u64 > MAX_SEGMENT_BYTES {
        return Err(FetchError::TooLarge(bytes.len() as u64));
    }
    Ok(bytes.to_vec())
}

fn network_error(error: reqwest::Error) -> FetchError {
    FetchError::Network(error.without_url().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const SECRET: &str = "signed-secret-token";

    fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        port
    }

    fn truncated_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 1024];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nContent-Type: audio/mp4\r\n\r\nabc",
                );
            }
        });
        port
    }

    #[tokio::test]
    async fn send_error_strips_the_signed_query() {
        let url = format!("http://127.0.0.1:{}/seg.m4s?token={SECRET}", closed_port());
        let raw = client().get(&url).send().await.expect_err("send");
        assert!(raw.to_string().contains(SECRET), "{raw}");
        let error = fetch_once(&url).await.expect_err("fetch");
        let text = error.to_string();
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains("token="), "{text}");
    }

    #[tokio::test]
    async fn body_error_strips_the_signed_query() {
        let url = format!(
            "http://127.0.0.1:{}/seg.m4s?token={SECRET}",
            truncated_server()
        );
        let error = fetch_once(&url).await.expect_err("fetch");
        let text = error.to_string();
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains("token="), "{text}");
    }
}
