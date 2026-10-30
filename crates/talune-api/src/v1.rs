use crate::manifest::PlaybackInfo;
use crate::search::{SearchResults, Suggestion};
use anyhow::{anyhow, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::Value;

const API_BASE: &str = "https://api.tidal.com/v1";

pub use talune_protocol::payloads::DenialReason;

#[derive(Debug, thiserror::Error)]
pub enum PlaybackError {
    #[error("prévia de 30 s")]
    Preview,
    #[error("assinatura não cobre esta qualidade")]
    TierTooLow,
    #[error("conta sem acesso a esta faixa")]
    NotEntitled,
    #[error("bloqueio regional")]
    GeoBlocked,
    #[error("faixa indisponível")]
    Unavailable,
    #[error("credencial inválida ou expirada")]
    CredentialRevoked,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl PlaybackError {
    pub fn reason(&self) -> DenialReason {
        match self {
            Self::Preview => DenialReason::Preview,
            Self::TierTooLow => DenialReason::TierTooLow,
            Self::NotEntitled => DenialReason::NotEntitled,
            Self::GeoBlocked => DenialReason::GeoBlocked,
            Self::Unavailable => DenialReason::Unavailable,
            Self::CredentialRevoked => DenialReason::CredentialRevoked,
            Self::Other(_) => DenialReason::Unavailable,
        }
    }

    pub fn from_response(status: u16, body: &str) -> Option<Self> {
        let sub_status = serde_json::from_str::<Value>(body).ok().and_then(|value| {
            value
                .get("subStatus")
                .or_else(|| value.get("sub_status"))
                .and_then(|value| value.as_u64())
        });
        match (status, sub_status) {
            (401, Some(11001..=11003)) | (401, None) => Some(Self::CredentialRevoked),
            (403 | 400, Some(4033)) | (403 | 400, Some(4010)) => Some(Self::TierTooLow),
            (403 | 400, Some(4005)) => Some(Self::Unavailable),
            (403 | 400, Some(4032 | 4035)) => Some(Self::GeoBlocked),
            (404, _) => Some(Self::NotEntitled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MixSummary {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
}

#[derive(Clone)]
pub struct V1Client {
    http: reqwest::Client,
    token: String,
    country: String,
}

fn track_ids(value: &Value) -> Vec<i64> {
    value
        .get("items")
        .and_then(|items| items.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(|id| id.as_i64()))
                .collect()
        })
        .unwrap_or_default()
}

impl V1Client {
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

    pub async fn search_tracks(&self, query: &str, limit: u32) -> Result<Value> {
        self.get_json(
            "search/tracks",
            &[
                ("query", query.to_string()),
                ("limit", limit.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn search_all(&self, query: &str, limit: u32) -> Result<SearchResults> {
        let value = self
            .get_json(
                "search",
                &[
                    ("query", query.to_string()),
                    ("types", "tracks,albums,artists,playlists".to_string()),
                    ("limit", limit.to_string()),
                    ("countryCode", self.country.clone()),
                ],
            )
            .await?;
        Ok(SearchResults::from_value(query, &value))
    }

    pub async fn autocomplete(&self, query: &str, limit: u32) -> Result<Vec<Suggestion>> {
        let value = self
            .get_json(
                "search/autocomplete",
                &[
                    ("query", query.to_string()),
                    ("limit", limit.to_string()),
                    ("countryCode", self.country.clone()),
                ],
            )
            .await?;
        Ok(Suggestion::from_value(&value))
    }

    pub async fn favorite_tracks(&self, user: &str, limit: u32, offset: u32) -> Result<Value> {
        self.get_json(
            &format!("users/{user}/favorites/tracks"),
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn favorite_albums(&self, user: &str, limit: u32, offset: u32) -> Result<Value> {
        self.get_json(
            &format!("users/{user}/favorites/albums"),
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn favorite_artists(&self, user: &str, limit: u32, offset: u32) -> Result<Value> {
        self.get_json(
            &format!("users/{user}/favorites/artists"),
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn favorite_playlists(&self, user: &str, limit: u32, offset: u32) -> Result<Value> {
        self.get_json(
            &format!("users/{user}/favorites/playlists"),
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn album_tracks(&self, id: i64, limit: u32, offset: u32) -> Result<Value> {
        self.get_json(
            &format!("albums/{id}/tracks"),
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn artist_top_tracks(&self, id: i64, limit: u32, offset: u32) -> Result<Value> {
        self.get_json(
            &format!("artists/{id}/toptracks"),
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn playlist_tracks(&self, uuid: &str, limit: u32, offset: u32) -> Result<Value> {
        self.get_json(
            &format!("playlists/{uuid}/tracks"),
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("countryCode", self.country.clone()),
            ],
        )
        .await
    }

    pub async fn track_radio(&self, id: i64, limit: u32) -> Result<Vec<i64>> {
        let value = self
            .get_json(
                &format!("tracks/{id}/radio"),
                &[
                    ("limit", limit.to_string()),
                    ("countryCode", self.country.clone()),
                ],
            )
            .await?;
        Ok(track_ids(&value))
    }

    pub async fn mixes(&self) -> Result<Vec<MixSummary>> {
        let value = self
            .get_json(
                "pages/my_collection_my_mixes",
                &[
                    ("deviceType", "BROWSER".to_string()),
                    ("countryCode", self.country.clone()),
                ],
            )
            .await?;
        let mut mixes = Vec::new();
        for row in value["rows"].as_array().into_iter().flatten() {
            for module in row["modules"].as_array().into_iter().flatten() {
                if module["type"].as_str() != Some("MIX_LIST") {
                    continue;
                }
                for item in module["pagedList"]["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    let Some(id) = item["id"].as_str() else {
                        continue;
                    };
                    let title = item["title"].as_str().unwrap_or("?");
                    let subtitle = item["subTitle"].as_str().map(str::to_string);
                    mixes.push(MixSummary {
                        id: id.to_string(),
                        title: title.to_string(),
                        subtitle,
                    });
                }
            }
        }
        Ok(mixes)
    }

    pub async fn mix_tracks(&self, mix_id: &str) -> Result<Vec<i64>> {
        let value = self
            .get_json(
                "pages/mix",
                &[
                    ("mixId", mix_id.to_string()),
                    ("deviceType", "BROWSER".to_string()),
                    ("countryCode", self.country.clone()),
                ],
            )
            .await?;
        let mut ids = Vec::new();
        for row in value["rows"].as_array().into_iter().flatten() {
            for module in row["modules"].as_array().into_iter().flatten() {
                if module["type"].as_str() != Some("TRACK_LIST") {
                    continue;
                }
                for item in module["pagedList"]["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if let Some(id) = item["id"].as_i64() {
                        ids.push(id);
                    }
                }
            }
        }
        Ok(ids)
    }

    pub async fn lyrics(&self, id: i64) -> Result<Value> {
        self.get_json(
            &format!("tracks/{id}/lyrics"),
            &[("countryCode", self.country.clone())],
        )
        .await
    }

    pub async fn track(&self, id: i64) -> Result<Value> {
        self.get_json(
            &format!("tracks/{id}"),
            &[("countryCode", self.country.clone())],
        )
        .await
    }

    pub async fn album(&self, id: i64) -> Result<Value> {
        self.get_json(
            &format!("albums/{id}"),
            &[("countryCode", self.country.clone())],
        )
        .await
    }

    pub async fn playback_info(
        &self,
        id: i64,
        quality: &str,
    ) -> std::result::Result<PlaybackInfo, PlaybackError> {
        let url = format!("{API_BASE}/tracks/{id}/playbackinfopostpaywall");
        let response = self
            .http
            .get(&url)
            .query(&[
                ("audioquality", quality),
                ("playbackmode", "STREAM"),
                ("assetpresentation", "FULL"),
                ("countryCode", self.country.as_str()),
            ])
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "Talune/0.1")
            .send()
            .await
            .map_err(anyhow::Error::from)?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(anyhow::Error::from)?;
        if !(200..300).contains(&status) {
            return Err(
                PlaybackError::from_response(status, &text).unwrap_or_else(|| {
                    PlaybackError::Other(anyhow!("{status} em playbackinfo: {text}"))
                }),
            );
        }
        let value: Value = serde_json::from_str(&text).map_err(anyhow::Error::from)?;
        let info: PlaybackInfo = serde_json::from_value(value)
            .map_err(|error| anyhow!("parse playbackinfo: {error}"))?;
        if info
            .asset_presentation
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("PREVIEW"))
        {
            return Err(PlaybackError::Preview);
        }
        Ok(info)
    }

    async fn get_json(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let url = format!("{API_BASE}/{path}");
        let response = self
            .http
            .get(&url)
            .query(query)
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "Talune/0.1 (Windows)")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        let text = response.text().await.context("ler resposta")?;
        if !status.is_success() {
            return Err(anyhow!("{status} em {url}: {text}"));
        }
        serde_json::from_str(&text).context("parse JSON")
    }
}

#[cfg(test)]
mod tests {
    use super::PlaybackError;
    use talune_protocol::payloads::DenialReason;

    #[test]
    fn maps_expired_token() {
        let error = PlaybackError::from_response(401, r#"{"subStatus":11003}"#).unwrap();
        assert_eq!(error.reason(), DenialReason::CredentialRevoked);
    }

    #[test]
    fn maps_tier_and_quota() {
        assert_eq!(
            PlaybackError::from_response(403, r#"{"subStatus":4033}"#)
                .unwrap()
                .reason(),
            DenialReason::TierTooLow
        );
        assert_eq!(
            PlaybackError::from_response(400, r#"{"subStatus":4010}"#)
                .unwrap()
                .reason(),
            DenialReason::TierTooLow
        );
    }

    #[test]
    fn maps_geo_and_unavailable() {
        assert_eq!(
            PlaybackError::from_response(403, r#"{"subStatus":4032}"#)
                .unwrap()
                .reason(),
            DenialReason::GeoBlocked
        );
        assert_eq!(
            PlaybackError::from_response(400, r#"{"subStatus":4005}"#)
                .unwrap()
                .reason(),
            DenialReason::Unavailable
        );
    }

    #[test]
    fn unknown_status_is_other() {
        assert!(PlaybackError::from_response(500, "oops").is_none());
    }
}
