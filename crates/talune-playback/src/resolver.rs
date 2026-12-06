use crate::adaptive::Meter;
use crate::quality::{ladder, next_lower};
use crate::stream::{FetchError, StreamMode, StreamSource, StreamUnsupported};
use crate::{decode_cached, prepare_with_meter};
use anyhow::anyhow;
use std::sync::Arc;
use talune_api::{Ceiling, PlaybackError, V1Client};
use talune_player::{
    DecodedSource, LoadFuture, OpenFuture, RadioFuture, Resolver, Source, SourceError,
};

const RADIO_LIMIT: u32 = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamFallback {
    Unsupported(String),
    Transport(String),
    Decode(String),
}

impl StreamFallback {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "unsupported",
            Self::Transport(_) => "transport",
            Self::Decode(_) => "decode",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Unsupported(detail) | Self::Transport(detail) | Self::Decode(detail) => detail,
        }
    }
}

impl std::fmt::Display for StreamFallback {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.kind(), self.detail())
    }
}

pub type FallbackSink = Arc<dyn Fn(StreamFallback) + Send + Sync>;

pub struct TidalResolver {
    client: V1Client,
    legacy: bool,
    mode: StreamMode,
    ceiling: Option<Ceiling>,
    fallback_sink: Option<FallbackSink>,
}

impl TidalResolver {
    pub fn new(client: V1Client, legacy: bool) -> Self {
        Self {
            client,
            legacy,
            mode: StreamMode::Buffered,
            ceiling: None,
            fallback_sink: None,
        }
    }

    pub fn with_mode(mut self, mode: StreamMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_ceiling(mut self, ceiling: Ceiling) -> Self {
        self.ceiling = Some(ceiling);
        self
    }

    pub fn with_fallback_sink(mut self, sink: FallbackSink) -> Self {
        self.fallback_sink = Some(sink);
        self
    }
}

impl Resolver for TidalResolver {
    fn load(&self, track_id: i64, quality: &str) -> LoadFuture {
        let client = self.client.clone();
        let quality = ladder(quality, self.ceiling.as_ref())
            .first()
            .copied()
            .unwrap_or(quality)
            .to_string();
        let legacy = self.legacy;
        Box::pin(async move {
            if legacy {
                return Err(anyhow::Error::new(PlaybackError::Encrypted));
            }
            let mut meter = Meter::new();
            let prepared = prepare_with_meter(&client, track_id, &quality, &mut meter).await?;
            tokio::task::spawn_blocking(move || decode_cached(&prepared.path))
                .await
                .map_err(|error| anyhow!("decode: {error}"))?
        })
    }

    fn open(&self, track_id: i64, quality: &str) -> OpenFuture {
        let client = self.client.clone();
        let mut current = ladder(quality, self.ceiling.as_ref())
            .first()
            .copied()
            .unwrap_or(quality)
            .to_string();
        let legacy = self.legacy;
        let mode = self.mode;
        let fallback_sink = self.fallback_sink.clone();
        Box::pin(async move {
            if legacy {
                return Err(anyhow::Error::new(PlaybackError::Encrypted));
            }
            let mut meter = Meter::new();
            let mut adaptive_used = false;
            loop {
                let result = if mode == StreamMode::Buffered {
                    buffered_open(client.clone(), track_id, &current, &mut meter).await
                } else {
                    match StreamSource::open_with_meter(
                        client.clone(),
                        track_id,
                        &current,
                        false,
                        &mut meter,
                    )
                    .await
                    {
                        Ok(source) => Ok(Box::new(source) as Box<dyn Source>),
                        Err(error) => match stream_fallback(&error) {
                            Some(fallback) => {
                                if let Some(sink) = &fallback_sink {
                                    sink(fallback);
                                }
                                buffered_open(client.clone(), track_id, &current, &mut meter).await
                            }
                            None => Err(error),
                        },
                    }
                };
                match result {
                    Ok(source) => return Ok(source),
                    Err(error) if denied(&error) => {
                        if let Some(next) = next_lower(&current) {
                            current = next.to_string();
                            continue;
                        }
                        return Err(error);
                    }
                    Err(error) => {
                        if !adaptive_used && stream_fallback(&error).is_some() {
                            if let Some(lower) = meter.suggested_quality(&current) {
                                current = lower.to_string();
                                adaptive_used = true;
                                continue;
                            }
                        }
                        return Err(error);
                    }
                }
            }
        })
    }

