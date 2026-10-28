use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackInfo {
    pub track_id: Option<i64>,
    pub audio_quality: Option<String>,
    pub audio_mode: Option<String>,
    pub manifest_mime_type: Option<String>,
    pub manifest: Option<String>,
    pub license_url: Option<String>,
    pub streaming_session_id: Option<String>,
    pub asset_presentation: Option<String>,
}

impl PlaybackInfo {
    pub fn manifest_bytes(&self) -> Result<Vec<u8>> {
        let manifest = self
            .manifest
            .as_ref()
            .ok_or_else(|| anyhow!("playbackinfo sem manifest"))?;
        STANDARD
            .decode(manifest)
            .context("manifest base64 inválido")
    }

    pub fn bts(&self) -> Result<BtsManifest> {
        let bytes = self.manifest_bytes()?;
        serde_json::from_slice(&bytes).context("manifest BTS inválido")
    }

    pub fn is_dash(&self) -> bool {
        self.manifest_mime_type
            .as_deref()
            .map(|mime| {
                mime.split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("application/dash+xml")
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
#[path = "manifest_tests.rs"]
mod tests;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BtsManifest {
    pub mime_type: Option<String>,
    pub codecs: Option<String>,
    pub encryption_key: Option<String>,
    pub encryption_type: Option<String>,
    pub key_id: Option<String>,
    #[serde(default)]
    pub urls: Vec<String>,
}

impl BtsManifest {
    pub fn encrypted(&self) -> bool {
        self.encryption_key
            .as_ref()
            .map(|key| !key.is_empty())
            .unwrap_or(false)
            || self
                .key_id
                .as_ref()
                .map(|key| !key.is_empty())
                .unwrap_or(false)
    }

    pub fn security_token(&self) -> Option<&str> {
        self.key_id.as_deref().filter(|value| !value.is_empty())
    }
}
