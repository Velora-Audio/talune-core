use crate::auth::{token_user_id, TokenSource};
use crate::manifest::PlaybackInfo;
use crate::search::{SearchResults, Suggestion};
use crate::v2::ManifestDocument;
use anyhow::{anyhow, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::Value;
use std::sync::{Arc, RwLock};

const API_BASE: &str = "https://api.tidal.com/v1";
const OPENAPI_BASE: &str = "https://openapi.tidal.com/v2";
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
    #[error("conteúdo protegido por DRM; reprodução indisponível")]
    DrmUnavailable,
    #[error("faixa criptografada; OLD_AES foi removido")]
    Encrypted,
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
            Self::DrmUnavailable | Self::Encrypted => DenialReason::Unavailable,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FavoriteError {
    Unauthorized,
    NotFound,
    RateLimited(Option<u64>),
    Rejected,
    Invalid(&'static str),
    Internal(&'static str),
}

impl FavoriteError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::NotFound => "not_found",
            Self::RateLimited(_) => "rate_limited",
            Self::Rejected | Self::Invalid(_) => "invalid_request",
            Self::Internal(_) => "internal",
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Unauthorized | Self::RateLimited(_) | Self::Internal(_)
        )
    }

    pub fn retry_after_seconds(&self) -> Option<u64> {
        match self {
            Self::RateLimited(value) => *value,
            _ => None,
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::Unauthorized => "sessão necessária",
            Self::NotFound => "conteúdo não encontrado",
            Self::RateLimited(_) => "limite do serviço",
            Self::Rejected | Self::Invalid(_) => "pedido recusado",
            Self::Internal(text) => text,
        }
    }

    fn from_status(status: u16, retry_after: Option<u64>) -> Self {
        match status {
            400 => Self::Rejected,
            401 | 403 => Self::Unauthorized,
            404 => Self::NotFound,
            429 => Self::RateLimited(retry_after.map(|value| value.min(MAX_RETRY_AFTER_SECS))),
            422 => Self::Invalid("pedido recusado"),
            _ => Self::Internal("serviço indisponível"),
        }
    }
}

fn is_user_segment(user: &str) -> bool {
    !user.is_empty()
        && user
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn ensure_user_segment(user: &str) -> Result<()> {
    if is_user_segment(user) {
        Ok(())
    } else {
        Err(anyhow!("sessão necessária"))
    }
}

fn is_mix_favorite_id(id: &str) -> bool {
    let value = id.trim();
    value.len() == 30 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Clone)]
