use anyhow::{anyhow, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::Deserialize;
use serde_json::Value;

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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrmData {
    pub drm_system: Option<String>,
    pub license_url: Option<String>,
    pub certificate_url: Option<String>,
    #[serde(default)]
    pub init_data: Vec<String>,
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
