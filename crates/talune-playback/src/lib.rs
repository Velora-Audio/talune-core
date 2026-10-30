use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::PathBuf;
use talune_api::decryption;
use talune_api::{BtsManifest, PlaybackInfo, V1Client};

pub mod cache;
pub mod dash;
pub mod quality;
pub mod queue;
pub mod resolver;
pub mod stream;

pub use stream::decode::{decode_reader, PcmDecoder};
pub use talune_player::Decoded;

pub async fn prepare(client: &V1Client, track_id: i64, quality: &str) -> Result<PathBuf> {
    prepare_inner(client, track_id, quality, false).await
}

pub async fn prepare_legacy(client: &V1Client, track_id: i64, quality: &str) -> Result<PathBuf> {
    prepare_inner(client, track_id, quality, true).await
}

async fn prepare_inner(
    client: &V1Client,
    track_id: i64,
    quality: &str,
    allow_legacy: bool,
) -> Result<PathBuf> {
    if let Some(path) = cache::find(track_id, quality)? {
        return Ok(path);
    }

    let info = client.playback_info(track_id, quality).await?;
    ensure_full_track(&info)?;

    let actual_quality = info.audio_quality.as_deref().unwrap_or(quality);
    if actual_quality != quality {
        if let Some(path) = cache::find(track_id, actual_quality)? {
            return Ok(path);
        }
    }

    let http = crate::stream::http::client();

    let (plain, extension) = if info.is_dash() {
        let xml = String::from_utf8(info.manifest_bytes()?).context("MPD não é UTF-8")?;
        let dash = dash::DashManifest::parse(&xml)?;
        let mut bytes = Vec::new();
        let urls = std::iter::once(dash.init_url.clone()).chain(dash.segment_urls());
        for url in urls {
            let chunk = fetch_audio(http, &url, "baixar segmento DASH").await?;
            bytes.extend_from_slice(&chunk);
        }
        (bytes, "m4a")
    } else {
        let bts = info.bts()?;
        let legacy_token = legacy_token(&bts, allow_legacy)?;
        let url = bts.urls.first().context("manifest sem URL")?.clone();
        let encrypted = fetch_audio(http, &url, "baixar áudio").await?;
        let plain = match legacy_token {
            Some(token) => {
                let key = decryption::derive_old_aes_key(token)?;
                decryption::decrypt_with_key(&key, &encrypted)
            }
            None => encrypted,
        };
        (plain, "flac")
    };

    cache::store(track_id, actual_quality, extension, &plain)
}

async fn fetch_audio(http: &reqwest::Client, url: &str, context: &'static str) -> Result<Vec<u8>> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|error| http_error(context, error))?;
    let response = response
        .error_for_status()
        .map_err(|error| http_error(context, error))?;
    let bytes = response
        .bytes()
        .await
        .map_err(|error| http_error(context, error))?;
    Ok(bytes.to_vec())
}

pub fn http_error(context: &'static str, error: reqwest::Error) -> anyhow::Error {
    anyhow::Error::new(error.without_url()).context(context)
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

fn legacy_token(bts: &BtsManifest, allow_legacy: bool) -> Result<Option<&str>> {
    match bts.security_token() {
        Some(_) if !allow_legacy => Err(anyhow!("faixa criptografada; modo legado desligado")),
        token => Ok(token),
    }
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
    decode_reader(file, extension)
}

#[cfg(test)]
mod tests {
    use super::{ensure_full_track, fetch_audio, http_error, legacy_token};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use talune_api::{BtsManifest, PlaybackInfo};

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
        let error = fetch_audio(crate::stream::http::client(), &url, "baixar segmento DASH")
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
    async fn buffered_download_body_error_strips_the_signed_url() {
        let url = format!(
            "http://127.0.0.1:{}/seg.m4s?token={SECRET}",
            truncated_server()
        );
        let error = fetch_audio(crate::stream::http::client(), &url, "ler segmento DASH")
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
    fn encrypted_track_requires_legacy_mode() {
        assert!(legacy_token(&bts(Some("token")), false).is_err());
        assert_eq!(
            legacy_token(&bts(Some("token")), true).unwrap(),
            Some("token")
        );
        assert_eq!(legacy_token(&bts(None), false).unwrap(), None);
        assert_eq!(legacy_token(&bts(Some("")), false).unwrap(), None);
    }
}