pub struct V1Client {
    http: reqwest::Client,
    token: Arc<RwLock<String>>,
    source: Option<Arc<dyn TokenSource>>,
    country: String,
    base: String,
    base_v2: String,
    openapi_base: String,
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
        let base: String = base.into();
        let base_v2 = match base.strip_suffix("/v1") {
            Some(prefix) => format!("{prefix}/v2"),
            None => format!("{base}/v2"),
        };
        Self {
            http,
            token: Arc::new(RwLock::new(token)),
            source: None,
            country: country.into(),
            base,
            base_v2,
            openapi_base: OPENAPI_BASE.to_owned(),
        }
    }

    /// Token atual (para o form de eventos, que carrega o token dentro).
    pub(crate) fn token_snapshot(&self) -> String {
        let live = self
            .source
            .as_ref()
            .map(|source| source.access_token())
            .filter(|token| !token.is_empty());
        live.unwrap_or_else(|| self.current_token())
    }

    /// Renova o token pela fonte da sessão (para o retry de eventos).
    pub(crate) async fn refresh_from_source(&self) -> bool {
        self.refresh_token().await
    }

    pub fn with_token_source(mut self, source: Arc<dyn TokenSource>) -> Self {
        self.source = Some(source);
        self
    }

    pub fn with_openapi_base_url(mut self, base: impl AsRef<str>) -> Result<Self> {
        self.openapi_base = normalize_base(base.as_ref())?;
        Ok(self)
    }

    fn current_token(&self) -> String {
        self.token
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn session_user_id(&self) -> Option<String> {
        let live = self
            .source
            .as_ref()
            .map(|source| source.access_token())
            .filter(|token| !token.is_empty());
        let token = live.unwrap_or_else(|| self.current_token());
        token_user_id(&token).filter(|user| is_user_segment(user))
    }

    fn store_token(&self, token: String) {
        *self
            .token
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = token;
    }

    async fn refresh_token(&self) -> bool {
        let Some(source) = self.source.clone() else {
            return false;
        };
        match source.refresh().await {
            Ok(token) => {
                self.store_token(token);
                true
            }
            Err(_) => false,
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
        ensure_user_segment(user)?;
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
        ensure_user_segment(user)?;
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
        ensure_user_segment(user)?;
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
        ensure_user_segment(user)?;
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
        let mut refreshed = false;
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
                .header(AUTHORIZATION, format!("Bearer {}", self.current_token()))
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
            if status == 401 && !refreshed && self.refresh_token().await {
                refreshed = true;
                continue;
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
            info.ensure_clear()?;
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

    pub async fn track_manifests(
        &self,
        id: i64,
        formats: &[&str],
    ) -> std::result::Result<PlaybackInfo, PlaybackError> {
        let url = format!("{}/trackManifests/{id}", self.openapi_base);
        let mut attempt = 0usize;
        let mut refreshed = false;
        loop {
            let mut request = self.http.get(&url).query(&[
                ("manifestType", "MPEG_DASH"),
                ("uriScheme", "DATA"),
                ("usage", "PLAYBACK"),
                ("adaptive", "false"),
            ]);
            for format in formats {
                request = request.query(&[("formats", *format)]);
            }
            let response = request
                .header(AUTHORIZATION, format!("Bearer {}", self.current_token()))
                .header(ACCEPT, "application/vnd.api+json")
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
            if status == 401 && !refreshed && self.refresh_token().await {
                refreshed = true;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(
                    PlaybackError::from_response(status, &text).unwrap_or_else(|| {
                        PlaybackError::Other(anyhow!("{status} em trackManifests: {text}"))
                    }),
                );
            }
            let document: ManifestDocument = serde_json::from_str(&text)
                .map_err(|error| PlaybackError::Other(anyhow!("parse trackManifests: {error}")))?;
            return document.into_playback_info();
        }
    }

    async fn get_json(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let url = format!("{}/{path}", self.base);
        let mut refreshed = false;
        let mut attempt = 0usize;
        loop {
            let response = self
                .http
                .get(&url)
                .query(query)
                .header(AUTHORIZATION, format!("Bearer {}", self.current_token()))
                .header(ACCEPT, "application/json")
                .header(USER_AGENT, "Talune/0.1 (Windows)")
                .send()
                .await
                .with_context(|| format!("GET {url}"))?;
            let status = response.status();
            let retry_after = retry_after_seconds(response.headers());
            let text = response.text().await.context("ler resposta")?;
            if status.as_u16() == 429 && attempt + 1 < MAX_PLAYBACK_ATTEMPTS {
                attempt += 1;
                tokio::time::sleep(retry_delay(retry_after)).await;
                continue;
            }
            if status.as_u16() == 401 && !refreshed && self.refresh_token().await {
                refreshed = true;
                continue;
            }
            if !status.is_success() {
                return Err(anyhow!("{status} em {url}: {text}"));
            }
            return serde_json::from_str(&text).context("parse JSON");
        }
    }

    /// Alvo de uma escrita portada do TIDALGPUI (playlist/folders/save-later).
    pub(crate) fn write_base(&self, target: WriteTarget) -> String {
        match target {
            WriteTarget::V1 => self.base.clone(),
            WriteTarget::V2 => self.base_v2.clone(),
            WriteTarget::OpenApi => self.openapi_base.clone(),
        }
    }

    /// Escrita genérica com token, refresh único em 401 e retry em 429.
    /// Não falha em status HTTP: devolve status/corpo/ETag para o chamador
    /// tratar (ex.: 412 de ETag em edição de playlist).
    pub(crate) async fn write_request(
        &self,
        target: WriteTarget,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, String)],
        headers: &[(&str, String)],
        payload: Option<WritePayload>,
    ) -> Result<WriteReply> {
        let base = self.write_base(target);
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{base}/{path}")
        };
        let mut refreshed = false;
        let mut attempt = 0usize;
        loop {
            let mut request = self
                .http
                .request(method.clone(), &url)
                .query(query)
                .header(AUTHORIZATION, format!("Bearer {}", self.current_token()))
                .header(ACCEPT, "application/json")
                .header(USER_AGENT, "Talune/0.1 (Windows)");
            for (name, value) in headers {
                request = request.header(*name, value);
            }
            request = match &payload {
                Some(WritePayload::Form(form)) => request.form(form),
                Some(WritePayload::Json(json)) => request.json(json),
                None => request,
            };
            let response = request
                .send()
                .await
                .with_context(|| format!("{method} {url}"))?;
            let status = response.status().as_u16();
            let retry_after = retry_after_seconds(response.headers());
            let etag = response
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let text = response.text().await.context("ler resposta")?;
            if status == 429 && attempt + 1 < MAX_PLAYBACK_ATTEMPTS {
                attempt += 1;
                tokio::time::sleep(retry_delay(retry_after)).await;
                continue;
            }
            if status == 401 && !refreshed && self.refresh_token().await {
                refreshed = true;
                continue;
            }
            let body = if text.trim().is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&text).unwrap_or(Value::Null)
            };
            return Ok(WriteReply {
                status,
                body,
                etag,
                raw: text,
            });
        }
    }

    /// GET binário com token (download por Range): devolve status, bytes
    /// e ETag. `range` é o valor do header `Range` (ex.: `bytes=0-1023`).
    pub(crate) async fn get_bytes(
        &self,
        target: WriteTarget,
        path: &str,
        range: Option<&str>,
    ) -> Result<(u16, Vec<u8>, Option<String>)> {
        let base = self.write_base(target);
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{base}/{path}")
        };
        let mut refreshed = false;
        loop {
            let mut request = self
                .http
                .get(&url)
                .header(AUTHORIZATION, format!("Bearer {}", self.current_token()))
                .header(USER_AGENT, "Talune/0.1 (Windows)");
            if let Some(range) = range {
                request = request.header(reqwest::header::RANGE, range);
            }
            let response = request
                .send()
                .await
                .with_context(|| format!("GET bytes {path}"))?;
            let status = response.status().as_u16();
            let etag = response
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            if status == 401 && !refreshed && self.refresh_token().await {
                refreshed = true;
                continue;
            }
            let bytes = response.bytes().await.context("ler bytes")?;
            return Ok((status, bytes.to_vec(), etag));
        }
    }

    /// GET externo sem Authorization (ex.: LRCLIB): nunca manda o token
    /// do TIDAL para terceiros. Devolve (status, corpo JSON ou Null).
    pub(crate) async fn get_external(
        &self,
        url: &str,
        query: &[(&str, String)],
    ) -> Result<(u16, Value)> {
        let response = self
            .http
            .get(url)
            .query(query)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "Talune/0.1 (Windows)")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status().as_u16();
        let text = response.text().await.context("ler resposta externa")?;
        let body = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::Null)
        };
        Ok((status, body))
    }

    /// PUT em link assinado: sem token (a URL nunca é logada).
    pub(crate) async fn put_signed(
        &self,
        url: &str,
        method: &str,
        headers: &[(String, String)],
        content_type: &str,
        bytes: &[u8],
    ) -> Result<()> {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::PUT);
        let mut request = self
            .http
            .request(method, url)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(bytes.to_vec());
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = request.send().await.context("PUT link assinado")?;
        let status = response.status();
        if !status.is_success() {
            return Err(anyhow!("{status} no upload assinado"));
        }
        Ok(())
    }
}

