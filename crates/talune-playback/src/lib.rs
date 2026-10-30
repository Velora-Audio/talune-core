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
            let chunk = http
                .get(&url)
                .send()
                .await
                .context("baixar segmento DASH")?
                .error_for_status()?
                .bytes()
                .await
                .context("ler segmento DASH")?;
            bytes.extend_from_slice(&chunk);
        }
        (bytes, "m4a")
    } else {
        let bts = info.bts()?;
        let legacy_token = legacy_token(&bts, allow_legacy)?;
        let url = bts.urls.first().context("manifest sem URL")?.clone();
        let encrypted = http
            .get(&url)
            .send()
            .await
            .context("baixar áudio")?
            .error_for_status()?
            .bytes()
            .await
            .context("ler áudio")?;
        let plain = match legacy_token {
            Some(token) => {
                let key = decryption::derive_old_aes_key(token)?;
                decryption::decrypt_with_key(&key, &encrypted)
            }
            None => encrypted.to_vec(),
        };
        (plain, "flac")
    };

    cache::store(track_id, actual_quality, extension, &plain)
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
    use super::{ensure_full_track, legacy_token};
    use talune_api::{BtsManifest, PlaybackInfo};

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