    fn radio(&self, seed: i64) -> RadioFuture {
        let client = self.client.clone();
        Box::pin(async move { client.track_radio(seed, RADIO_LIMIT).await })
    }

    fn open_buffered(&self, track_id: i64, quality: &str) -> OpenFuture {
        let client = self.client.clone();
        let mut current = ladder(quality, self.ceiling.as_ref())
            .first()
            .copied()
            .unwrap_or(quality)
            .to_string();
        let legacy = self.legacy;
        Box::pin(async move {
            if legacy {
                return Err(anyhow::Error::new(PlaybackError::Encrypted));
            }
            let mut meter = Meter::new();
            let mut adaptive_used = false;
            loop {
                match buffered_open(client.clone(), track_id, &current, &mut meter).await {
                    Ok(source) => return Ok(source),
                    Err(error) if denied(&error) => {
                        if let Some(next) = next_lower(&current) {
                            current = next.to_string();
                            continue;
                        }
                        return Err(error);
                    }
                    Err(error) => {
                        if !adaptive_used && stream_fallback(&error).is_some() {
                            if let Some(lower) = meter.suggested_quality(&current) {
                                current = lower.to_string();
                                adaptive_used = true;
                                continue;
                            }
                        }
                        return Err(error);
                    }
                }
            }
        })
    }
}

async fn buffered_open(
    client: V1Client,
    track_id: i64,
    quality: &str,
    meter: &mut Meter,
) -> anyhow::Result<Box<dyn Source>> {
    let prepared = prepare_with_meter(&client, track_id, quality, meter).await?;
    let quality = prepared.quality.clone();
    let decoded = tokio::task::spawn_blocking(move || decode_cached(&prepared.path))
        .await
        .map_err(|error| anyhow!("decode: {error}"))??;
    Ok(Box::new(DecodedSource::with_quality(
        Arc::new(decoded),
        quality,
    )))
}

fn denied(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<PlaybackError>(),
        Some(PlaybackError::Preview | PlaybackError::TierTooLow)
    )
}