/// Corpo de uma escrita (`write_request`).
#[derive(Clone, Debug)]
pub(crate) enum WritePayload {
    Form(Vec<(String, String)>),
    Json(Value),
}

/// Alvo base de uma escrita.
#[derive(Clone, Copy, Debug)]
pub(crate) enum WriteTarget {
    V1,
    V2,
    OpenApi,
}

/// Resposta crua de uma escrita: status, corpo JSON (ou Null), ETag e texto.
#[derive(Clone, Debug)]
pub(crate) struct WriteReply {
    pub status: u16,
    pub body: Value,
    pub etag: Option<String>,
    pub raw: String,
}

impl V1Client {
    pub async fn add_favorite(
        &self,
        user: &str,
        item_type: &str,
        id: &str,
    ) -> std::result::Result<(), FavoriteError> {
        if item_type == talune_protocol::item_types::PLAYLIST {
            return self.add_favorite_playlist(id).await;
        }
        if !is_user_segment(user) {
            return Err(FavoriteError::Unauthorized);
        }
        let (segment, key) = favorite_form(item_type)?;
        let url = format!("{}/users/{user}/favorites/{segment}", self.base);
        let query = [("countryCode", self.country.clone())];
        let plural = format!("{key}s");
        match self
            .send_favorite(
                reqwest::Method::POST,
                &url,
                &query,
                Some(vec![(plural.clone(), id.to_string())]),
            )
            .await
        {
            Err(FavoriteError::Rejected) => {
                self.send_favorite(
                    reqwest::Method::POST,
                    &url,
                    &query,
                    Some(vec![(key.to_string(), id.to_string())]),
                )
                .await
            }
            other => other,
        }
    }

