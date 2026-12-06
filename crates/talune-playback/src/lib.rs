use crate::adaptive::Meter;
use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use talune_api::{PlaybackInfo, V1Client};

pub mod adaptive;
pub mod cache;
pub mod dash;
pub mod quality;
pub mod queue;
pub mod resolver;
pub mod stream;

pub use queue::Queue;
pub use stream::decode::{decode_reader, PcmDecoder};
pub use talune_player::shuffle_tracks;
pub use talune_player::Decoded;

pub async fn playback_manifest(
    client: &V1Client,
    track_id: i64,
    quality: &str,
) -> Result<PlaybackInfo> {
    let formats = quality::manifest_formats(quality);
    match client.track_manifests(track_id, &formats).await {
        Ok(info) => Ok(info),
        Err(error) if fallback_to_playback_info(&error) => client
            .playback_info(track_id, quality)
            .await
            .map_err(anyhow::Error::new),
        Err(error) => Err(anyhow::Error::new(error)),
    }
}

fn fallback_to_playback_info(error: &talune_api::PlaybackError) -> bool {
    !matches!(error, talune_api::PlaybackError::RateLimited(_))
}

pub struct Prepared {
    pub path: PathBuf,
    pub quality: String,
}

pub async fn prepare(client: &V1Client, track_id: i64, quality: &str) -> Result<Prepared> {
    let mut meter = Meter::new();
    prepare_with_meter(client, track_id, quality, &mut meter).await
}

pub async fn prepare_with_meter(
    client: &V1Client,
    track_id: i64,
    quality: &str,
    meter: &mut Meter,
) -> Result<Prepared> {
    if let Some(path) = cache::find(track_id, quality)? {
        return Ok(Prepared {
            path,
            quality: quality.to_string(),
        });
    }

    let info = playback_manifest(client, track_id, quality).await?;
    info.ensure_clear()?;
    ensure_full_track(&info)?;

    let actual_quality = info.audio_quality.as_deref().unwrap_or(quality);
    if actual_quality != quality {
        if let Some(path) = cache::find(track_id, actual_quality)? {
            return Ok(Prepared {
                path,
                quality: actual_quality.to_string(),
            });
        }
    }

    let http = crate::stream::http::client();

    let (plain, extension) = if info.is_dash() {
        let xml = String::from_utf8(info.manifest_bytes()?).context("MPD não é UTF-8")?;
        let dash = dash::DashManifest::parse(&xml)?;
        let mut bytes = Vec::new();
        let urls = std::iter::once(dash.init_url.clone()).chain(dash.segment_urls());
        for url in urls {
            let chunk = fetch_audio(http, &url, "baixar segmento DASH", meter).await?;
            bytes.extend_from_slice(&chunk);
        }
        (bytes, "m4a")
    } else {
        let bts = info.bts()?;
        bts.ensure_clear()?;
        let url = bts.urls.first().context("manifest sem URL")?.clone();
        let plain = fetch_audio(http, &url, "baixar áudio", meter).await?;
        (plain, "flac")
    };

    cache::store(track_id, actual_quality, extension, &plain).map(|path| Prepared {
        path,
        quality: actual_quality.to_string(),
    })
}

const FETCH_ATTEMPTS: u32 = 3;
const FETCH_WINDOW: Duration = Duration::from_secs(2);
const FETCH_PAUSE: Duration = Duration::from_millis(50);

