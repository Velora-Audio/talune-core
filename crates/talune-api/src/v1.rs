use crate::manifest::PlaybackInfo;
use crate::search::{SearchResults, Suggestion};
use anyhow::{anyhow, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::Value;

const API_BASE: &str = "https://api.tidal.com/v1";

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

    pub async fn playback_info(&self, id: i64, quality: &str) -> Result<PlaybackInfo> {
        let value = self
            .get_json(
                &format!("tracks/{id}/playbackinfopostpaywall"),
                &[
                    ("audioquality", quality.to_string()),
                    ("playbackmode", "STREAM".to_string()),
                    ("assetpresentation", "FULL".to_string()),
                    ("countryCode", self.country.clone()),
                ],
            )
            .await?;
        serde_json::from_value(value).context("parse playbackinfo")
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