    pub async fn remove_favorite(
        &self,
        user: &str,
        item_type: &str,
        id: &str,
    ) -> std::result::Result<(), FavoriteError> {
        if item_type == talune_protocol::item_types::PLAYLIST {
            return self.remove_favorite_playlist(id).await;
        }
        if !is_user_segment(user) {
            return Err(FavoriteError::Unauthorized);
        }
        let (segment, _) = favorite_form(item_type)?;
        let url = format!("{}/users/{user}/favorites/{segment}/{id}", self.base);
        self.send_favorite(
            reqwest::Method::DELETE,
            &url,
            &[("countryCode", self.country.clone())],
            None,
        )
        .await
    }

    async fn add_favorite_playlist(&self, id: &str) -> std::result::Result<(), FavoriteError> {
        if is_mix_favorite_id(id) {
            let url = format!("{}/favorites/mixes/add", self.base_v2);
            return self
                .send_favorite(
                    reqwest::Method::PUT,
                    &url,
                    &[
                        ("mixIds", id.to_string()),
                        ("onArtifactNotFound", "FAIL".to_string()),
                    ],
                    None,
                )
                .await;
        }
        let url = format!(
            "{}/my-collection/playlists/folders/add-favorites",
            self.base_v2
        );
        self.send_favorite(
            reqwest::Method::PUT,
            &url,
            &[("folderId", "root".to_string()), ("uuids", id.to_string())],
            None,
        )
        .await
    }

    async fn remove_favorite_playlist(&self, id: &str) -> std::result::Result<(), FavoriteError> {
        if is_mix_favorite_id(id) {
            let url = format!("{}/favorites/mixes/remove", self.base_v2);
            return self
                .send_favorite(
                    reqwest::Method::PUT,
                    &url,
                    &[("mixIds", id.to_string())],
                    None,
                )
                .await;
        }
        let url = format!("{}/my-collection/playlists/folders/remove", self.base_v2);
        self.send_favorite(
            reqwest::Method::PUT,
            &url,
            &[("trns", format!("trn:playlist:{id}"))],
            None,
        )
        .await
    }

    async fn send_favorite(
        &self,
        method: reqwest::Method,
        url: &str,
        query: &[(&str, String)],
        form: Option<Vec<(String, String)>>,
    ) -> std::result::Result<(), FavoriteError> {
        self.send_favorite_request(method, url, query, form)
            .await
            .map(|_| ())
    }

    async fn send_favorite_request(
        &self,
        method: reqwest::Method,
        url: &str,
        query: &[(&str, String)],
        form: Option<Vec<(String, String)>>,
    ) -> std::result::Result<Value, FavoriteError> {
        let mut refreshed = false;
        let mut attempt = 0usize;
        loop {
            let mut request = self
                .http
                .request(method.clone(), url)
                .query(query)
                .header(AUTHORIZATION, format!("Bearer {}", self.current_token()))
                .header(ACCEPT, "application/json")
                .header(USER_AGENT, "Talune/0.1 (Windows)");
            if let Some(form) = form.as_ref() {
                request = request.form(form);
            }
            let response = request
                .send()
                .await
                .map_err(|_| FavoriteError::Internal("falha de rede"))?;
            let status = response.status().as_u16();
            let retry_after = retry_after_seconds(response.headers());
            let text = response.text().await.unwrap_or_default();
            if status == 429 && attempt + 1 < MAX_PLAYBACK_ATTEMPTS {
                attempt += 1;
                tokio::time::sleep(retry_delay(retry_after)).await;
                continue;
            }
            if status == 401 && !refreshed && self.refresh_token().await {
                refreshed = true;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(FavoriteError::from_status(status, retry_after));
            }
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
        }
    }
}