async fn fetch_audio(
    http: &reqwest::Client,
    url: &str,
    context: &'static str,
    meter: &mut Meter,
) -> Result<Vec<u8>> {
    let started = Instant::now();
    let mut bytes = Vec::new();
    let mut last_error = None;
    for attempt in 0..FETCH_ATTEMPTS {
        let mut request = http.get(url);
        if !bytes.is_empty() {
            request = request.header(reqwest::header::RANGE, format!("bytes={}-", bytes.len()));
        }
        match request.send().await {
            Ok(mut response) => {
                let status = response.status();
                if !status.is_success() {
                    let retryable = status.is_server_error()
                        || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
                    let error = response
                        .error_for_status()
                        .expect_err("status não é sucesso");
                    last_error = Some(http_error(context, error));
                    if !retryable || attempt + 1 == FETCH_ATTEMPTS {
                        return Err(last_error.expect("erro registrado"));
                    }
                } else {
                    if status == reqwest::StatusCode::PARTIAL_CONTENT && !bytes.is_empty() {
                        match content_range_start(response.headers()) {
                            Some(start) if start == bytes.len() as u64 => {}
                            received => {
                                let kept = bytes.len();
                                bytes.clear();
                                let received = received
                                    .map(|value| value.to_string())
                                    .unwrap_or_else(|| "ausente".to_string());
                                return Err(anyhow!(
                                    "{context}: Content-Range start {received} não casa com \
                                     {kept} bytes já obtidos"
                                ));
                            }
                        }
                    } else if !bytes.is_empty() {
                        bytes.clear();
                    }
                    let mut progressed = false;
                    loop {
                        match response.chunk().await {
                            Ok(Some(chunk)) => {
                                bytes.extend_from_slice(&chunk);
                                progressed = true;
                            }
                            Ok(None) => {
                                meter.observe(bytes.len() as u64, started.elapsed().as_secs_f64());
                                return Ok(bytes);
                            }
                            Err(error) => {
                                last_error = Some(http_error(context, error));
                                break;
                            }
                        }
                    }
                    if !progressed && attempt + 1 == FETCH_ATTEMPTS {
                        return Err(last_error.unwrap_or_else(|| anyhow!(context)));
                    }
                }
            }
            Err(error) => {
                last_error = Some(http_error(context, error));
                if attempt + 1 == FETCH_ATTEMPTS {
                    return Err(last_error.expect("erro registrado"));
                }
            }
        }
        if started.elapsed() >= FETCH_WINDOW {
            break;
        }
        tokio::time::sleep(FETCH_PAUSE).await;
    }
    Err(last_error.unwrap_or_else(|| anyhow!(context)))
}

pub fn http_error(context: &'static str, error: reqwest::Error) -> anyhow::Error {
    anyhow::Error::new(error.without_url()).context(context)
}

fn content_range_start(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let value = headers.get(reqwest::header::CONTENT_RANGE)?;
    let text = value.to_str().ok()?;
    let rest = text.strip_prefix("bytes ")?;
    let start = rest.split('-').next()?;
    start.trim().parse().ok()
}

pub(crate) fn ensure_full_track(info: &PlaybackInfo) -> Result<()> {
    if info
        .asset_presentation
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case("PREVIEW"))
    {
        return Err(anyhow!("preview de 30 s não é faixa completa"));
    }
    Ok(())
}

pub fn decode_cached(path: &PathBuf) -> Result<Decoded> {
    match decode(path) {
        Ok(decoded) => Ok(decoded),
        Err(error) => {
            let _ = fs::remove_file(path);
            Err(error)
        }
    }
}

pub fn decode(path: &PathBuf) -> Result<Decoded> {
    let file = fs::File::open(path)?;
    let extension = path.extension().and_then(|value| value.to_str());
    let trim = extension
        .filter(|extension| matches!(*extension, "m4a" | "mp4"))
        .and_then(|_| stream::mp4::trim_from_path(path));
    stream::decode::decode_reader_with_trim(file, extension, trim)
}

#[cfg(test)]
mod tests {
    use super::{ensure_full_track, fetch_audio, http_error};
    use crate::adaptive::Meter;
    use base64::Engine;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use talune_api::{BtsManifest, PlaybackError, PlaybackInfo};

    const SECRET: &str = "buffered-signed-token";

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

