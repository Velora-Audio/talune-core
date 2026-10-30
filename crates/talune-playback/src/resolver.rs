use crate::quality::{ladder, next_lower};
use crate::stream::{StreamMode, StreamSource, StreamUnsupported};
use crate::{decode_cached, prepare, prepare_legacy};
use anyhow::anyhow;
use std::sync::Arc;
use talune_api::{Ceiling, PlaybackError, V1Client};
use talune_player::{DecodedSource, LoadFuture, OpenFuture, RadioFuture, Resolver, Source};

const RADIO_LIMIT: u32 = 20;

pub struct TidalResolver {
    client: V1Client,
    legacy: bool,
    mode: StreamMode,
    ceiling: Option<Ceiling>,
}

impl TidalResolver {
    pub fn new(client: V1Client, legacy: bool) -> Self {
        Self {
            client,
            legacy,
            mode: StreamMode::Buffered,
            ceiling: None,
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
            let path = if legacy {
                prepare_legacy(&client, track_id, &quality).await?
            } else {
                prepare(&client, track_id, &quality).await?
            };
            tokio::task::spawn_blocking(move || decode_cached(&path))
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
        Box::pin(async move {
            loop {
                let result = if mode == StreamMode::Buffered {
                    buffered_open(client.clone(), legacy, track_id, &current).await
                } else {
                    match StreamSource::open(client.clone(), track_id, &current, legacy).await {
                        Ok(source) => Ok(Box::new(source) as Box<dyn Source>),
                        Err(error) if error.downcast_ref::<StreamUnsupported>().is_some() => {
                            buffered_open(client.clone(), legacy, track_id, &current).await
                        }
                        Err(error) => Err(error),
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
                    Err(error) => return Err(error),
                }
            }
        })
    }

    fn radio(&self, seed: i64) -> RadioFuture {
        let client = self.client.clone();
        Box::pin(async move { client.track_radio(seed, RADIO_LIMIT).await })
    }
}

async fn buffered_open(
    client: V1Client,
    legacy: bool,
    track_id: i64,
    quality: &str,
) -> anyhow::Result<Box<dyn Source>> {
    let path = if legacy {
        prepare_legacy(&client, track_id, quality).await?
    } else {
        prepare(&client, track_id, quality).await?
    };
    let decoded = tokio::task::spawn_blocking(move || decode_cached(&path))
        .await
        .map_err(|error| anyhow!("decode: {error}"))??;
    Ok(Box::new(DecodedSource::new(Arc::new(decoded))))
}

fn denied(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<PlaybackError>(),
        Some(PlaybackError::Preview | PlaybackError::TierTooLow)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn defaults_to_buffered_mode() {
        let resolver = TidalResolver::new(V1Client::new("token".to_string(), "BR"), false);
        assert_eq!(resolver.mode, StreamMode::Buffered);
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
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let track_id = i64::from(rand::random::<u32>()) + 1_000_000_000;
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base");
        let resolver = TidalResolver::new(client, false).with_mode(StreamMode::Streaming);
        let error = resolver
            .open(track_id, "LOSSLESS")
            .await
            .err()
            .expect("BTS não pode abrir em streaming");

        assert!(
            hits.load(Ordering::SeqCst) >= 2,
            "o fallback não pediu playbackinfo de novo"
        );
        assert!(
            error.downcast_ref::<StreamUnsupported>().is_none(),
            "o erro de streaming vazou em vez de cair para Buffered"
        );
    }
}