fn favorite_form(
    item_type: &str,
) -> std::result::Result<(&'static str, &'static str), FavoriteError> {
    match item_type {
        talune_protocol::item_types::TRACK => Ok(("tracks", "trackId")),
        talune_protocol::item_types::ALBUM => Ok(("albums", "albumId")),
        talune_protocol::item_types::ARTIST => Ok(("artists", "artistId")),
        talune_protocol::item_types::VIDEO => Ok(("videos", "videoId")),
        _ => Err(FavoriteError::Invalid("tipo de favorito inválido")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::TokenSource;
    use std::future::Future;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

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

    #[tokio::test]
    async fn playback_info_rejects_a_drm_license() {
        let body = r#"{"licenseUrl":"https://example.invalid/license"}"#;
        let (base, hits) = server(&[&ok_json(body)]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        let error = client
            .playback_info(1, "LOSSLESS")
            .await
            .expect_err("licenseUrl deve recusar");
        assert!(matches!(&error, PlaybackError::DrmUnavailable));
        let text = error.to_string();
        assert!(!text.contains("example.invalid"), "{text}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn playback_info_rejects_drm_data() {
        let body = r#"{"drmData":{"drmSystem":"WIDEVINE","licenseUrl":"https://example.invalid"}}"#;
        let (base, hits) = server(&[&ok_json(body)]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        let error = client
            .playback_info(1, "LOSSLESS")
            .await
            .expect_err("drmData deve recusar");
        assert!(matches!(&error, PlaybackError::DrmUnavailable));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    fn recording_server(responses: &[&str]) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let responses: Vec<String> = responses.iter().map(|value| (*value).to_string()).collect();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                recorded
                    .lock()
                    .expect("requests")
                    .push(String::from_utf8_lossy(&buffer[..read]).to_string());
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        (base, requests)
    }

    fn unauthorized() -> String {
        response(
            "401 Unauthorized",
            "Content-Type: application/json\r\n",
            r#"{"subStatus":11003}"#,
        )
    }

    fn ok_json(body: &str) -> String {
        response("200 OK", "Content-Type: application/json\r\n", body)
    }

    struct MockTokenSource {
        refreshes: AtomicUsize,
    }

    impl MockTokenSource {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                refreshes: AtomicUsize::new(0),
            })
        }
    }

    impl TokenSource for MockTokenSource {
        fn access_token(&self) -> String {
            "old-token".to_string()
        }

        fn refresh(&self) -> Pin<Box<dyn Future<Output = Result<String>> + Send + '_>> {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok("new-token".to_string()) })
        }
    }

    struct FailingTokenSource;

    impl TokenSource for FailingTokenSource {
        fn access_token(&self) -> String {
            "old-token".to_string()
        }

        fn refresh(&self) -> Pin<Box<dyn Future<Output = Result<String>> + Send + '_>> {
            Box::pin(async { Err(anyhow!("refresh recusado")) })
        }
    }

    fn used_old_token(request: &str) -> bool {
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer old-token")
    }

    fn used_new_token(request: &str) -> bool {
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer new-token")
    }

    #[tokio::test]
    async fn playback_info_refreshes_once_on_unauthorized() {
        let (base, requests) = recording_server(&[&unauthorized(), &ok_json("{}")]);
        let source = MockTokenSource::new();
        let client = V1Client::with_base_url("old-token".to_string(), "BR", base)
            .expect("base url")
            .with_token_source(source.clone());
        client
            .playback_info(1, "LOSSLESS")
            .await
            .expect("retry succeeded");
        let requests = requests.lock().expect("requests");
        assert_eq!(requests.len(), 2);
        assert!(used_old_token(&requests[0]), "{}", requests[0]);
        assert!(used_new_token(&requests[1]), "{}", requests[1]);
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn playback_info_refreshes_only_once_on_persistent_unauthorized() {
        let (base, requests) = recording_server(&[&unauthorized(), &unauthorized()]);
        let source = MockTokenSource::new();
        let client = V1Client::with_base_url("old-token".to_string(), "BR", base)
            .expect("base url")
            .with_token_source(source.clone());
        let error = client
            .playback_info(1, "LOSSLESS")
            .await
            .expect_err("still unauthorized");
        assert!(matches!(&error, PlaybackError::CredentialRevoked));
        let text = error.to_string();
        assert!(!text.contains("old-token"), "{text}");
        assert!(!text.contains("new-token"), "{text}");
        assert!(!text.contains("authorization"), "{text}");
        let requests = requests.lock().expect("requests");
        assert_eq!(requests.len(), 2);
        assert!(used_new_token(&requests[1]), "{}", requests[1]);
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn get_json_refreshes_once_on_unauthorized() {
        let (base, requests) = recording_server(&[&unauthorized(), &ok_json(r#"{"ok":true}"#)]);
        let source = MockTokenSource::new();
        let client = V1Client::with_base_url("old-token".to_string(), "BR", base)
            .expect("base url")
            .with_token_source(source.clone());
        let value = client
            .get_json("tracks/1", &[])
            .await
            .expect("retry succeeded");
        assert_eq!(value["ok"], true);
        let requests = requests.lock().expect("requests");
        assert_eq!(requests.len(), 2);
        assert!(used_old_token(&requests[0]), "{}", requests[0]);
        assert!(used_new_token(&requests[1]), "{}", requests[1]);
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn get_json_retries_a_rate_limit() {
        let limited = response("429 Too Many Requests", "Retry-After: 0\r\n", "");
        let ok = ok_json(r#"{"ok":true}"#);
        let (base, requests) = recording_server(&[&limited, &ok]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        let value = client
            .get_json("tracks/1", &[])
            .await
            .expect("retry succeeded");
        assert_eq!(value["ok"], true);
        assert_eq!(requests.lock().expect("requests").len(), 2);
    }

    #[tokio::test]
    async fn get_json_reports_a_persistent_rate_limit() {
        let limited = response("429 Too Many Requests", "Retry-After: 0\r\n", "");
        let (base, requests) = recording_server(&[&limited, &limited, &limited]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        let error = client
            .get_json("tracks/1", &[])
            .await
            .expect_err("still limited");
        let text = error.to_string();
        assert!(text.contains("429"), "{text}");
        assert_eq!(requests.lock().expect("requests").len(), 3);
    }

    #[tokio::test]
    async fn get_json_refreshes_only_once_on_persistent_unauthorized() {
        let (base, requests) = recording_server(&[&unauthorized(), &unauthorized()]);
        let source = MockTokenSource::new();
        let client = V1Client::with_base_url("old-token".to_string(), "BR", base)
            .expect("base url")
            .with_token_source(source.clone());
        let error = client
            .get_json("tracks/1", &[])
            .await
            .expect_err("still unauthorized");
        let text = format!("{error:#}");
        assert!(text.contains("401"), "{text}");
        assert!(!text.contains("old-token"), "{text}");
        assert!(!text.contains("new-token"), "{text}");
        assert!(!text.contains("authorization"), "{text}");
        assert!(!text.contains("bearer"), "{text}");
        let requests = requests.lock().expect("requests");
        assert_eq!(requests.len(), 2);
        assert!(used_new_token(&requests[1]), "{}", requests[1]);
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unauthorized_without_a_source_is_not_retried() {
        let (base, requests) = recording_server(&[&unauthorized()]);
        let client =
            V1Client::with_base_url("old-token".to_string(), "BR", base).expect("base url");
        let error = client
            .playback_info(1, "LOSSLESS")
            .await
            .expect_err("unauthorized");
        assert!(matches!(&error, PlaybackError::CredentialRevoked));
        assert_eq!(requests.lock().expect("requests").len(), 1);
    }

    #[tokio::test]
    async fn failed_refresh_returns_the_current_error_without_retrying() {
        let (base, requests) = recording_server(&[&unauthorized()]);
        let client = V1Client::with_base_url("old-token".to_string(), "BR", base)
            .expect("base url")
            .with_token_source(Arc::new(FailingTokenSource));
        let error = client
            .playback_info(1, "LOSSLESS")
            .await
            .expect_err("unauthorized");
        assert!(matches!(&error, PlaybackError::CredentialRevoked));
        let text = error.to_string();
        assert!(!text.contains("recusado"), "{text}");
        assert_eq!(requests.lock().expect("requests").len(), 1);
    }

    const TOKEN_UID_777: &str = "cabecalho.eyJ1aWQiOjc3N30.assinatura";
    const TOKEN_UID_NUMERIC_901: &str = "cabecalho.eyJ1aWQiOjkwMX0.assinatura";

    struct LiveTokenSource(&'static str);

    impl TokenSource for LiveTokenSource {
        fn access_token(&self) -> String {
            self.0.to_string()
        }

        fn refresh(&self) -> Pin<Box<dyn Future<Output = Result<String>> + Send + '_>> {
            let token = self.0.to_string();
            Box::pin(async move { Ok(token) })
        }
    }

    #[test]
    fn session_user_id_reads_the_uid_of_the_client_token() {
        let client = V1Client::new(TOKEN_UID_777.to_string(), "BR");
        assert_eq!(client.session_user_id().as_deref(), Some("777"));
        let numeric = V1Client::new(TOKEN_UID_NUMERIC_901.to_string(), "BR");
        assert_eq!(numeric.session_user_id().as_deref(), Some("901"));
    }

    #[test]
    fn session_user_id_prefers_the_live_token_source_after_login() {
        let client = V1Client::new(String::new(), "BR")
            .with_token_source(Arc::new(LiveTokenSource(TOKEN_UID_777)));
        assert_eq!(client.session_user_id().as_deref(), Some("777"));
    }

    #[test]
    fn session_user_id_is_absent_without_a_session_or_with_an_opaque_token() {
        assert_eq!(V1Client::new(String::new(), "BR").session_user_id(), None);
        assert_eq!(
            V1Client::new("token-opaco".to_string(), "BR").session_user_id(),
            None
        );
        let logged_out =
            V1Client::new(String::new(), "BR").with_token_source(Arc::new(LiveTokenSource("")));
        assert_eq!(logged_out.session_user_id(), None);
    }

    #[tokio::test]
    async fn favorites_refuse_a_blank_or_unsafe_user_without_any_request() {
        let (base, requests) = recording_server(&[&ok_json("{}")]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        for user in ["", "  ", "../admin", "a/b", "a?b"] {
            assert!(
                client.favorite_tracks(user, 100, 0).await.is_err(),
                "{user:?}"
            );
            assert!(
                client.favorite_albums(user, 100, 0).await.is_err(),
                "{user:?}"
            );
            assert!(
                client.favorite_artists(user, 100, 0).await.is_err(),
                "{user:?}"
            );
            assert!(
                client.favorite_playlists(user, 100, 0).await.is_err(),
                "{user:?}"
            );
            assert_eq!(
                client.add_favorite(user, "track", "1").await,
                Err(FavoriteError::Unauthorized),
                "{user:?}"
            );
            assert_eq!(
                client.remove_favorite(user, "track", "1").await,
                Err(FavoriteError::Unauthorized),
                "{user:?}"
            );
        }
        assert!(requests.lock().expect("requests").is_empty());
    }

    #[tokio::test]
    async fn favorite_tracks_builds_the_path_with_the_user_id() {
        let (base, requests) = recording_server(&[&ok_json("{}")]);
        let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base url");
        client
            .favorite_tracks("777", 100, 0)
            .await
            .expect("favorites");
        let requests = requests.lock().expect("requests");
        assert!(
            requests[0].starts_with("GET /v1/users/777/favorites/tracks?")
                || requests[0].starts_with("GET /users/777/favorites/tracks?"),
            "{}",
            requests[0]
        );
        assert!(!requests[0].contains("users//"), "{}", requests[0]);
    }

    #[tokio::test]
    async fn clones_share_the_refreshed_token() {
        let (base, requests) = recording_server(&[&unauthorized(), &ok_json("{}")]);
        let source = MockTokenSource::new();
        let client = V1Client::with_base_url("old-token".to_string(), "BR", base)
            .expect("base url")
            .with_token_source(source.clone());
        let clone = client.clone();
        clone
            .playback_info(1, "LOSSLESS")
            .await
            .expect("retry succeeded");
        assert_eq!(requests.lock().expect("requests").len(), 2);
        assert_eq!(client.current_token(), "new-token");
        assert_eq!(source.access_token(), "old-token");
    }
}
