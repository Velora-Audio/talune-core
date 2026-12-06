use crate::adaptive::Meter;
use crate::cache::PartWriter;
use crate::stream::http::client;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const MAX_SEGMENT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FETCH_ATTEMPTS: usize = 3;
const NETWORK_RETRY_WINDOW: Duration = Duration::from_secs(10);
const NETWORK_BACKOFF_BASE: Duration = Duration::from_millis(250);
const NETWORK_BACKOFF_MAX: Duration = Duration::from_secs(2);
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
    Status { status: u16, segment: Option<usize> },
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
            FetchError::Status { status, segment } => match segment {
                Some(index) => write!(formatter, "status {status} no segmento {index}"),
                None => write!(formatter, "status {status}"),
            },
            FetchError::TooLarge(bytes) => write!(formatter, "segmento grande demais: {bytes}"),
            FetchError::Cancelled => formatter.write_str("cancelado"),
        }
    }
}

impl std::error::Error for FetchError {}

pub struct SegmentFetcher;

type FetchFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, FetchError>> + Send>>;
type Fetcher = Arc<dyn Fn(String, Arc<AtomicBool>, Option<usize>) -> FetchFuture + Send + Sync>;

fn network_fetch(url: String, cancel: Arc<AtomicBool>, segment: Option<usize>) -> FetchFuture {
    Box::pin(async move { fetch_with_retry(&url, &cancel, segment).await })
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
        let fetch: Fetcher = Arc::new(move |_url, _cancel, segment| {
            let segments = segments.clone();
            Box::pin(async move {
                let index = segment.ok_or(FetchError::Status {
                    status: 404,
                    segment: None,
                })?;
                match segments.get(index) {
                    Some(bytes) if bytes.is_empty() => std::future::pending().await,
                    Some(bytes) => Ok(bytes.clone()),
                    None => Err(FetchError::Status {
                        status: 404,
                        segment: Some(index),
                    }),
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
                match fetch(url.clone(), cancel.clone(), Some(index)).await {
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
    let mut meter = Meter::new();
    fetch_bytes_observed(url, &mut meter).await
}

pub async fn fetch_bytes_observed(url: &str, meter: &mut Meter) -> Result<Vec<u8>, FetchError> {
    let started = Instant::now();
    let result = fetch_with_retry(url, &AtomicBool::new(false), None).await;
    if let Ok(bytes) = &result {
        meter.observe(bytes.len() as u64, started.elapsed().as_secs_f64());
    }
    result
}

async fn fetch_with_retry(
    url: &str,
    cancel: &AtomicBool,
    segment: Option<usize>,
) -> Result<Vec<u8>, FetchError> {
    let deadline = tokio::time::Instant::now() + NETWORK_RETRY_WINDOW;
    let mut network_attempt = 0u32;
    let mut rate_attempts = 0usize;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(FetchError::Cancelled);
        }
        match fetch_once(url, segment).await {
            Ok(bytes) => return Ok(bytes),
            Err(FetchError::RateLimited(seconds)) => {
                if rate_attempts + 1 == MAX_FETCH_ATTEMPTS {
                    return Err(FetchError::RateLimited(seconds));
                }
                rate_attempts += 1;
                let wait = seconds.unwrap_or(1).min(10);
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
            Err(error)
                if matches!(
                    error,
                    FetchError::Network(_)
                        | FetchError::Status {
                            status: 500..=599,
                            ..
                        }
                ) =>
            {
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    return Err(error);
                }
                let backoff = NETWORK_BACKOFF_BASE
                    .saturating_mul(1u32 << network_attempt.min(16))
                    .min(NETWORK_BACKOFF_MAX);
                let jitter = Duration::from_millis(rand::random::<u64>() % 50);
                let wait = (backoff + jitter).min(deadline - now);
                tokio::time::sleep(wait).await;
                network_attempt = network_attempt.saturating_add(1);
            }
            Err(error) => return Err(error),
        }
    }
}

async fn fetch_once(url: &str, segment: Option<usize>) -> Result<Vec<u8>, FetchError> {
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
        if status == 404 {
            return Err(FetchError::Status { status, segment });
        }
        return Err(FetchError::Status {
            status,
            segment: None,
        });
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
    use std::sync::atomic::AtomicUsize;

    const SECRET: &str = "signed-secret-token";

    fn response(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn response_server(responses: &[&str]) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let responses: Vec<String> = responses.iter().map(|value| (*value).to_string()).collect();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 1024];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (port, hits)
    }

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

    fn cutting_server(cut: Duration) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            let until = std::time::Instant::now() + cut;
            loop {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if std::time::Instant::now() < until {
                    drop(stream);
                    continue;
                }
                let mut buffer = [0u8; 1024];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(response("200 OK", "", "ok").as_bytes());
                break;
            }
        });
        port
    }

    #[tokio::test]
    async fn send_error_strips_the_signed_query() {
        let url = format!("http://127.0.0.1:{}/seg.m4s?token={SECRET}", closed_port());
        let raw = client().get(&url).send().await.expect_err("send");
        assert!(raw.to_string().contains(SECRET), "{raw}");
        let error = fetch_once(&url, None).await.expect_err("fetch");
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
        let error = fetch_once(&url, None).await.expect_err("fetch");
        let text = error.to_string();
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains("token="), "{text}");
    }

    #[tokio::test]
    async fn segment_404_reports_the_index_without_the_url() {
        let not_found = response("404 Not Found", "", "");
        let (port, hits) = response_server(&[&not_found]);
        let url = format!("http://127.0.0.1:{port}/seg.m4s?token={SECRET}");
        let error = fetch_with_retry(&url, &AtomicBool::new(false), Some(7))
            .await
            .expect_err("404");
        assert_eq!(
            error,
            FetchError::Status {
                status: 404,
                segment: Some(7)
            }
        );
        let text = error.to_string();
        assert!(text.contains('7'), "{text}");
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn segment_rate_limit_retries_after_the_header() {
        let limited = response("429 Too Many Requests", "Retry-After: 0\r\n", "");
        let ok = response("200 OK", "", "ok");
        let (port, hits) = response_server(&[&limited, &ok]);
        let url = format!("http://127.0.0.1:{port}/seg.m4s?token={SECRET}");
        let bytes = fetch_with_retry(&url, &AtomicBool::new(false), Some(0))
            .await
            .expect("retry succeeded");
        assert_eq!(bytes, b"ok");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn expired_segment_statuses_stay_expired() {
        for status in ["403 Forbidden", "410 Gone"] {
            let expired = response(status, "", "");
            let (port, hits) = response_server(&[&expired]);
            let url = format!("http://127.0.0.1:{port}/seg.m4s?token={SECRET}");
            let error = fetch_with_retry(&url, &AtomicBool::new(false), Some(1))
                .await
                .expect_err("expired");
            assert_eq!(error, FetchError::Expired);
            assert_eq!(hits.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn segment_persistent_rate_limit_stops_after_three_attempts() {
        let limited = response("429 Too Many Requests", "Retry-After: 0\r\n", "");
        let (port, hits) = response_server(&[&limited, &limited, &limited]);
        let url = format!("http://127.0.0.1:{port}/seg.m4s?token={SECRET}");
        let error = fetch_with_retry(&url, &AtomicBool::new(false), Some(0))
            .await
            .expect_err("still limited");
        assert_eq!(error, FetchError::RateLimited(Some(0)));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn network_retry_survives_a_multi_second_cut() {
        let url = format!(
            "http://127.0.0.1:{}/seg.m4s?token={SECRET}",
            cutting_server(Duration::from_millis(2_500))
        );
        let started = std::time::Instant::now();
        let bytes = fetch_with_retry(&url, &AtomicBool::new(false), Some(0))
            .await
            .expect("recovery after the cut");
        let elapsed = started.elapsed();
        assert_eq!(bytes, b"ok");
        assert!(elapsed < NETWORK_RETRY_WINDOW, "{elapsed:?}");
    }
}