    fn resume_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for index in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
                if index == 0 {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nabcd",
                    );
                } else {
                    assert!(request.contains("range: bytes=4-"), "{request}");
                    let _ = stream.write_all(
                        b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-7/8\r\nContent-Length: 4\r\nConnection: close\r\n\r\nefgh",
                    );
                }
            }
        });
        port
    }

    fn mismatched_resume_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for index in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
                if index == 0 {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nabcd",
                    );
                } else {
                    assert!(request.contains("range: bytes=4-"), "{request}");
                    let _ = stream.write_all(
                        b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-7/8\r\nContent-Length: 3\r\nConnection: close\r\n\r\nfgh",
                    );
                }
            }
        });
        port
    }

    fn assert_secret_absent(error: &anyhow::Error) {
        let top = error.to_string();
        assert!(!top.contains(SECRET), "{top}");
        assert!(!top.contains("127.0.0.1"), "{top}");
        assert!(!top.contains("token="), "{top}");
        let chain = format!("{error:#}");
        assert!(!chain.contains(SECRET), "{chain}");
        assert!(!chain.contains("127.0.0.1"), "{chain}");
        assert!(!chain.contains("token="), "{chain}");
        for cause in error.chain() {
            let text = cause.to_string();
            assert!(!text.contains(SECRET), "{text}");
            assert!(!text.contains("127.0.0.1"), "{text}");
            assert!(!text.contains("token="), "{text}");
        }
    }

    #[tokio::test]
    async fn buffered_download_send_error_strips_the_signed_url() {
        let url = format!("http://127.0.0.1:{}/seg.m4s?token={SECRET}", closed_port());
        let raw = crate::stream::http::client()
            .get(&url)
            .send()
            .await
            .expect_err("send");
        assert!(raw.to_string().contains(SECRET), "{raw}");
        let error = fetch_audio(
            crate::stream::http::client(),
            &url,
            "baixar segmento DASH",
            &mut Meter::new(),
        )
        .await
        .expect_err("fetch");
        assert_secret_absent(&error);
    }

    #[tokio::test]
    async fn redacted_http_error_strips_the_signed_url() {
        let url = format!("http://127.0.0.1:{}/seg.m4s?token={SECRET}", closed_port());
        let raw = crate::stream::http::client()
            .get(&url)
            .send()
            .await
            .expect_err("send");
        assert!(raw.to_string().contains(SECRET), "{raw}");
        let error = http_error("probe de range", raw);
        assert_secret_absent(&error);
        assert!(error.to_string().contains("probe de range"));
    }

    #[tokio::test]
    async fn buffered_download_resumes_at_the_first_missing_byte() {
        let url = format!("http://127.0.0.1:{}/audio", resume_server());
        let bytes = fetch_audio(
            crate::stream::http::client(),
            &url,
            "baixar áudio",
            &mut Meter::new(),
        )
        .await
        .expect("download retomado");
        assert_eq!(bytes, b"abcdefgh");
    }

    #[tokio::test]
    async fn buffered_download_rejects_a_mismatched_content_range() {
        let url = format!("http://127.0.0.1:{}/audio", mismatched_resume_server());
        let error = fetch_audio(
            crate::stream::http::client(),
            &url,
            "baixar áudio",
            &mut Meter::new(),
        )
        .await
        .expect_err("resume desalinhado");
        assert!(
            error.to_string().contains("Content-Range start 5"),
            "{error}"
        );
        assert!(error.to_string().contains("4 bytes"), "{error}");
    }

    #[tokio::test]
    async fn buffered_download_body_error_strips_the_signed_url() {
        let url = format!(
            "http://127.0.0.1:{}/seg.m4s?token={SECRET}",
            truncated_server()
        );
        let error = fetch_audio(
            crate::stream::http::client(),
            &url,
            "ler segmento DASH",
            &mut Meter::new(),
        )
        .await
        .expect_err("fetch");
        assert_secret_absent(&error);
    }

    fn info(presentation: Option<&str>) -> PlaybackInfo {
        PlaybackInfo {
            track_id: Some(1),
            audio_quality: Some("LOSSLESS".into()),
            audio_mode: None,
            manifest_mime_type: None,
            manifest: None,
            license_url: None,
            drm_data: None,
            streaming_session_id: None,
            asset_presentation: presentation.map(str::to_string),
        }
    }

    fn bts(key_id: Option<&str>) -> BtsManifest {
        BtsManifest {
            mime_type: Some("audio/flac".into()),
            codecs: Some("flac".into()),
            encryption_key: None,
            encryption_type: None,
            key_id: key_id.map(str::to_string),
            urls: vec!["https://example.invalid/track.flac".into()],
        }
    }

    #[test]
    fn rejects_preview_presentation() {
        assert!(ensure_full_track(&info(Some("PREVIEW"))).is_err());
        assert!(ensure_full_track(&info(Some("preview"))).is_err());
        assert!(ensure_full_track(&info(Some("FULL"))).is_ok());
        assert!(ensure_full_track(&info(None)).is_ok());
    }

    #[test]
    fn encrypted_bts_is_refused() {
        assert!(matches!(
            bts(Some("token")).ensure_clear(),
            Err(PlaybackError::Encrypted)
        ));
        assert!(bts(Some("")).ensure_clear().is_ok());
        assert!(bts(None).ensure_clear().is_ok());
    }

    #[test]
    fn rate_limited_never_falls_back_to_playback_info() {
        assert!(!super::fallback_to_playback_info(
            &PlaybackError::RateLimited(None)
        ));
        assert!(super::fallback_to_playback_info(&PlaybackError::TierTooLow));
        assert!(super::fallback_to_playback_info(&PlaybackError::Preview));
        assert!(super::fallback_to_playback_info(
            &PlaybackError::DrmUnavailable
        ));
        assert!(super::fallback_to_playback_info(&PlaybackError::Other(
            anyhow::anyhow!("x")
        )));
    }

    fn strategy_server(
        track_manifests_status: u16,
        track_manifests_body: &str,
        playback_info_body: Option<&str>,
    ) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let playback_body = playback_info_body.map(str::to_owned);
        let manifests_body = track_manifests_body.to_owned();
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                let response = if request.contains("/v2/trackManifests/7") {
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/vnd.api+json\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n{body}",
                        status = track_manifests_status,
                        len = manifests_body.len(),
                        body = manifests_body
                    )
                } else if let Some(body) = playback_body.as_deref() {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n{body}",
                        len = body.len()
                    )
                } else {
                    "HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        .to_owned()
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });
        port
    }

    fn strategy_client(port: u16) -> talune_api::V1Client {
        talune_api::V1Client::with_base_url(
            "token".to_owned(),
            "BR",
            format!("http://127.0.0.1:{port}/v1"),
        )
        .expect("base")
        .with_openapi_base_url(format!("http://127.0.0.1:{port}/v2"))
        .expect("openapi base")
    }

    fn track_manifests_body(formats: &str, manifest: &str) -> String {
        format!(
            r#"{{"data":{{"id":"7","attributes":{{"uri":"data:application/dash+xml;base64,{manifest}","formats":{formats},"trackPresentation":"FULL"}}}}}}"#
        )
    }

    #[tokio::test]
    async fn playback_manifest_prefers_track_manifests() {
        let manifest = base64::engine::general_purpose::STANDARD.encode(b"<MPD/>");
        let body = track_manifests_body(r#"["AACLC"]"#, &manifest);
        let port = strategy_server(200, &body, None);
        let client = strategy_client(port);
        let info = super::playback_manifest(&client, 7, "HIGH").await.unwrap();
        assert_eq!(info.audio_quality.as_deref(), Some("HIGH"));
        assert!(info.is_dash());
        assert_eq!(info.manifest_bytes().unwrap(), b"<MPD/>".to_vec());
    }

    #[tokio::test]
    async fn playback_manifest_falls_back_to_playback_info() {
        let bts = br#"{"mimeType":"audio/flac","codecs":"flac","encryptionKey":null,"urls":["https://example.invalid/track.flac"]}"#;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bts);
        let playback = format!(
            r#"{{"trackId":7,"audioQuality":"LOSSLESS","audioMode":"STEREO","assetPresentation":"FULL","manifestMimeType":"application/vnd.tidal.bts","manifest":"{encoded}"}}"#
        );
        let port = strategy_server(403, r#"{"errors":[]}"#, Some(&playback));
        let client = strategy_client(port);
        let info = super::playback_manifest(&client, 7, "LOSSLESS")
            .await
            .unwrap();
        assert_eq!(info.audio_quality.as_deref(), Some("LOSSLESS"));
        assert!(!info.is_dash());
        assert!(info.bts().is_ok());
    }
}
