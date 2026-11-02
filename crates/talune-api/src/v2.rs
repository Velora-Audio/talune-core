use anyhow::{anyhow, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{PlaybackError, PlaybackInfo};

const API_BASE: &str = "https://openapi.tidal.com/v2";

#[derive(Clone)]
pub struct V2Client {
    http: reqwest::Client,
    token: String,
    country: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestDocument {
    pub data: ManifestData,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestData {
    pub id: String,
    pub attributes: ManifestAttributes,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestAttributes {
    pub uri: Option<String>,
    #[serde(default)]
    pub formats: Vec<String>,
    pub track_presentation: Option<String>,
    pub preview_reason: Option<String>,
    pub drm_data: Option<DrmData>,
    pub hash: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrmData {
    pub drm_system: Option<String>,
    pub license_url: Option<String>,
    pub certificate_url: Option<String>,
    #[serde(default)]
    pub init_data: Vec<String>,
}

impl ManifestDocument {
    pub fn into_playback_info(self) -> std::result::Result<PlaybackInfo, PlaybackError> {
        let attributes = self.data.attributes;
        if attributes
            .track_presentation
            .as_deref()
            .is_some_and(|value| !value.eq_ignore_ascii_case("FULL"))
        {
            return Err(PlaybackError::Preview);
        }
        let (mime_type, manifest) = attributes
            .uri
            .as_deref()
            .and_then(|uri| uri.strip_prefix("data:"))
            .and_then(|rest| rest.split_once(','))
            .and_then(|(header, payload)| {
                let mime = header.strip_suffix(";base64")?;
                Some((mime.to_owned(), payload.to_owned()))
            })
            .ok_or_else(|| {
                PlaybackError::Other(anyhow!("trackManifests sem manifest em data URL"))
            })?;
        let license_url = attributes.drm_data.as_ref().and_then(|drm| {
            drm.license_url
                .as_deref()
                .filter(|url| !url.trim().is_empty())
                .map(str::to_owned)
        });
        let drm_data = attributes
            .drm_data
            .as_ref()
            .and_then(|drm| serde_json::to_value(drm).ok());
        Ok(PlaybackInfo {
            track_id: None,
            audio_quality: Some(tier_for_formats(&attributes.formats)),
            audio_mode: None,
            manifest_mime_type: Some(mime_type),
            manifest: Some(manifest),
            license_url,
            drm_data,
            streaming_session_id: None,
            asset_presentation: Some("FULL".to_owned()),
        })
    }
}

pub fn tier_for_formats(formats: &[String]) -> String {
    for (format, tier) in [
        ("FLAC_HIRES", "HI_RES_LOSSLESS"),
        ("FLAC", "LOSSLESS"),
        ("AACLC", "HIGH"),
        ("HEAACV1", "LOW"),
    ] {
        if formats.iter().any(|served| served == format) {
            return tier.to_owned();
        }
    }
    "LOSSLESS".to_owned()
}

impl V2Client {
    pub fn new(token: String, country: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            token,
            country: country.into(),
        }
    }

    pub async fn search(&self, query: &str) -> Result<Value> {
        self.get_json(
            "searchResults",
            &[
                ("filter[query]", query.to_string()),
                ("include", "tracks,albums,artists".to_string()),
                ("countryCode", self.country.clone()),
                ("deviceType", "DESKTOP".to_string()),
                ("systemType", "DESKTOP".to_string()),
            ],
        )
        .await
    }

    pub async fn user(&self, id: i64) -> Result<Value> {
        self.get_json(
            &format!("users/{id}"),
            &[("countryCode", self.country.clone())],
        )
        .await
    }

    pub async fn track(&self, id: i64) -> Result<Value> {
        self.get_json(
            &format!("tracks/{id}"),
            &[
                ("countryCode", self.country.clone()),
                ("include", "albums,artists".to_string()),
            ],
        )
        .await
    }

    pub async fn album_provider(&self, id: i64) -> Result<Option<String>> {
        let value = self
            .get_json(
                &format!("albums/{id}"),
                &[
                    ("countryCode", self.country.clone()),
                    ("include", "providers".to_string()),
                ],
            )
            .await?;
        Ok(value
            .get("included")
            .and_then(|included| included.as_array())
            .and_then(|included| {
                included.iter().find(|item| {
                    item.get("type").and_then(|kind| kind.as_str()) == Some("providers")
                })
            })
            .and_then(|provider| provider.get("attributes"))
            .and_then(|attributes| attributes.get("name"))
            .and_then(|name| name.as_str())
            .map(str::to_string))
    }

    pub async fn manifest(&self, id: i64) -> Result<ManifestDocument> {
        let value = self
            .get_json(
                &format!("trackManifests/{id}"),
                &[
                    ("adaptive", "false".to_string()),
                    ("formats", "FLAC_HIRES".to_string()),
                    ("formats", "FLAC".to_string()),
                    ("manifestType", "MPEG_DASH".to_string()),
                    ("uriScheme", "HTTPS".to_string()),
                    ("usage", "PLAYBACK".to_string()),
                ],
            )
            .await?;
        serde_json::from_value(value).context("parse trackManifest")
    }

    async fn get_json(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let url = format!("{API_BASE}/{path}");
        let response = self
            .http
            .get(&url)
            .query(query)
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .header(ACCEPT, "application/vnd.api+json")
            .header(USER_AGENT, "Talune/0.1 (Windows)")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        let text = response.text().await.context("ler resposta")?;
        if !status.is_success() {
            return Err(anyhow!("{status} em {url}: {text}"));
        }
        serde_json::from_str(&text).context("parse JSON v2")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    fn document(attributes: &str) -> ManifestDocument {
        let json = String::from(r#"{"data":{"id":"7","attributes":"#) + attributes + "}}";
        serde_json::from_str(&json).expect("document")
    }

    #[test]
    fn manifest_becomes_playback_info_with_the_served_tier() {
        let manifest = STANDARD.encode(b"<MPD/>");
        let info = document(&format!(
            r#"{{"uri":"data:application/dash+xml;base64,{manifest}","formats":["HEAACV1","AACLC","FLAC"],"trackPresentation":"FULL"}}"#
        ))
        .into_playback_info()
        .expect("info");
        assert_eq!(info.audio_quality.as_deref(), Some("LOSSLESS"));
        assert!(info.is_dash());
        assert_eq!(info.manifest_bytes().expect("bytes"), b"<MPD/>".to_vec());
        assert!(!info.drm_protected());
        assert_eq!(info.asset_presentation.as_deref(), Some("FULL"));
    }

    #[test]
    fn hires_served_format_maps_to_the_max_tier() {
        let manifest = STANDARD.encode(b"<MPD/>");
        let info = document(&format!(
            r#"{{"uri":"data:application/dash+xml;base64,{manifest}","formats":["AACLC","FLAC","FLAC_HIRES"],"trackPresentation":"FULL"}}"#
        ))
        .into_playback_info()
        .expect("info");
        assert_eq!(info.audio_quality.as_deref(), Some("HI_RES_LOSSLESS"));
    }

    #[test]
    fn lossy_served_formats_map_to_their_tiers() {
        let manifest = STANDARD.encode(b"<MPD/>");
        let aac = document(&format!(
            r#"{{"uri":"data:application/dash+xml;base64,{manifest}","formats":["HEAACV1","AACLC"],"trackPresentation":"FULL"}}"#
        ))
        .into_playback_info()
        .expect("info");
        assert_eq!(aac.audio_quality.as_deref(), Some("HIGH"));

        let low = document(&format!(
            r#"{{"uri":"data:application/dash+xml;base64,{manifest}","formats":["HEAACV1"],"trackPresentation":"FULL"}}"#
        ))
        .into_playback_info()
        .expect("info");
        assert_eq!(low.audio_quality.as_deref(), Some("LOW"));
    }

    #[test]
    fn preview_presentation_is_refused() {
        let error = document(
            r#"{"uri":"data:application/dash+xml;base64,AAAA","formats":["FLAC"],"trackPresentation":"PREVIEW"}"#,
        )
        .into_playback_info()
        .expect_err("preview");
        assert!(matches!(error, PlaybackError::Preview));
    }

    #[test]
    fn drm_data_is_carried_and_refused_by_ensure_clear() {
        let manifest = STANDARD.encode(b"<MPD/>");
        let info = document(&format!(
            r#"{{"uri":"data:application/dash+xml;base64,{manifest}","formats":["FLAC"],"trackPresentation":"FULL","drmData":{{"drmSystem":"WIDEVINE","licenseUrl":"https://example.invalid/license"}}}}"#
        ))
        .into_playback_info()
        .expect("info");
        assert!(info.drm_protected());
        assert!(matches!(
            info.ensure_clear(),
            Err(PlaybackError::DrmUnavailable)
        ));
    }

    #[test]
    fn missing_data_url_is_refused() {
        let error = document(
            r#"{"uri":"https://example.invalid/manifest.mpd","formats":["FLAC"],"trackPresentation":"FULL"}"#,
        )
        .into_playback_info()
        .expect_err("sem data url");
        assert!(matches!(error, PlaybackError::Other(_)));
    }

    #[test]
    fn tier_for_formats_picks_the_best_served_and_defaults_to_lossless() {
        assert_eq!(
            tier_for_formats(&["FLAC_HIRES".to_owned(), "FLAC".to_owned()]),
            "HI_RES_LOSSLESS"
        );
        assert_eq!(tier_for_formats(&["AACLC".to_owned()]), "HIGH");
        assert_eq!(tier_for_formats(&["HEAACV1".to_owned()]), "LOW");
        assert_eq!(tier_for_formats(&["FUTURE".to_owned()]), "LOSSLESS");
        assert_eq!(tier_for_formats(&[]), "LOSSLESS");
    }
}
