use crate::manifest::PlaybackInfo;
use crate::search::{SearchResults, Suggestion};
use anyhow::{anyhow, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::Value;

const API_BASE: &str = "https://api.tidal.com/v1";
const MAX_PLAYBACK_ATTEMPTS: usize = 3;
const MAX_RETRY_AFTER_SECS: u64 = 10;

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
    #[error("rate limited")]
    RateLimited(Option<u64>),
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
            Self::RateLimited(_) => DenialReason::Unavailable,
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
    base: String,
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

fn retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
}

fn retry_delay(seconds: Option<u64>) -> std::time::Duration {
    std::time::Duration::from_secs(seconds.unwrap_or(1).min(MAX_RETRY_AFTER_SECS))
}

fn normalize_base(base: &str) -> Result<String> {
    let parsed = url::Url::parse(base).map_err(|error| anyhow!("base url inválida: {error}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(anyhow!("base url inválida: userinfo"));
    }
    if parsed.query().is_some() {
        return Err(anyhow!("base url inválida: query"));
    }
    if parsed.fragment().is_some() {
        return Err(anyhow!("base url inválida: fragmento"));
    }
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback(&parsed) => {}
        _ => return Err(anyhow!("base url inválida: esquema")),
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(address)) => address == std::net::Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(address)) => address == std::net::Ipv6Addr::LOCALHOST,
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

impl V1Client {
    pub fn new(token: String, country: impl Into<String>) -> Self {
        Self::build(token, country, API_BASE)
    }

    pub fn with_base_url(
        token: String,
        country: impl Into<String>,
        base: impl AsRef<str>,
    ) -> Result<Self> {
        let base = normalize_base(base.as_ref())?;
        Ok(Self::build(token, country, base))
    }

    fn build(token: String, country: impl Into<String>, base: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            token,
            country: country.into(),
            base: base.into(),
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
        let url = format!("{}/tracks/{id}/playbackinfopostpaywall", self.base);
        let mut attempt = 0usize;
        loop {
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
                .map_err(|error| PlaybackError::Other(anyhow::Error::new(error.without_url())))?;
            let status = response.status().as_u16();
            let retry_after = retry_after_seconds(response.headers());
            let text = response
                .text()
                .await
                .map_err(|error| PlaybackError::Other(anyhow::Error::new(error.without_url())))?;
            if status == 429 {
                if attempt + 1 < MAX_PLAYBACK_ATTEMPTS {
                    attempt += 1;
                    tokio::time::sleep(retry_delay(retry_after)).await;
                    continue;
                }
                return Err(PlaybackError::RateLimited(retry_after));
            }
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
            return Ok(info);
        }
    }

    async fn get_json(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let url = format!("{}/{path}", self.base);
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
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn response(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn server(responses: &[&str]) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let responses: Vec<String> = responses.iter().map(|value| (*value).to_string()).collect();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 2048];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        (base, hits)
    }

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

    #[test]
    fn retry_delay_is_capped_at_ten_seconds() {
        assert_eq!(retry_delay(None), std::time::Duration::from_secs(1));
        assert_eq!(retry_delay(Some(0)), std::time::Duration::ZERO);
        assert_eq!(retry_delay(Some(3)), std::time::Duration::from_secs(3));
        assert_eq!(retry_delay(Some(3_600)), std::time::Duration::from_secs(10));
    }

    #[test]
    fn base_url_requires_https_off_loopback() {
        assert!(
            V1Client::with_base_url("token".to_string(), "BR", "https://api.example.com/v1")
                .is_ok()
        );
        assert!(
            V1Client::with_base_url("token".to_string(), "BR", "http://api.example.com/v1")
                .is_err()
        );
        assert!(
            V1Client::with_base_url("token".to_string(), "BR", "ftp://api.example.com/v1").is_err()
        );
    }

    #[test]
    fn base_url_allows_loopback_http() {
        for base in [
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
            "http://localhost:8080",
        ] {
            assert!(
                V1Client::with_base_url("token".to_string(), "BR", base).is_ok(),
                "{base}"
            );
        }
    }

    #[test]
    fn base_url_rejects_userinfo_query_and_fragment() {
        for base in [
            "https://user:pass@api.example.com/v1",
            "https://api.example.com/v1?token=x",
            "https://api.example.com/v1#frag",
        ] {
            assert!(V1Client::with_base_url("token".to_string(), "BR", base).is_err());
        }
    }

    #[test]
    fn base_url_strips_trailing_slashes() {
        let client =
            V1Client::with_base_url("token".to_string(), "BR", "https://api.example.com/v1///")
                .expect("base url");
        assert_eq!(client.base, "https://api.example.com/v1");
    }

    #[test]
    fn new_keeps_the_default_base() {
        let client = V1Client::new("token".to_string(), "BR");
        assert_eq!(client.base, API_BASE);
    }

    #[tokio::test]
    async fn playback_info_retries_a_rate_limit() {
        let limited = response("429 Too Many Requests", "Retry-After: 0\r\n", "");
        let ok = response("200 OK", "Content-Type: application/json\r\n", "{}");
        let (base, hits) = server(&[&limited, &ok]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        client
            .playback_info(1, "LOSSLESS")
            .await
            .expect("retry succeeded");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn playback_info_reports_a_persistent_rate_limit() {
        let limited = response("429 Too Many Requests", "Retry-After: 0\r\n", "");
        let (base, hits) = server(&[&limited, &limited, &limited]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        let error = client
            .playback_info(1, "LOSSLESS")
            .await
            .expect_err("still limited");
        assert!(matches!(&error, PlaybackError::RateLimited(Some(0))));
        let text = error.to_string();
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains("http"), "{text}");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }
}