fn stream_fallback(error: &anyhow::Error) -> Option<StreamFallback> {
    if let Some(unsupported) = error.downcast_ref::<StreamUnsupported>() {
        return Some(StreamFallback::Unsupported(unsupported.to_string()));
    }
    if let Some(fetch) = error.downcast_ref::<FetchError>() {
        return match fetch {
            FetchError::Network(detail) => Some(StreamFallback::Transport(detail.clone())),
            FetchError::Expired | FetchError::Status { .. } | FetchError::TooLarge(_) => {
                Some(StreamFallback::Transport(fetch.to_string()))
            }
            FetchError::RateLimited(_) | FetchError::Cancelled => None,
        };
    }
    if let Some(source) = error.downcast_ref::<SourceError>() {
        return match source {
            SourceError::Network(detail) => Some(StreamFallback::Transport(detail.clone())),
            SourceError::Decode(detail) => Some(StreamFallback::Decode(detail.clone())),
            SourceError::RateLimited | SourceError::Cancelled => None,
        };
    }
    if let Some(playback) = error.downcast_ref::<PlaybackError>() {
        return match playback {
            PlaybackError::Other(_) => Some(StreamFallback::Transport(playback.to_string())),
            _ => None,
        };
    }
    Some(StreamFallback::Decode(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn refused_openapi_base() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                drop(stream);
            }
        });
        format!("http://127.0.0.1:{port}/v2")
    }

    #[test]
    fn defaults_to_buffered_mode() {
        let resolver = TidalResolver::new(V1Client::new("token".to_string(), "BR"), false);
        assert_eq!(resolver.mode, StreamMode::Buffered);
    }

    #[tokio::test]
    async fn legacy_flag_is_refused() {
        let resolver = TidalResolver::new(V1Client::new("token".to_string(), "BR"), true);
        let error = match resolver.open(1, "LOSSLESS").await {
            Ok(_) => panic!("modo legado deve recusar"),
            Err(error) => error,
        };
        assert!(matches!(
            error.downcast_ref::<PlaybackError>(),
            Some(PlaybackError::Encrypted)
        ));
    }

    #[tokio::test]
    async fn drm_refusal_does_not_walk_the_quality_ladder() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let body = r#"{"licenseUrl":"https://example.invalid/license"}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let track_id = i64::from(rand::random::<u32>()) + 1_000_000_000;
        let client = V1Client::with_base_url("token".to_string(), "BR", base)
            .expect("base")
            .with_openapi_base_url(refused_openapi_base())
            .expect("openapi base");
        let resolver = TidalResolver::new(client, false);
        let error = match resolver.open(track_id, "HI_RES_LOSSLESS").await {
            Ok(_) => panic!("DRM deve recusar"),
            Err(error) => error,
        };
        assert!(matches!(
            error.downcast_ref::<PlaybackError>(),
            Some(PlaybackError::DrmUnavailable)
        ));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn streaming_falls_back_to_buffered_for_bts() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let manifest = STANDARD.encode(format!(
            r#"{{"urls":["{base}/audio"],"codecs":"flac","mimeType":"audio/flac"}}"#
        ));
        let body = format!(
            r#"{{"trackId":1,"audioQuality":"LOSSLESS","audioMode":"STEREO","assetPresentation":"FULL","manifestMimeType":"application/vnd.tidal.bts","manifest":"{manifest}","licenseUrl":null}}"#
        );
        let tone = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/tone.flac"
        ))
        .expect("tone");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_string();
                recorded
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(path.clone());
                let (content_type, body) = if path == "/audio" {
                    ("audio/flac", tone.as_slice())
                } else {
                    ("application/json", body.as_bytes())
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.write_all(body).await;
            }
        });

        let track_id = i64::from(rand::random::<u32>()) + 1_000_000_000;
        let client = V1Client::with_base_url("token".to_string(), "BR", base)
            .expect("base")
            .with_openapi_base_url(refused_openapi_base())
            .expect("openapi base");
        let fallbacks = Arc::new(Mutex::new(Vec::new()));
        let sink = fallbacks.clone();
        let resolver = TidalResolver::new(client, false)
            .with_mode(StreamMode::Streaming)
            .with_fallback_sink(Arc::new(move |fallback| {
                sink.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(fallback);
            }));
        let source = resolver
            .open(track_id, "LOSSLESS")
            .await
            .expect("BTS deve abrir pelo caminho Buffered");

        assert_eq!(source.format().sample_rate, 44_100);
        let recorded = fallbacks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].kind(), "unsupported");
        let paths = requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(
            paths
                .iter()
                .filter(|path| path.contains("playbackinfopostpaywall"))
                .count()
                >= 2,
            "playbackinfo não foi repetido no fallback: {paths:?}"
        );
        assert!(
            paths.iter().any(|path| path == "/audio"),
            "o fallback não baixou o áudio BTS: {paths:?}"
        );
    }

    #[tokio::test]
    async fn adaptive_retry_steps_down_after_slow_download() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let tone = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/tone.flac"
        ))
        .expect("tone");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let serve_base = base.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let line = String::from_utf8_lossy(&buffer[..read])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                recorded
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(line.clone());
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                if path.contains("playbackinfo") {
                    let quality = line
                        .split("audioquality=")
                        .nth(1)
                        .and_then(|rest| rest.split(['&', ' ']).next())
                        .map(|value| value.to_ascii_uppercase())
                        .filter(|value| value == "HIGH" || value == "LOSSLESS")
                        .unwrap_or_else(|| "LOSSLESS".to_string());
                    let manifest = STANDARD.encode(format!(
                        r#"{{"urls":["{serve_base}/audio-{quality}"],"codecs":"flac","mimeType":"audio/flac"}}"#
                    ));
                    let body = format!(
                        r#"{{"trackId":1,"audioQuality":"{quality}","audioMode":"STEREO","assetPresentation":"FULL","manifestMimeType":"application/vnd.tidal.bts","manifest":"{manifest}","licenseUrl":null}}"#
                    );
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                } else if path == "/audio-LOSSLESS" {
                    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                    let body = vec![b'x'; 8_000];
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/flac\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                } else if path == "/audio-HIGH" {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/flac\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        tone.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&tone).await;
                } else {
                    let body = r#"{"status":404}"#;
                    let response = format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            }
        });

        let track_id = i64::from(rand::random::<u32>()) + 1_000_000_000;
        let client = V1Client::with_base_url("token".to_string(), "BR", base)
            .expect("base")
            .with_openapi_base_url(refused_openapi_base())
            .expect("openapi base");
        let resolver = TidalResolver::new(client, false);
        let source = resolver
            .open(track_id, "LOSSLESS")
            .await
            .expect("vazão baixa deve derrubar para HIGH");
        assert_eq!(source.served_quality(), Some("HIGH"));

        let paths = requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let playback: Vec<&String> = paths
            .iter()
            .filter(|path| path.contains("playbackinfo"))
            .collect();
        assert_eq!(
            playback.len(),
            2,
            "tentativa adaptativa deve ser única: {paths:?}"
        );
        assert!(
            playback[0].contains("audioquality=LOSSLESS"),
            "primeira tentativa em LOSSLESS: {paths:?}"
        );
        assert!(
            playback[1].contains("audioquality=HIGH"),
            "segunda tentativa em HIGH: {paths:?}"
        );
        assert_eq!(
            paths
                .iter()
                .filter(|path| path.contains("/audio-LOSSLESS"))
                .count(),
            1,
            "{paths:?}"
        );
        assert_eq!(
            paths
                .iter()
                .filter(|path| path.contains("/audio-HIGH"))
                .count(),
            1,
            "{paths:?}"
        );
    }

    #[tokio::test]
    async fn ceiling_caps_the_requested_quality() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let seen = Arc::new(Mutex::new(String::new()));
        let captured = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let line = String::from_utf8_lossy(&buffer[..read])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                *captured
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = line;
                let body = r#"{"subStatus":4005}"#;
                let response = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let track_id = i64::from(rand::random::<u32>()) + 1_000_000_000;
        let client = V1Client::with_base_url("token".to_string(), "BR", base)
            .expect("base")
            .with_openapi_base_url(refused_openapi_base())
            .expect("openapi base");
        let ceiling = Ceiling::new(talune_api::parse_quality("LOSSLESS"));
        let resolver = TidalResolver::new(client, false).with_ceiling(ceiling);
        let _ = resolver.load(track_id, "HI_RES_LOSSLESS").await;

        let line = seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert!(
            line.contains("audioquality=LOSSLESS"),
            "qualidade pedida não foi limitada pelo teto: {line}"
        );
    }

    #[test]
    fn stream_fallback_classifies_recoverable_failures() {
        let unsupported = anyhow::Error::new(StreamUnsupported("não é DASH".to_string()));
        assert_eq!(
            stream_fallback(&unsupported),
            Some(StreamFallback::Unsupported("não é DASH".to_string()))
        );

        let network = anyhow::Error::new(FetchError::Network("reset".to_string()));
        assert_eq!(
            stream_fallback(&network),
            Some(StreamFallback::Transport("reset".to_string()))
        );

        let expired = anyhow::Error::new(FetchError::Expired);
        assert!(matches!(
            stream_fallback(&expired),
            Some(StreamFallback::Transport(_))
        ));

        let decode = anyhow::Error::new(SourceError::Decode("probe falhou".to_string()));
        assert_eq!(
            stream_fallback(&decode),
            Some(StreamFallback::Decode("probe falhou".to_string()))
        );

        let other = anyhow!("erro não classificado");
        assert!(matches!(
            stream_fallback(&other),
            Some(StreamFallback::Decode(_))
        ));
    }

    #[test]
    fn terminal_stream_errors_never_fall_back() {
        for error in [
            PlaybackError::TierTooLow,
            PlaybackError::Preview,
            PlaybackError::DrmUnavailable,
            PlaybackError::Encrypted,
            PlaybackError::CredentialRevoked,
            PlaybackError::RateLimited(Some(2)),
        ] {
            let error = anyhow::Error::new(error);
            assert_eq!(stream_fallback(&error), None, "{error}");
        }
        for error in [FetchError::RateLimited(Some(2)), FetchError::Cancelled] {
            let error = anyhow::Error::new(error);
            assert_eq!(stream_fallback(&error), None, "{error}");
        }
    }
}
