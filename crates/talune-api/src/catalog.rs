use crate::auth::Auth;
use crate::store::StoredTokens;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU16, AtomicU8, Ordering};
use std::sync::Arc;
use talune_protocol::payloads::{
    AlbumCredits, AlbumReview, CatalogCreditsParams, CatalogDetailParams, CatalogExploreParams,
    CatalogHomeParams, CatalogItem, CatalogMoreParams, CatalogPage, CatalogSection,
    CollectionFeedEntry, CollectionFeedParams, CollectionFeedResult, CreditContributor, CreditRole,
    ImageTemplate, Quality, SaveLaterListParams, TrackArtist, TrackCredits, TrackDetail,
};
use talune_protocol::{
    audiences, catalog_feeds, catalog_limits, item_types, quality_tiers, section_kinds,
    section_layouts,
};

const API_BASE: &str = "https://api.tidal.com/v1";
const OPENAPI_BASE: &str = "https://openapi.tidal.com/v2";
const IMAGE_URL: &str = "https://resources.tidal.com/images/{id}/{size}x{size}.jpg";
const HOME_IMAGE_SIZES: [u32; 2] = [160, 320];
const ALBUM_IMAGE_SIZES: [u32; 5] = [80, 160, 320, 640, 1280];
const ARTIST_IMAGE_SIZES: [u32; 4] = [160, 320, 480, 750];
const PLAYLIST_IMAGE_SIZES: [u32; 6] = [160, 320, 480, 640, 750, 1080];
const DEFAULT_LOCALE: &str = "pt-BR";
const DEFAULT_HOME_LIMIT: u32 = 20;
const DEFAULT_MORE_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 100;
const MAX_HOME_SECTIONS: usize = 24;
const PERSONALIZED_DEVICES: [&str; 2] = ["BROWSER", "DESKTOP"];
const PERSONALIZED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
const MAX_RETRY_AFTER_SECS: u64 = 30;
const HOME_TTL_SECONDS: u64 = 300;
const DETAIL_TTL_SECONDS: u64 = 600;
const CLIENT_VERSION: &str = "2026.10.31";
const CREDITS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const CREDITS_PAGE: u32 = 100;
const MAX_CREDITS_TRACKS: u64 = 1000;
const MAX_SIMILAR_ARTISTS: usize = 50;
const SIMILAR_ARTISTS_PAGES: usize = 3;
const MAX_EXPLORE_LINKS: usize = 2;
const LATEST_RELEASE_YEARS: i64 = 1;
const ACTIVITY_FEED_PATH: &str = "feed/activities";
const ACTIVITY_FEED_DEVICE: &str = "BROWSER";
const ACTIVITY_NEW_ALBUM: &str = "NEW_ALBUM_RELEASE";
const ACTIVITY_NEW_MIX: &str = "NEW_HISTORY_MIX";
const FEED_IMAGE_SIZES: [u32; 6] = [160, 320, 480, 640, 750, 1080];

const SOURCE_NONE: u8 = 0;
const SOURCE_LEGACY: u8 = 1;
const SOURCE_OPENAPI: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatalogSource {
    #[default]
    Auto,
    Legacy,
    OpenApi,
}

impl CatalogSource {
    fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Legacy => "v1 pages/home",
            Self::OpenApi => "v2 dynamicPages",
        }
    }
}

/// A biografia do artista (`artists/{id}/bio`) no formato do wire 1.28
/// (`catalog.artistBio`): espelha `talune_protocol::payloads::ArtistBio` e
/// some quando o pin do protocolo chegar a 1.28.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistBio {
    pub source: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    Unauthorized,
    NotFound,
    RateLimited(Option<u64>),
    InvalidRequest(&'static str),
    Internal(&'static str),
}

impl CatalogError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::NotFound => "not_found",
            Self::RateLimited(_) => "rate_limited",
            Self::InvalidRequest(_) => "invalid_request",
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
            Self::InvalidRequest(text) => text,
            Self::Internal(text) => text,
        }
    }

    fn from_status(status: u16, retry_after: Option<u64>) -> Self {
        match status {
            401 => Self::Unauthorized,
            404 => Self::NotFound,
            429 => Self::RateLimited(retry_after.map(|value| value.min(MAX_RETRY_AFTER_SECS))),
            _ => Self::Internal("serviço indisponível"),
        }
    }
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for CatalogError {}

#[derive(Clone)]
pub struct Catalog {
    auth: Auth,
    http: reqwest::Client,
    base: String,
    openapi_base: String,
    source: CatalogSource,
    guest: Arc<tokio::sync::Mutex<Option<StoredTokens>>>,
    last_source: Arc<AtomicU8>,
    last_status: Arc<AtomicU16>,
}

struct TokenUse {
    token: String,
    audience: &'static str,
}

struct PageContext {
    country: String,
    locale: String,
    limit: u32,
}

type SectionsAndFeeds = (Vec<CatalogSection>, Vec<String>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CatalogFeed {
    #[default]
    ForYou,
    Editorial,
    Uploads,
}

impl CatalogFeed {
    fn parse(value: Option<&str>) -> std::result::Result<Self, CatalogError> {
        match value {
            None => Ok(Self::ForYou),
            Some(catalog_feeds::FOR_YOU) => Ok(Self::ForYou),
            Some(catalog_feeds::EDITORIAL) => Ok(Self::Editorial),
            Some(catalog_feeds::UPLOADS) => Ok(Self::Uploads),
            Some(_) => Err(CatalogError::InvalidRequest("feed inválido")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Cursor {
    v: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default)]
    offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locale: Option<String>,
}

impl Catalog {
    pub fn new(auth: Auth) -> Self {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            auth,
            http,
            base: API_BASE.to_string(),
            openapi_base: OPENAPI_BASE.to_string(),
            source: CatalogSource::Auto,
            guest: Arc::new(tokio::sync::Mutex::new(None)),
            last_source: Arc::new(AtomicU8::new(SOURCE_NONE)),
            last_status: Arc::new(AtomicU16::new(0)),
        }
    }

    pub fn with_source(mut self, source: CatalogSource) -> Self {
        self.source = source;
        self
    }

    #[cfg(test)]
    fn with_base_url(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    #[cfg(test)]
    fn with_openapi_base(mut self, base: impl Into<String>) -> Self {
        self.openapi_base = base.into();
        self
    }

    pub fn guest_available(&self) -> bool {
        self.auth.config().client_secret.is_some()
    }

    pub fn last_source(&self) -> &'static str {
        match self.last_source.load(Ordering::Relaxed) {
            SOURCE_LEGACY => "v1 pages/home",
            SOURCE_OPENAPI => "v2 dynamicPages",
            _ => CatalogSource::Auto.name(),
        }
    }

    pub fn last_status(&self) -> Option<u16> {
        match self.last_status.load(Ordering::Relaxed) {
            0 => None,
            value => Some(value),
        }
    }

    pub async fn home(
        &self,
        params: &CatalogHomeParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let feed = CatalogFeed::parse(params.feed.as_deref())?;
        let context = self.context(
            params.limit,
            params.country.as_deref(),
            params.locale.as_deref(),
            DEFAULT_HOME_LIMIT,
        )?;
        let result = tokio::time::timeout(CALL_TIMEOUT, self.home_inner(&context, params, feed))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?;
        result
    }

    pub async fn artist(
        &self,
        params: &CatalogDetailParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let id = numeric_id(&params.id)?;
        let context = self.context(
            params.limit,
            params.country.as_deref(),
            params.locale.as_deref(),
            DEFAULT_HOME_LIMIT,
        )?;
        tokio::time::timeout(CALL_TIMEOUT, self.artist_inner(id, &context))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn album(
        &self,
        params: &CatalogDetailParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let id = numeric_id(&params.id)?;
        let context = self.context(
            params.limit,
            params.country.as_deref(),
            params.locale.as_deref(),
            DEFAULT_HOME_LIMIT,
        )?;
        tokio::time::timeout(CALL_TIMEOUT, self.album_inner(id, &context))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn playlist(
        &self,
        params: &CatalogDetailParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let id = text_id(&params.id)?;
        let context = self.context(
            params.limit,
            params.country.as_deref(),
            params.locale.as_deref(),
            DEFAULT_HOME_LIMIT,
        )?;
        tokio::time::timeout(CALL_TIMEOUT, self.playlist_inner(&id, &context))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn more(
        &self,
        params: &CatalogMoreParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let cursor = decode_cursor(&params.cursor)?;
        let limit = clamp_limit(params.limit, DEFAULT_MORE_LIMIT)?;
        tokio::time::timeout(CALL_TIMEOUT, self.more_inner(cursor, limit))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn album_credits(
        &self,
        params: &CatalogCreditsParams,
    ) -> std::result::Result<AlbumCredits, CatalogError> {
        let id = numeric_id(&params.id)?;
        tokio::time::timeout(CREDITS_TIMEOUT, self.album_credits_inner(id))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn album_review(
        &self,
        params: &CatalogCreditsParams,
    ) -> std::result::Result<Option<AlbumReview>, CatalogError> {
        let id = numeric_id(&params.id)?;
        let token = self.token().await?;
        tokio::time::timeout(
            CALL_TIMEOUT,
            self.fetch_editorial(&format!("albums/{id}/review"), &token.token),
        )
        .await
        .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn artist_bio(
        &self,
        params: &CatalogCreditsParams,
    ) -> std::result::Result<Option<ArtistBio>, CatalogError> {
        let id = numeric_id(&params.id)?;
        let token = self.token().await?;
        let review = tokio::time::timeout(
            CALL_TIMEOUT,
            self.fetch_editorial(&format!("artists/{id}/bio"), &token.token),
        )
        .await
        .map_err(|_| CatalogError::Internal("tempo esgotado"))??;
        Ok(review.map(|review| ArtistBio {
            source: review.source,
            text: review.text,
        }))
    }

    pub async fn explore(
        &self,
        params: &CatalogExploreParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let context = self.context(
            params.limit,
            params.country.as_deref(),
            params.locale.as_deref(),
            DEFAULT_HOME_LIMIT,
        )?;
        tokio::time::timeout(CALL_TIMEOUT, self.explore_inner(&context, params))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn video(
        &self,
        params: &CatalogDetailParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let id = numeric_id(&params.id)?;
        let context = self.context(
            params.limit,
            params.country.as_deref(),
            params.locale.as_deref(),
            DEFAULT_HOME_LIMIT,
        )?;
        tokio::time::timeout(CALL_TIMEOUT, self.video_inner(id, &context))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn mixes(
        &self,
        params: &SaveLaterListParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let limit = clamp_limit(params.limit, catalog_limits::DEFAULT)?;
        if let Some(raw) = params.cursor.as_deref() {
            let cursor = decode_cursor(raw)?;
            if cursor.path.is_none()
                || cursor.detail.is_some()
                || cursor.kind.as_deref() != Some(section_kinds::MIX_LIST)
            {
                return Err(CatalogError::InvalidRequest("cursor inválido"));
            }
            let token = self.token().await?;
            if token.audience != audiences::USER {
                return Err(CatalogError::Unauthorized);
            }
            return tokio::time::timeout(CALL_TIMEOUT, self.more_inner(cursor, limit))
                .await
                .map_err(|_| CatalogError::Internal("tempo esgotado"))?;
        }
        let context = self.context(Some(limit), None, None, DEFAULT_HOME_LIMIT)?;
        tokio::time::timeout(CALL_TIMEOUT, self.mixes_inner(&context))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    pub async fn feed(
        &self,
        params: &CollectionFeedParams,
    ) -> std::result::Result<CollectionFeedResult, CatalogError> {
        let limit = clamp_limit(params.limit, catalog_limits::DEFAULT)?;
        let context = self.context(Some(limit), None, None, catalog_limits::DEFAULT)?;
        tokio::time::timeout(CALL_TIMEOUT, self.feed_inner(&context, limit))
            .await
            .map_err(|_| CatalogError::Internal("tempo esgotado"))?
    }

    fn context(
        &self,
        limit: Option<u32>,
        country: Option<&str>,
        locale: Option<&str>,
        default_limit: u32,
    ) -> std::result::Result<PageContext, CatalogError> {
        let limit = clamp_limit(limit, default_limit)?;
        let country = country
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_ascii_uppercase())
            .unwrap_or_else(|| self.auth.config().country.clone());
        let locale = locale
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_LOCALE)
            .to_string();
        Ok(PageContext {
            country,
            locale,
            limit,
        })
    }

    async fn token(&self) -> std::result::Result<TokenUse, CatalogError> {
        if let Ok(tokens) = self.auth.valid_tokens().await {
            if !tokens.access_token.is_empty() {
                return Ok(TokenUse {
                    token: tokens.access_token,
                    audience: audiences::USER,
                });
            }
        }
        if !self.guest_available() {
            return Err(CatalogError::Unauthorized);
        }
        let mut guard = self.guest.lock().await;
        if let Some(tokens) = guard.as_ref() {
            if tokens.has_access_token() && !tokens.is_expired() {
                return Ok(TokenUse {
                    token: tokens.access_token.clone(),
                    audience: audiences::GUEST,
                });
            }
        }
        let tokens = self
            .auth
            .client_credentials()
            .await
            .map_err(|_| CatalogError::Internal("credencial de serviço indisponível"))?;
        if !tokens.has_access_token() {
            return Err(CatalogError::Internal("credencial de serviço indisponível"));
        }
        let token = tokens.access_token.clone();
        *guard = Some(tokens);
        Ok(TokenUse {
            token,
            audience: audiences::GUEST,
        })
    }

    async fn home_inner(
        &self,
        context: &PageContext,
        params: &CatalogHomeParams,
        feed: CatalogFeed,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        if feed == CatalogFeed::Uploads {
            return Err(CatalogError::InvalidRequest("feed uploads indisponível"));
        }
        let token = self.token().await?;
        let (sections, feeds) = match feed {
            CatalogFeed::Editorial => self.editorial_sections(context, &token.token).await?,
            _ => {
                let audience = token.audience;
                let openapi = self.source == CatalogSource::OpenApi;
                let token_text = token.token.as_str();
                resolve_for_you_sections(
                    audience,
                    openapi,
                    || {
                        let this = self;
                        async move {
                            let personal = tokio::time::timeout(
                                PERSONALIZED_TIMEOUT,
                                this.fetch_personalized_sections(context, token_text),
                            )
                            .await
                            .map_err(|_| CatalogError::Internal("tempo esgotado"))??;
                            this.record_source(SOURCE_LEGACY);
                            Ok(personal)
                        }
                    },
                    || {
                        let this = self;
                        async move {
                            let (generic, feeds) =
                                this.generic_sections(context, token_text).await?;
                            Ok((home_sections(audience, Vec::new(), generic), feeds))
                        }
                    },
                )
                .await?
            }
        };
        let mut page = CatalogPage::new(sections);
        page.feeds = feeds;
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.seed = params.seed.clone();
        page.ttl_seconds = Some(HOME_TTL_SECONDS);
        page.images = image_template(HOME_IMAGE_SIZES);
        Ok(page)
    }

    async fn editorial_sections(
        &self,
        context: &PageContext,
        token: &str,
    ) -> std::result::Result<(Vec<CatalogSection>, Vec<String>), CatalogError> {
        for device in PERSONALIZED_DEVICES {
            let value = self
                .fetch_personal_page("pages/staff_picks", device, context, token)
                .await;
            if let Some((sections, feeds)) = editorial_page(value, context)? {
                return Ok((sections, feeds));
            }
        }
        Err(CatalogError::InvalidRequest("feed editorial indisponível"))
    }

    async fn generic_sections(
        &self,
        context: &PageContext,
        token: &str,
    ) -> std::result::Result<(Vec<CatalogSection>, Vec<String>), CatalogError> {
        let legacy = if self.source == CatalogSource::OpenApi {
            Err(CatalogError::NotFound)
        } else {
            self.fetch_home_legacy(context, token).await
        };
        match legacy {
            Ok(value) => {
                self.record_source(SOURCE_LEGACY);
                Ok((
                    normalize_v1_page(&value, context),
                    home_feeds(feeds_from(&value)),
                ))
            }
            Err(CatalogError::NotFound) if self.source != CatalogSource::Legacy => {
                let value = self.fetch_home_openapi(context, token).await?;
                self.record_source(SOURCE_OPENAPI);
                Ok((
                    normalize_v2_page(&value, context),
                    home_feeds(feeds_from(&value)),
                ))
            }
            Err(error) => Err(error),
        }
    }

    async fn fetch_personalized_sections(
        &self,
        context: &PageContext,
        token: &str,
    ) -> std::result::Result<SectionsAndFeeds, CatalogError> {
        let mut for_you: Option<Value> = None;
        let mut hard_error: Option<CatalogError> = None;
        for device in PERSONALIZED_DEVICES {
            match self
                .fetch_personal_page("pages/for_you", device, context, token)
                .await
            {
                Ok(value) => {
                    for_you = Some(value);
                    break;
                }
                Err(CatalogError::NotFound) => {}
                Err(error) => {
                    hard_error = Some(error);
                }
            }
        }
        if let Some(value) = for_you.as_ref() {
            let (sections, feeds) = personal_sections_and_feeds(Some(value), None, context);
            if !sections.is_empty() {
                return Ok((sections, feeds));
            }
        }
        match self
            .fetch_personal_page("pages/my_collection_my_mixes", "BROWSER", context, token)
            .await
        {
            Ok(value) => Ok(personal_sections_and_feeds(
                for_you.as_ref(),
                Some(&value),
                context,
            )),
            Err(CatalogError::NotFound) => match (for_you, hard_error) {
                (Some(value), _) => Ok(personal_sections_and_feeds(Some(&value), None, context)),
                (None, Some(error)) => Err(error),
                (None, None) => Ok((Vec::new(), Vec::new())),
            },
            Err(error) => Err(error),
        }
    }

    async fn fetch_personal_page(
        &self,
        path: &str,
        device: &str,
        context: &PageContext,
        token: &str,
    ) -> std::result::Result<Value, CatalogError> {
        self.get_json(
            path,
            &[
                ("countryCode", context.country.clone()),
                ("deviceType", device.to_string()),
                ("locale", context.locale.clone()),
            ],
            token,
        )
        .await
    }

    async fn mixes_inner(
        &self,
        context: &PageContext,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let token = self.token().await?;
        if token.audience != audiences::USER {
            return Err(CatalogError::Unauthorized);
        }
        let mut sections = Vec::new();
        let mut last_error = None;
        let mut succeeded = false;
        for device in PERSONALIZED_DEVICES {
            match self
                .fetch_personal_page(
                    "pages/my_collection_my_mixes",
                    device,
                    context,
                    &token.token,
                )
                .await
            {
                Ok(value) => {
                    sections = mix_sections(&value, context);
                    succeeded = true;
                    break;
                }
                Err(CatalogError::NotFound) => {}
                Err(error) => last_error = Some(error),
            }
        }
        if !succeeded {
            if let Some(error) = last_error {
                return Err(error);
            }
        }
        let mut page = CatalogPage::new(sections);
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.ttl_seconds = Some(HOME_TTL_SECONDS);
        page.images = image_template(PLAYLIST_IMAGE_SIZES);
        Ok(page)
    }

    async fn feed_inner(
        &self,
        context: &PageContext,
        limit: u32,
    ) -> std::result::Result<CollectionFeedResult, CatalogError> {
        let token = self.token().await?;
        if token.audience != audiences::USER {
            return Err(CatalogError::Unauthorized);
        }
        let value = self
            .get_json_at(
                &self.openapi_base,
                ACTIVITY_FEED_PATH,
                &[
                    ("deviceType", ACTIVITY_FEED_DEVICE.to_string()),
                    ("locale", context.locale.clone()),
                ],
                &token.token,
                false,
            )
            .await?;
        Ok(activity_feed(&value, limit))
    }

    async fn artist_inner(
        &self,
        id: i64,
        context: &PageContext,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let token = self.token().await?;
        let artist = self
            .get_json(
                &format!("artists/{id}"),
                &self.standard_query(context),
                &token.token,
            )
            .await?;
        let mut item = item_from_v1("ARTIST", &artist).ok_or(CatalogError::NotFound)?;
        if item.description.is_none() {
            if let Ok(Some(review)) = self
                .fetch_editorial(&format!("artists/{id}/bio"), &token.token)
                .await
            {
                item.description = Some(review.text);
            }
        }
        let mut sections = Vec::new();

        if let Ok(value) = self
            .get_json(
                &format!("artists/{id}/toptracks"),
                &self.paged_query(context, context.limit, 0),
                &token.token,
            )
            .await
        {
            let base = artist_cursor_base(id, "top_tracks", "Mais tocadas", context);
            sections.extend(artist_top_tracks_section(&value, context.limit, base));
        }

        for (kind, filter, title) in ARTIST_DISCOGRAPHY_SECTIONS {
            if let Ok(value) = self
                .get_json(
                    &format!("artists/{id}/albums"),
                    &[
                        ("countryCode", context.country.clone()),
                        ("filter", filter.to_string()),
                        ("limit", context.limit.to_string()),
                        ("offset", "0".to_string()),
                    ],
                    &token.token,
                )
                .await
            {
                let base = artist_cursor_base(id, kind, title, context);
                sections.extend(artist_discography_section(&value, context.limit, base));
            }
        }

        if let Ok(value) = self
            .get_json(
                &format!("artists/{id}/videos"),
                &self.paged_query(context, context.limit, 0),
                &token.token,
            )
            .await
        {
            if let Some(section) = artist_videos_section(&value, context.limit) {
                sections.push(section);
            }
        }
        if let Some(section) = self.similar_artists_section(id, context, &token).await {
            sections.push(section);
        }
        if let Some(albums) = sections
            .iter()
            .find(|section| section.id == "albums")
            .map(|section| section.items.clone())
        {
            if let Some(section) = latest_release_section(albums, utc_today()) {
                sections.insert(0, section);
            }
        }

        let mut page = CatalogPage::new(sections);
        page.item = Some(item);
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.ttl_seconds = Some(DETAIL_TTL_SECONDS);
        page.images = image_template(ARTIST_IMAGE_SIZES);
        Ok(page)
    }

    async fn album_inner(
        &self,
        id: i64,
        context: &PageContext,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let token = self.token().await?;
        let album = self
            .get_json(
                &format!("albums/{id}"),
                &self.standard_query(context),
                &token.token,
            )
            .await?;
        let item = item_from_v1("ALBUM", &album).ok_or(CatalogError::NotFound)?;
        let tracks = self
            .get_json(
                &format!("albums/{id}/tracks"),
                &self.paged_query(context, context.limit, 0),
                &token.token,
            )
            .await?;
        let sections = track_section(
            "tracks",
            "Faixas",
            &tracks,
            context.limit,
            Cursor {
                v: 1,
                path: None,
                detail: Some("album".to_string()),
                id: Some(id.to_string()),
                section: Some("tracks".to_string()),
                kind: Some("tracks".to_string()),
                title: Some("Faixas".to_string()),
                offset: 0,
                country: Some(context.country.clone()),
                locale: Some(context.locale.clone()),
            },
        );
        let mut item = item;
        if item.quality_tier.as_deref() != Some(quality_tiers::HI_RES) {
            if let Some(track_tier) = sections
                .iter()
                .flat_map(|s| &s.items)
                .filter_map(|t| t.quality_tier.as_ref())
                .find(|tier| *tier == quality_tiers::HI_RES)
            {
                item.quality_tier = Some(track_tier.clone());
            }
        }
        let mut page = CatalogPage::new(sections);
        page.item = Some(item);
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.ttl_seconds = Some(DETAIL_TTL_SECONDS);
        page.images = image_template(ALBUM_IMAGE_SIZES);
        Ok(page)
    }

    async fn playlist_inner(
        &self,
        id: &str,
        context: &PageContext,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let token = self.token().await?;
        if is_mix_id(id) {
            match self.mix_inner(id, context, &token).await {
                Ok(page) => return Ok(page),
                Err(CatalogError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        self.playlist_v1_inner(id, context, &token).await
    }

    async fn mix_inner(
        &self,
        id: &str,
        context: &PageContext,
        token: &TokenUse,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let value = self
            .get_json(
                "pages/mix",
                &[
                    ("mixId", id.to_string()),
                    ("countryCode", context.country.clone()),
                    ("deviceType", "BROWSER".to_string()),
                    ("locale", context.locale.clone()),
                ],
                &token.token,
            )
            .await?;
        let (item, section) =
            normalize_mix_page(id, &value, context).ok_or(CatalogError::NotFound)?;
        let mut sections = Vec::new();
        if let Some(section) = section {
            sections.push(section);
        }
        let mut page = CatalogPage::new(sections);
        page.item = Some(item);
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.ttl_seconds = Some(DETAIL_TTL_SECONDS);
        page.images = image_template(PLAYLIST_IMAGE_SIZES);
        Ok(page)
    }

    async fn playlist_v1_inner(
        &self,
        id: &str,
        context: &PageContext,
        token: &TokenUse,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let playlist = self
            .get_json(
                &format!("playlists/{id}"),
                &self.standard_query(context),
                &token.token,
            )
            .await?;
        let item = item_from_v1("PLAYLIST", &playlist).ok_or(CatalogError::NotFound)?;
        let tracks = self
            .get_json(
                &format!("playlists/{id}/tracks"),
                &self.paged_query(context, context.limit, 0),
                &token.token,
            )
            .await?;
        let sections = track_section(
            "tracks",
            "Faixas",
            &tracks,
            context.limit,
            Cursor {
                v: 1,
                path: None,
                detail: Some("playlist".to_string()),
                id: Some(id.to_string()),
                section: Some("tracks".to_string()),
                kind: Some("tracks".to_string()),
                title: Some("Faixas".to_string()),
                offset: 0,
                country: Some(context.country.clone()),
                locale: Some(context.locale.clone()),
            },
        );
        let mut page = CatalogPage::new(sections);
        page.item = Some(item);
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.ttl_seconds = Some(DETAIL_TTL_SECONDS);
        page.images = image_template(PLAYLIST_IMAGE_SIZES);
        Ok(page)
    }

    async fn more_inner(
        &self,
        cursor: Cursor,
        limit: u32,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let token = self.token().await?;
        let country = cursor
            .country
            .clone()
            .unwrap_or_else(|| self.auth.config().country.clone());
        let locale = cursor
            .locale
            .clone()
            .unwrap_or_else(|| DEFAULT_LOCALE.to_string());
        let section_id = cursor.section.clone().unwrap_or_else(|| "more".to_string());
        let title = cursor.title.clone().unwrap_or_else(|| "Mais".to_string());
        let kind = cursor.kind.clone().unwrap_or_else(|| "unknown".to_string());

        if cursor.detail.as_deref() == Some(ARTIST_DISCOGRAPHY_DETAIL) {
            let (path, filter) = cursor
                .id
                .as_deref()
                .and_then(|id| artist_discography_request(id, &section_id))
                .ok_or(CatalogError::InvalidRequest("cursor inválido"))?;
            let mut query = vec![
                ("countryCode", country.clone()),
                ("limit", limit.to_string()),
                ("offset", cursor.offset.to_string()),
            ];
            if let Some(filter) = filter {
                query.push(("filter", filter.to_string()));
            }
            let value = self.get_json(&path, &query, &token.token).await?;
            let section = if filter.is_some() {
                artist_discography_section(&value, limit, cursor)
            } else {
                artist_top_tracks_section(&value, limit, cursor)
            };
            let mut page = CatalogPage::new(section.into_iter().collect());
            page.audience = Some(token.audience.to_string());
            page.country = Some(country);
            page.locale = Some(locale);
            page.ttl_seconds = Some(DETAIL_TTL_SECONDS);
            page.images = image_template(ARTIST_IMAGE_SIZES);
            return Ok(page);
        }

        let (items, total, next_path) = if let Some(detail) = cursor.detail.as_deref() {
            let id = cursor
                .id
                .as_deref()
                .ok_or(CatalogError::InvalidRequest("cursor inválido"))?;
            let value = match detail {
                "album" => {
                    let id = numeric_id(id)?;
                    self.get_json(
                        &format!("albums/{id}/tracks"),
                        &[
                            ("countryCode", country.clone()),
                            ("limit", limit.to_string()),
                            ("offset", cursor.offset.to_string()),
                        ],
                        &token.token,
                    )
                    .await?
                }
                "playlist" => {
                    let id = text_id(id)?;
                    self.get_json(
                        &format!("playlists/{id}/tracks"),
                        &[
                            ("countryCode", country.clone()),
                            ("limit", limit.to_string()),
                            ("offset", cursor.offset.to_string()),
                        ],
                        &token.token,
                    )
                    .await?
                }
                _ => return Err(CatalogError::InvalidRequest("cursor inválido")),
            };
            let raw = map_items("TRACK", &value, limit);
            let total = value
                .get("totalNumberOfItems")
                .and_then(Value::as_u64)
                .or_else(|| value.get("total").and_then(Value::as_u64));
            (raw, total, None)
        } else {
            let path = cursor
                .path
                .as_deref()
                .ok_or(CatalogError::InvalidRequest("cursor inválido"))?;
            if !path.starts_with("pages/data/") {
                return Err(CatalogError::InvalidRequest("cursor inválido"));
            }
            let value = self
                .get_json(
                    path,
                    &[
                        ("countryCode", country.clone()),
                        ("deviceType", "DESKTOP".to_string()),
                        ("locale", locale.clone()),
                        ("limit", limit.to_string()),
                        ("offset", cursor.offset.to_string()),
                    ],
                    &token.token,
                )
                .await?;
            let source = match cursor.kind.as_deref() {
                Some("track_list") => "TRACK",
                Some("artist_list") => "ARTIST",
                Some("playlist_list") => "PLAYLIST",
                Some("mix_list") => "MIX",
                Some("video_list") => "VIDEO",
                _ => "ALBUM",
            };
            let items = map_items(source, &value, limit);
            let items = if source == "ALBUM" {
                sort_albums(dedupe_albums(items))
            } else {
                items
            };
            let total = value.get("totalNumberOfItems").and_then(Value::as_u64);
            (items, total, Some(path.to_string()))
        };

        let next_cursor = match (total, next_path) {
            (Some(total), Some(path)) if total > cursor.offset + items.len() as u64 => {
                encode_cursor(&Cursor {
                    v: 1,
                    path: Some(path),
                    detail: None,
                    id: None,
                    section: Some(section_id.clone()),
                    kind: Some(kind.clone()),
                    title: Some(title.clone()),
                    offset: cursor.offset + items.len() as u64,
                    country: Some(country.clone()),
                    locale: Some(locale.clone()),
                })
            }
            (Some(total), None) if total > cursor.offset + items.len() as u64 => {
                encode_cursor(&Cursor {
                    v: 1,
                    path: None,
                    detail: cursor.detail.clone(),
                    id: cursor.id.clone(),
                    section: Some(section_id.clone()),
                    kind: Some(kind.clone()),
                    title: Some(title.clone()),
                    offset: cursor.offset + items.len() as u64,
                    country: Some(country.clone()),
                    locale: Some(locale.clone()),
                })
            }
            _ => None,
        };

        let mut section = CatalogSection::new(section_id, kind, title, items);
        section.layout = Some(section_layouts::GRID.to_string());
        section.next_cursor = next_cursor;
        section.total = total;

        let mut page = CatalogPage::new(vec![section]);
        page.audience = Some(token.audience.to_string());
        page.country = Some(country);
        page.locale = Some(locale);
        page.ttl_seconds = Some(HOME_TTL_SECONDS);
        page.images = image_template(HOME_IMAGE_SIZES);
        Ok(page)
    }

    /// Um texto editorial (`albums/{id}/review`, `artists/{id}/bio`) em
    /// texto corrido; `None` quando a origem não tem um (404) ou o texto
    /// vem vazio.
    async fn fetch_editorial(
        &self,
        path: &str,
        token: &str,
    ) -> std::result::Result<Option<AlbumReview>, CatalogError> {
        match self.get_json(path, &[], token).await {
            Ok(value) => Ok(review_from(&value)),
            Err(CatalogError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn album_credits_inner(
        &self,
        id: i64,
    ) -> std::result::Result<AlbumCredits, CatalogError> {
        let token = self.token().await?;
        let review = self
            .fetch_editorial(&format!("albums/{id}/review"), &token.token)
            .await?;
        let credits = self
            .get_json(&format!("albums/{id}/credits"), &[], &token.token)
            .await?;
        let roles = credit_roles(&credits);
        let mut tracks = Vec::new();
        let mut offset = 0u64;
        while offset < MAX_CREDITS_TRACKS {
            let page = match self
                .get_json(
                    &format!("albums/{id}/items/credits"),
                    &[
                        ("limit", CREDITS_PAGE.to_string()),
                        ("offset", offset.to_string()),
                    ],
                    &token.token,
                )
                .await
            {
                Ok(value) => value,
                Err(CatalogError::NotFound) => break,
                Err(error) => return Err(error),
            };
            let consumed = page
                .get("items")
                .and_then(Value::as_array)
                .map_or(0, |items| items.len() as u64);
            if consumed == 0 {
                break;
            }
            tracks.extend(track_credits(&page));
            offset += consumed;
            let total = page.get("totalNumberOfItems").and_then(Value::as_u64);
            if total.is_some_and(|total| offset >= total) {
                break;
            }
        }
        tracks.truncate(MAX_CREDITS_TRACKS as usize);
        Ok(AlbumCredits {
            review,
            roles,
            tracks,
        })
    }

    async fn explore_inner(
        &self,
        context: &PageContext,
        params: &CatalogExploreParams,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let token = self.token().await?;
        let value = self
            .get_json("pages/explore", &self.standard_query(context), &token.token)
            .await?;
        let mut sections = normalize_v1_page_with_title(&value, context, "Explorar");
        for path in explore_links(&value).into_iter().take(MAX_EXPLORE_LINKS) {
            if let Ok(linked) = self
                .get_json(&path, &self.standard_query(context), &token.token)
                .await
            {
                let linked = normalize_v1_page_with_title(&linked, context, "Novidades");
                sections = merge_home_sections(sections, linked);
            }
        }
        let mut page = CatalogPage::new(sections);
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.seed = params.seed.clone();
        page.ttl_seconds = Some(HOME_TTL_SECONDS);
        page.images = image_template(HOME_IMAGE_SIZES);
        Ok(page)
    }

    async fn video_inner(
        &self,
        id: i64,
        context: &PageContext,
    ) -> std::result::Result<CatalogPage, CatalogError> {
        let token = self.token().await?;
        let value = self
            .get_json(
                &format!("videos/{id}"),
                &self.standard_query(context),
                &token.token,
            )
            .await?;
        let item = item_from_v1("VIDEO", &value).ok_or(CatalogError::NotFound)?;
        let sections = self
            .similar_videos(&id.to_string(), item.artist_id.as_deref(), context, &token)
            .await;
        let mut page = CatalogPage::new(sections);
        page.item = Some(item);
        page.audience = Some(token.audience.to_string());
        page.country = Some(context.country.clone());
        page.locale = Some(context.locale.clone());
        page.ttl_seconds = Some(DETAIL_TTL_SECONDS);
        Ok(page)
    }

    async fn similar_videos(
        &self,
        id: &str,
        artist_id: Option<&str>,
        context: &PageContext,
        token: &TokenUse,
    ) -> Vec<CatalogSection> {
        let query = vec![
            (
                "include",
                "suggestedVideos,suggestedVideos.thumbnailArt,suggestedVideos.artists".to_string(),
            ),
            ("countryCode", context.country.clone()),
        ];
        let mut items = match self
            .get_json_at(
                &self.openapi_base,
                &format!("videos/{id}/relationships/suggestedVideos"),
                &query,
                &token.token,
                true,
            )
            .await
        {
            Ok(value) => openapi_video_items(&value)
                .into_iter()
                .take(context.limit as usize)
                .collect(),
            Err(_) => Vec::new(),
        };
        items.retain(|item| item.id != id);
        if items.is_empty() {
            if let Some(artist_id) = artist_id {
                if let Ok(value) = self
                    .get_json(
                        &format!("artists/{artist_id}/videos"),
                        &self.paged_query(context, context.limit, 0),
                        &token.token,
                    )
                    .await
                {
                    items = map_items("VIDEO", &value, context.limit);
                    items.retain(|item| item.id != id);
                }
            }
        }
        if items.is_empty() {
            return Vec::new();
        }
        let mut section = CatalogSection::new(
            section_kinds::SIMILAR_VIDEOS,
            section_kinds::SIMILAR_VIDEOS,
            "Vídeos relacionados",
            items,
        );
        section.layout = Some(section_layouts::GRID.to_string());
        vec![section]
    }

    async fn similar_artists_section(
        &self,
        id: i64,
        context: &PageContext,
        token: &TokenUse,
    ) -> Option<CatalogSection> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..SIMILAR_ARTISTS_PAGES {
            let mut query = vec![
                (
                    "include",
                    "similarArtists,similarArtists.profileArt".to_string(),
                ),
                ("countryCode", context.country.clone()),
            ];
            if let Some(value) = cursor.as_ref() {
                query.push(("page[cursor]", value.clone()));
            }
            let value = self
                .get_json_at(
                    &self.openapi_base,
                    &format!("artists/{id}/relationships/similarArtists"),
                    &query,
                    &token.token,
                    true,
                )
                .await
                .ok()?;
            let found = openapi_artist_items(&value);
            if found.is_empty() {
                break;
            }
            items.extend(found);
            cursor = jsonapi_next_cursor(&value);
            if cursor.is_none() || items.len() >= MAX_SIMILAR_ARTISTS {
                break;
            }
        }
        let mut items = dedupe_items(items);
        items.truncate(MAX_SIMILAR_ARTISTS);
        if items.is_empty() {
            return None;
        }
        let mut section = CatalogSection::new(
            section_kinds::SIMILAR_ARTISTS,
            section_kinds::SIMILAR_ARTISTS,
            "Artistas relacionados",
            items,
        );
        section.layout = Some(section_layouts::GRID.to_string());
        Some(section)
    }

    fn standard_query(&self, context: &PageContext) -> Vec<(&'static str, String)> {
        vec![
            ("countryCode", context.country.clone()),
            ("deviceType", "DESKTOP".to_string()),
            ("locale", context.locale.clone()),
        ]
    }

    fn paged_query(
        &self,
        context: &PageContext,
        limit: u32,
        offset: u32,
    ) -> Vec<(&'static str, String)> {
        vec![
            ("countryCode", context.country.clone()),
            ("deviceType", "DESKTOP".to_string()),
            ("locale", context.locale.clone()),
            ("limit", limit.to_string()),
            ("offset", offset.to_string()),
        ]
    }

    async fn fetch_home_legacy(
        &self,
        context: &PageContext,
        token: &str,
    ) -> std::result::Result<Value, CatalogError> {
        self.get_json("pages/home", &self.standard_query(context), token)
            .await
    }

    async fn fetch_home_openapi(
        &self,
        context: &PageContext,
        token: &str,
    ) -> std::result::Result<Value, CatalogError> {
        let mut last = CatalogError::NotFound;
        for page_type in ["HOME_FREE", "HOME_STATIC"] {
            let query = vec![
                ("countryCode", context.country.clone()),
                ("locale", context.locale.clone()),
                ("deviceType", "DESKTOP".to_string()),
                ("systemType", "DESKTOP".to_string()),
                ("clientVersion", CLIENT_VERSION.to_string()),
                ("include", "modules".to_string()),
                ("filter[pageType]", page_type.to_string()),
            ];
            match self
                .get_json_at(&self.openapi_base, "dynamicPages", &query, token, true)
                .await
            {
                Ok(value) => return Ok(value),
                Err(error) => {
                    let retry = page_type == "HOME_FREE"
                        && matches!(error, CatalogError::NotFound | CatalogError::Internal(_));
                    if !retry {
                        return Err(error);
                    }
                    last = error;
                }
            }
        }
        Err(last)
    }

    async fn get_json(
        &self,
        path: &str,
        query: &[(&str, String)],
        token: &str,
    ) -> std::result::Result<Value, CatalogError> {
        self.get_json_at(&self.base, path, query, token, false)
            .await
    }

    async fn get_json_at(
        &self,
        base: &str,
        path: &str,
        query: &[(&str, String)],
        token: &str,
        jsonapi: bool,
    ) -> std::result::Result<Value, CatalogError> {
        let url = format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        let accept = if jsonapi {
            "application/vnd.api+json"
        } else {
            "application/json"
        };
        let request = self
            .http
            .get(&url)
            .query(query)
            .timeout(REQUEST_TIMEOUT)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(ACCEPT, accept)
            .header(USER_AGENT, "Talune/0.1 (Windows)");
        let request = if jsonapi {
            request.header("x-tidal-client-version", CLIENT_VERSION)
        } else {
            request
        };
        let response = request
            .send()
            .await
            .map_err(|_| CatalogError::Internal("falha de rede"))?;
        let status = response.status().as_u16();
        self.last_status.store(status, Ordering::Relaxed);
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        let text = response
            .text()
            .await
            .map_err(|_| CatalogError::Internal("resposta ilegível"))?;
        if !(200..300).contains(&status) {
            return Err(CatalogError::from_status(status, retry_after));
        }
        serde_json::from_str(&text).map_err(|_| CatalogError::Internal("resposta inválida"))
    }

    fn record_source(&self, source: u8) {
        self.last_source.store(source, Ordering::Relaxed);
    }
}

fn clamp_limit(limit: Option<u32>, default_limit: u32) -> std::result::Result<u32, CatalogError> {
    let value = limit.unwrap_or(default_limit);
    if !(1..=MAX_LIMIT).contains(&value) {
        return Err(CatalogError::InvalidRequest("limite inválido"));
    }
    Ok(value)
}

fn text_id(id: &str) -> std::result::Result<String, CatalogError> {
    let value = id.trim();
    if value.is_empty() || value.len() > 128 {
        return Err(CatalogError::InvalidRequest("id inválido"));
    }
    Ok(value.to_string())
}

fn numeric_id(id: &str) -> std::result::Result<i64, CatalogError> {
    let value = text_id(id)?;
    value
        .parse::<i64>()
        .map_err(|_| CatalogError::InvalidRequest("id inválido"))
}

fn encode_cursor(cursor: &Cursor) -> Option<String> {
    serde_json::to_vec(cursor)
        .ok()
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        .filter(|value| value.len() <= 2048)
}

fn decode_cursor(raw: &str) -> std::result::Result<Cursor, CatalogError> {
    if raw.is_empty() || raw.len() > 2048 {
        return Err(CatalogError::InvalidRequest("cursor inválido"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| CatalogError::InvalidRequest("cursor inválido"))?;
    let cursor: Cursor = serde_json::from_slice(&bytes)
        .map_err(|_| CatalogError::InvalidRequest("cursor inválido"))?;
    if cursor.v != 1 || (cursor.path.is_none() && cursor.detail.is_none()) {
        return Err(CatalogError::InvalidRequest("cursor inválido"));
    }
    if let Some(path) = &cursor.path {
        if !path.starts_with("pages/data/") {
            return Err(CatalogError::InvalidRequest("cursor inválido"));
        }
    }
    if let Some(detail) = &cursor.detail {
        if !matches!(
            detail.as_str(),
            "album" | "playlist" | ARTIST_DISCOGRAPHY_DETAIL
        ) {
            return Err(CatalogError::InvalidRequest("cursor inválido"));
        }
    }
    Ok(cursor)
}

fn image_template(sizes: impl AsRef<[u32]>) -> Option<ImageTemplate> {
    Some(ImageTemplate {
        url: IMAGE_URL.to_string(),
        sizes: sizes.as_ref().to_vec(),
    })
}

fn image_id(raw: &str) -> Option<String> {
    image_id_with_ratio(raw, true)
}

fn any_ratio_image_id(raw: &str) -> Option<String> {
    image_id_with_ratio(raw, false)
}

fn image_id_with_ratio(raw: &str, require_square: bool) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Some((scheme, _)) = value.split_once("://") {
        if !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        let url = url::Url::parse(value).ok()?;
        if url.host_str()? != "resources.tidal.com"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let segments: Vec<&str> = url.path_segments()?.collect();
        if segments.first().copied() != Some("images") || segments.len() < 3 {
            return None;
        }
        let file = segments.last().copied()?;
        let dimensions = file.strip_suffix(".jpg")?;
        let (width, height) = dimensions.split_once('x')?;
        if require_square && width != height {
            return None;
        }
        let id = segments[1..segments.len() - 1].join("/");
        return valid_image_id(&id);
    }
    let id = value.replace('-', "/");
    valid_image_id(&id)
}

fn valid_image_id(id: &str) -> Option<String> {
    if id.is_empty() || id.len() > 256 {
        return None;
    }
    if !id
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '/')
    {
        return None;
    }
    if id.starts_with('/') || id.ends_with('/') || id.contains("//") {
        return None;
    }
    Some(id.to_string())
}

fn video_cover_id(value: &Value) -> Option<String> {
    let raw = value.get("videoCover").and_then(Value::as_str)?.trim();
    if raw.contains("://") {
        return None;
    }
    valid_image_id(&raw.replace('-', "/"))
}

fn field_image(value: &Value, fields: &[&str]) -> Option<String> {
    fields
        .iter()
        .find_map(|field| value.get(*field).and_then(Value::as_str).and_then(image_id))
}

fn id_string(value: &Value) -> Option<String> {
    value
        .get("id")
        .and_then(|id| {
            id.as_str()
                .map(str::to_string)
                .or_else(|| id.as_i64().map(|number| number.to_string()))
        })
        .or_else(|| {
            value
                .get("uuid")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

fn number(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|field| {
        field
            .as_u64()
            .or_else(|| field.as_str().and_then(|text| text.parse::<u64>().ok()))
    })
}

fn boolean(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn artist_names(value: &Value) -> Option<String> {
    if let Some(names) = value.get("artists").and_then(Value::as_array) {
        let joined = names
            .iter()
            .filter_map(|artist| artist.get("name").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    value
        .get("artist")
        .and_then(|artist| artist.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn creator_name(value: &Value) -> Option<String> {
    named(value.get("creator")).or_else(|| {
        value
            .get("creators")
            .and_then(Value::as_array)
            .and_then(|creators| creators.iter().find_map(|creator| named(Some(creator))))
    })
}

fn named(value: Option<&Value>) -> Option<String> {
    value
        .and_then(|creator| creator.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn promoted_artist_name(value: &Value) -> Option<String> {
    value
        .get("promotedArtists")
        .and_then(Value::as_array)
        .and_then(|artists| artists.iter().find_map(|artist| named(Some(artist))))
}

pub(crate) fn playlist_owner(value: &Value) -> Option<String> {
    if let Some(name) = creator_name(value) {
        return Some(name);
    }
    match value
        .get("type")
        .and_then(Value::as_str)
        .map(|kind| kind.trim().to_ascii_uppercase())
        .as_deref()
    {
        Some("USER") | Some("PUBLIC") => None,
        Some("ARTIST") => promoted_artist_name(value),
        Some("EDITORIAL") => Some("TIDAL".to_string()),
        _ => None,
    }
}

fn parse_api_quality(tag: &str) -> Option<Quality> {
    match tag.trim().to_ascii_uppercase().as_str() {
        "HIRES_LOSSLESS" | "HIRES" | "MAX" => Some(Quality::HiResLossless),
        "MQA" => None,
        other => Quality::parse(other),
    }
}

pub fn catalog_quality_tier(quality: &Quality) -> Option<String> {
    match quality {
        Quality::Low | Quality::High => Some(quality_tiers::LOSSY),
        Quality::Lossless => Some(quality_tiers::LOSSLESS),
        Quality::HiResLossless => Some(quality_tiers::HI_RES),
        Quality::Unknown(_) => None,
    }
    .map(str::to_owned)
}

fn quality(value: &Value) -> Option<Quality> {
    if let Some(quality) = value
        .get("mediaMetadata")
        .and_then(|metadata| metadata.get("tags"))
        .and_then(Value::as_array)
        .and_then(|tags| {
            tags.iter()
                .filter_map(Value::as_str)
                .filter_map(parse_api_quality)
                .max()
        })
    {
        return Some(quality);
    }
    value
        .get("audioQuality")
        .and_then(Value::as_str)
        .and_then(parse_api_quality)
}

fn album_subtype(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "ALBUM" => Some("album".to_string()),
        "EP" => Some("ep".to_string()),
        "SINGLE" => Some("single".to_string()),
        "COMPILATION" => Some("compilation".to_string()),
        _ => None,
    }
}

fn playlist_subtype(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "EDITORIAL" => Some("editorial".to_string()),
        "USER" | "PUBLIC" => Some("user".to_string()),
        "ARTIST" => Some("artist".to_string()),
        _ => None,
    }
}

fn availability(value: &Value) -> Option<bool> {
    for key in ["streamReady", "allowStreaming"] {
        if boolean(value, key) == Some(false) {
            return Some(false);
        }
    }
    None
}

pub fn track_qualities(value: &Value) -> Vec<String> {
    let Some(max_quality) = quality(value) else {
        return Vec::new();
    };
    Quality::ALL
        .iter()
        .filter(|candidate| **candidate <= max_quality)
        .map(|candidate| candidate.as_str().to_string())
        .collect()
}

pub fn track_detail(value: &Value) -> Option<TrackDetail> {
    let id = value.get("id").and_then(Value::as_i64)?;
    let image_id = track_image_id(value);
    Some(TrackDetail {
        id,
        title: text(value, "title"),
        artist: artist_names(value),
        album: value.get("album").and_then(|album| text(album, "title")),
        artist_id: voice_artist_id(value),
        album_id: value.get("album").and_then(id_string),
        artists: track_artists(value),
        image_id,
        duration_ms: number(value, "duration").map(|seconds| seconds * 1000),
        images: image_template(ALBUM_IMAGE_SIZES),
        qualities: track_qualities(value),
    })
}

fn track_artists(value: &Value) -> Vec<TrackArtist> {
    let listed = value
        .get("artists")
        .and_then(Value::as_array)
        .map(|artists| artists.iter().filter_map(track_artist).collect::<Vec<_>>())
        .unwrap_or_default();
    if !listed.is_empty() {
        return listed;
    }
    value
        .get("artist")
        .and_then(track_artist)
        .into_iter()
        .collect()
}

fn track_artist(value: &Value) -> Option<TrackArtist> {
    Some(TrackArtist {
        id: id_string(value)?,
        name: text(value, "name")?,
    })
}

fn track_image_id(value: &Value) -> Option<String> {
    for field in ["image_id", "imageId", "cover"] {
        if let Some(id) = value.get(field).and_then(Value::as_str).and_then(image_id) {
            return Some(id);
        }
    }
    value
        .get("album")
        .and_then(|album| album.get("cover"))
        .and_then(Value::as_str)
        .and_then(image_id)
}

fn item_from_v1(kind: &str, value: &Value) -> Option<CatalogItem> {
    let id = id_string(value)?;
    match kind.to_ascii_uppercase().as_str() {
        "ALBUM" => {
            let mut item = CatalogItem::new(item_types::ALBUM, id, text(value, "title")?);
            item.subtitle = artist_names(value);
            item.image_id = field_image(value, &["cover"]);
            item.video_cover_id = video_cover_id(value);
            item.duration_ms = number(value, "duration").map(|seconds| seconds * 1000);
            item.explicit = boolean(value, "explicit");
            item.quality = quality(value);
            item.quality_tier = item.quality.as_ref().and_then(catalog_quality_tier);
            item.subtype = text(value, "type").and_then(|kind| album_subtype(&kind));
            item.release_date = text(value, "releaseDate");
            item.item_count = number(value, "numberOfTracks").map(|count| count as u32);
            item.artist_id = voice_artist_id(value);
            Some(item)
        }
        "ARTIST" => {
            let mut item = CatalogItem::new(item_types::ARTIST, id, text(value, "name")?);
            item.image_id = field_image(value, &["picture", "selectedAlbumCoverFallback"]);
            item.followers = number(value, "numberOfFollowers");
            item.description = text(value, "bio")
                .or_else(|| text(value, "biography"))
                .map(|body| clean_description(&body));
            Some(item)
        }
        "PLAYLIST" => {
            let mut item = CatalogItem::new(item_types::PLAYLIST, id, text(value, "title")?);
            item.subtitle = playlist_owner(value);
            item.image_id = field_image(value, &["squareImage", "imageId", "cover"]);
            item.duration_ms = number(value, "duration").map(|seconds| seconds * 1000);
            item.item_count = number(value, "numberOfTracks").map(|count| count as u32);
            item.subtype = text(value, "type").and_then(|kind| playlist_subtype(&kind));
            item.explicit = boolean(value, "explicit");
            Some(item)
        }
        "MIX" => {
            let mut item = CatalogItem::new(item_types::PLAYLIST, id, mix_title(value)?);
            item.subtitle = mix_subtitle(value);
            item.image_id = mix_image(value);
            item.subtype = Some("mix".to_string());
            Some(item)
        }
        "TRACK" => {
            let mut item = CatalogItem::new(item_types::TRACK, id, text(value, "title")?);
            item.subtitle = artist_names(value).or_else(|| {
                value
                    .get("artist")
                    .and_then(|artist| artist.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
            item.image_id = field_image(value, &["cover"]).or_else(|| {
                value
                    .get("album")
                    .and_then(|album| album.get("cover"))
                    .and_then(Value::as_str)
                    .and_then(image_id)
            });
            item.duration_ms = number(value, "duration").map(|seconds| seconds * 1000);
            item.explicit = boolean(value, "explicit");
            item.available = availability(value);
            item.quality = quality(value);
            item.quality_tier = item.quality.as_ref().and_then(catalog_quality_tier);
            item.track_number = number(value, "trackNumber").map(|number| number as u32);
            item.volume_number = number(value, "volumeNumber").map(|number| number as u32);
            item.artist_id = voice_artist_id(value);
            item.album_id = value.get("album").and_then(id_string);
            Some(item)
        }
        "VIDEO" => {
            let mut item = CatalogItem::new(item_types::VIDEO, id, text(value, "title")?);
            item.subtitle = artist_names(value);
            item.duration_ms = number(value, "duration").map(|seconds| seconds * 1000);
            item.explicit = boolean(value, "explicit");
            item.release_date = text(value, "releaseDate");
            item.artist_id = voice_artist_id(value);
            Some(item)
        }
        _ => None,
    }
}

fn voice_artist_id(value: &Value) -> Option<String> {
    value.get("artist").and_then(id_string).or_else(|| {
        value
            .get("artists")
            .and_then(|artists| artists.as_array())
            .and_then(|artists| artists.first())
            .and_then(id_string)
    })
}

fn mix_title(value: &Value) -> Option<String> {
    text(value, "title").or_else(|| {
        value
            .get("titleTextInfo")
            .and_then(|info| info.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

fn mix_subtitle(value: &Value) -> Option<String> {
    text(value, "subTitle").or_else(|| {
        value
            .get("subtitleTextInfo")
            .and_then(|info| info.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

const MIX_IMAGE_FIELDS: [&str; 4] = ["images", "detailImages", "mixImages", "detailMixImages"];
const MIX_IMAGE_SIZE_KEYS: [&str; 3] = ["MEDIUM", "SMALL", "LARGE"];

fn mix_image(value: &Value) -> Option<String> {
    mix_public_image(value)
        .or_else(|| field_image(value, &["squareImage", "imageId", "cover"]))
        .or_else(|| mix_signed_image(value))
        .or_else(|| mix_graphic_image(value))
}

fn mix_public_image(value: &Value) -> Option<String> {
    mix_image_urls(value)
        .into_iter()
        .find_map(|url| any_ratio_image_id(&url))
}

fn mix_graphic_image(value: &Value) -> Option<String> {
    value
        .get("graphic")
        .and_then(|graphic| graphic.get("images"))
        .and_then(Value::as_array)
        .and_then(|images| {
            images.iter().find_map(|image| {
                image
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !is_placeholder_image_id(id))
                    .and_then(image_id)
            })
        })
}

fn is_placeholder_image_id(id: &str) -> bool {
    id.trim()
        .split(['-', '/'])
        .next()
        .is_some_and(|head| head.eq_ignore_ascii_case("dummy"))
}

fn mix_signed_image(value: &Value) -> Option<String> {
    mix_image_urls(value)
        .into_iter()
        .find_map(|url| crate::image_ticket::ticket_for(&url))
}

fn mix_image_urls(value: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    for field in MIX_IMAGE_FIELDS {
        let Some(images) = value.get(field) else {
            continue;
        };
        for key in MIX_IMAGE_SIZE_KEYS {
            push_candidate_url(&mut urls, images.get(key));
        }
        if let Some(obj) = images.as_object() {
            for (_, item) in obj {
                push_candidate_url(&mut urls, Some(item));
            }
        }
        for image in images.as_array().into_iter().flatten() {
            push_candidate_url(&mut urls, Some(image));
        }
    }
    for field in ["squareImage", "cover", "image", "picture"] {
        if let Some(item) = value.get(field) {
            push_candidate_url(&mut urls, Some(item));
        }
    }
    for link in value
        .get("imageLinks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        push_candidate_url(&mut urls, Some(link));
    }
    for image in value
        .get("graphic")
        .and_then(|graphic| graphic.get("images"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        push_candidate_url(&mut urls, Some(image));
    }
    urls
}

fn push_candidate_url(urls: &mut Vec<String>, value: Option<&Value>) {
    let Some(val) = value else { return };
    if val.is_string() {
        push_url(urls, Some(val));
    } else if let Some(url) = val.get("url") {
        push_url(urls, Some(url));
    } else if let Some(href) = val.get("href") {
        push_url(urls, Some(href));
    }
}

fn push_url(urls: &mut Vec<String>, value: Option<&Value>) {
    if let Some(url) = value.and_then(Value::as_str) {
        urls.push(url.to_owned());
    }
}

fn is_mix_id(id: &str) -> bool {
    let value = id.trim();
    value.len() == 30 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn normalize_mix_page(
    id: &str,
    value: &Value,
    context: &PageContext,
) -> Option<(CatalogItem, Option<CatalogSection>)> {
    let mut header = None;
    let mut track_list = None;
    for row in value
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for module in row
            .get("modules")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match module.get("type").and_then(Value::as_str) {
                Some("MIX_HEADER") if header.is_none() => header = Some(module),
                Some("TRACK_LIST") if track_list.is_none() => track_list = Some(module),
                _ => {}
            }
        }
    }
    let header = header?;
    let mix = header.get("mix").unwrap_or(header);
    let title = mix_title(mix).or_else(|| text(value, "title"))?;
    let mut item = CatalogItem::new(item_types::PLAYLIST, id, title);
    item.subtitle = mix_subtitle(mix).or_else(|| text(mix, "shortSubtitle"));
    item.image_id = mix_image(mix);
    item.subtype = Some("mix".to_string());

    let mut total = None;
    let tracks = match track_list {
        Some(module) => {
            let list = module.get("pagedList").unwrap_or(&Value::Null);
            total = number(list, "totalNumberOfItems");
            map_items("TRACK", list, context.limit)
        }
        None => Vec::new(),
    };
    if item.image_id.is_none() {
        item.image_id = tracks.iter().find_map(|track| track.image_id.clone());
    }
    let delivered = (!tracks.is_empty()).then_some(tracks.len() as u32);
    let list_is_complete = tracks.len() < context.limit as usize;
    item.item_count = total
        .map(|count| count as u32)
        .or(delivered.filter(|_| list_is_complete))
        .or_else(|| number(mix, "numberOfTracks").map(|count| count as u32))
        .or(delivered);
    let duration = tracks
        .iter()
        .filter_map(|track| track.duration_ms)
        .fold(0u64, u64::saturating_add);
    if duration > 0 {
        item.duration_ms = Some(duration);
    }
    let section = if tracks.is_empty() {
        None
    } else {
        let mut section = CatalogSection::new("tracks", "tracks", "Faixas", tracks);
        section.layout = Some(section_layouts::LIST.to_string());
        section.total = total;
        Some(section)
    };
    Some((item, section))
}

fn map_items(source: &str, value: &Value, limit: u32) -> Vec<CatalogItem> {
    let mut items = Vec::new();
    for raw in value
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(limit as usize)
    {
        let mapped = if source.eq_ignore_ascii_case("MIXED") {
            let kind = raw.get("type").and_then(Value::as_str).unwrap_or(source);
            let entity = raw.get("item").unwrap_or(raw);
            item_from_v1(kind, entity)
        } else {
            let entity = raw.get("item").unwrap_or(raw);
            item_from_v1(source, entity)
        };
        if let Some(item) = mapped {
            items.push(item);
        }
    }
    dedupe_items(items)
}

fn dedupe_items(items: Vec<CatalogItem>) -> Vec<CatalogItem> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert((item.item_type.clone(), item.id.clone())))
        .collect()
}

fn dedupe_albums(items: Vec<CatalogItem>) -> Vec<CatalogItem> {
    fn key(item: &CatalogItem) -> (String, String) {
        let title = item
            .title
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        (title, item.subtype.clone().unwrap_or_default())
    }
    fn rank(item: &CatalogItem) -> (bool, u32, std::cmp::Reverse<u64>) {
        (
            item.explicit.unwrap_or(false),
            item.item_count.unwrap_or(0),
            std::cmp::Reverse(item.id.parse::<u64>().unwrap_or(u64::MAX)),
        )
    }
    let mut best: std::collections::HashMap<(String, String), usize> =
        std::collections::HashMap::new();
    for (index, item) in items.iter().enumerate() {
        best.entry(key(item))
            .and_modify(|current| {
                if rank(item) > rank(&items[*current]) {
                    *current = index;
                }
            })
            .or_insert(index);
    }
    let keep: std::collections::HashSet<usize> = best.into_values().collect();
    items
        .into_iter()
        .enumerate()
        .filter(|(index, _)| keep.contains(index))
        .map(|(_, item)| item)
        .collect()
}

fn sort_albums(mut items: Vec<CatalogItem>) -> Vec<CatalogItem> {
    items.sort_by(|left, right| right.release_date.cmp(&left.release_date));
    items
}

const ARTIST_DISCOGRAPHY_DETAIL: &str = "artist";
const ARTIST_DISCOGRAPHY_SECTIONS: [(&str, &str, &str); 3] = [
    ("albums", "ALBUMS", "Álbuns"),
    ("singles", "EPSANDSINGLES", "Singles e EPs"),
    ("compilations", "COMPILATIONS", "Coletâneas"),
];

fn artist_discography_request(id: &str, section: &str) -> Option<(String, Option<&'static str>)> {
    let id = id.trim();
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if section == "top_tracks" {
        return Some((format!("artists/{id}/toptracks"), None));
    }
    ARTIST_DISCOGRAPHY_SECTIONS
        .iter()
        .find(|(kind, _, _)| *kind == section)
        .map(|(_, filter, _)| (format!("artists/{id}/albums"), Some(*filter)))
}

fn next_page_cursor(value: &Value, base: Cursor) -> (Option<u64>, Option<String>) {
    let total = value.get("totalNumberOfItems").and_then(Value::as_u64);
    let consumed = value
        .get("items")
        .and_then(Value::as_array)
        .map_or(0, |items| items.len() as u64);
    let next = match total {
        Some(total) if consumed > 0 && total > base.offset + consumed => {
            let mut cursor = base;
            cursor.offset += consumed;
            encode_cursor(&cursor)
        }
        _ => None,
    };
    (total, next)
}

fn paged_section(
    items: Vec<CatalogItem>,
    kind: &str,
    layout: &str,
    value: &Value,
    base: Cursor,
) -> Option<CatalogSection> {
    if items.is_empty() {
        return None;
    }
    let id = base.section.clone().unwrap_or_else(|| kind.to_string());
    let title = base.title.clone().unwrap_or_default();
    let (total, next_cursor) = next_page_cursor(value, base);
    let mut section = CatalogSection::new(id, kind, title, items);
    section.layout = Some(layout.to_string());
    section.total = total;
    section.next_cursor = next_cursor;
    Some(section)
}

fn artist_discography_section(value: &Value, limit: u32, base: Cursor) -> Option<CatalogSection> {
    let items = sort_albums(dedupe_albums(map_items("ALBUM", value, limit)));
    let kind = base.section.clone().unwrap_or_else(|| "albums".to_string());
    paged_section(items, &kind, section_layouts::GRID, value, base)
}

fn artist_top_tracks_section(value: &Value, limit: u32, base: Cursor) -> Option<CatalogSection> {
    let items = map_items("TRACK", value, limit);
    paged_section(items, "top_tracks", section_layouts::LIST, value, base)
}

fn artist_cursor_base(id: i64, section: &str, title: &str, context: &PageContext) -> Cursor {
    Cursor {
        v: 1,
        path: None,
        detail: Some(ARTIST_DISCOGRAPHY_DETAIL.to_string()),
        id: Some(id.to_string()),
        section: Some(section.to_string()),
        kind: Some(section.to_string()),
        title: Some(title.to_string()),
        offset: 0,
        country: Some(context.country.clone()),
        locale: Some(context.locale.clone()),
    }
}

fn track_section(
    id: &str,
    title: &str,
    value: &Value,
    limit: u32,
    base_cursor: Cursor,
) -> Vec<CatalogSection> {
    let mut items = map_items("TRACK", value, limit);
    items.sort_by_key(|item| {
        (
            item.volume_number.unwrap_or(1),
            item.track_number.unwrap_or(0),
        )
    });
    let total = value.get("totalNumberOfItems").and_then(Value::as_u64);
    let next_cursor = match total {
        Some(total) if total > base_cursor.offset + items.len() as u64 => {
            let mut cursor = base_cursor;
            cursor.offset += items.len() as u64;
            encode_cursor(&cursor)
        }
        _ => None,
    };
    if items.is_empty() {
        return Vec::new();
    }
    let mut section = CatalogSection::new(id, "tracks", title, items);
    section.layout = Some(section_layouts::LIST.to_string());
    section.next_cursor = next_cursor;
    section.total = total;
    vec![section]
}

fn normalize_v1_page(value: &Value, context: &PageContext) -> Vec<CatalogSection> {
    normalize_v1_page_with_title(value, context, "Destaques")
}

fn normalize_v1_page_with_title(
    value: &Value,
    context: &PageContext,
    default_title: &str,
) -> Vec<CatalogSection> {
    let mut sections = Vec::new();
    let mut index = 0usize;
    for row in value
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for module in row
            .get("modules")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            index += 1;
            let module_type = module
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_uppercase();
            let (kind, item_source, layout) = match module_type.as_str() {
                "ALBUM_LIST" => ("album_list", "ALBUM", section_layouts::GRID),
                "ARTIST_LIST" => ("artist_list", "ARTIST", section_layouts::GRID),
                "PLAYLIST_LIST" => ("playlist_list", "PLAYLIST", section_layouts::GRID),
                "MIX_LIST" => ("mix_list", "MIX", section_layouts::GRID),
                "TRACK_LIST" => ("track_list", "TRACK", section_layouts::LIST),
                "VIDEO_LIST" => ("video_list", "VIDEO", section_layouts::GRID),
                "MIXED_TYPES_LIST" => ("unknown", "MIXED", section_layouts::GRID),
                _ => ("unknown", "UNKNOWN", section_layouts::GRID),
            };
            let list = module.get("pagedList");
            let offset = list.and_then(|list| number(list, "offset")).unwrap_or(0);
            let total = list.and_then(|list| number(list, "totalNumberOfItems"));
            let mut items = if item_source == "UNKNOWN" {
                Vec::new()
            } else {
                map_items(item_source, list.unwrap_or(&Value::Null), context.limit)
            };
            if item_source == "ALBUM" || kind == "album_list" {
                items = sort_albums(dedupe_albums(items));
            }
            if items.is_empty() {
                continue;
            }
            let title = text(module, "title").unwrap_or_else(|| default_title.to_string());
            let section_id = module
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{kind}-{index}"));
            let consumed = items.len() as u64;
            let next_cursor = match (total, list.and_then(|list| text(list, "dataApiPath"))) {
                (Some(total), Some(path))
                    if total > offset + consumed && path.starts_with("pages/data/") =>
                {
                    encode_cursor(&Cursor {
                        v: 1,
                        path: Some(path),
                        detail: None,
                        id: None,
                        section: Some(section_id.clone()),
                        kind: Some(kind.to_string()),
                        title: Some(title.clone()),
                        offset: offset + consumed,
                        country: Some(context.country.clone()),
                        locale: Some(context.locale.clone()),
                    })
                }
                _ => None,
            };
            let mut section = CatalogSection::new(section_id, kind, title, items);
            section.subtitle = text(module, "description");
            section.layout = Some(layout.to_string());
            section.next_cursor = next_cursor;
            section.total = total;
            sections.push(section);
        }
    }
    sections
}

fn activity_feed(value: &Value, limit: u32) -> CollectionFeedResult {
    let mut entries: Vec<CollectionFeedEntry> = value
        .get("activities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(activity_entry)
        .collect();
    let unseen_total = value
        .get("stats")
        .and_then(|stats| stats.get("totalNotSeenActivities"))
        .and_then(Value::as_u64)
        .map(|count| count.min(u64::from(u32::MAX)) as u32)
        .unwrap_or_else(|| entries.iter().filter(|entry| !entry.seen).count() as u32);
    entries.truncate(limit as usize);
    CollectionFeedResult {
        entries,
        unseen_total,
        images: image_template(FEED_IMAGE_SIZES),
    }
}

fn activity_entry(value: &Value) -> Option<CollectionFeedEntry> {
    let activity = value.get("followableActivity")?;
    let occurred_at = activity_date(activity.get("occurredAt")?.as_str()?)?;
    let item = match activity.get("activityType")?.as_str()? {
        ACTIVITY_NEW_ALBUM => item_from_v1("ALBUM", activity.get("album")?)?,
        ACTIVITY_NEW_MIX => item_from_v1("MIX", activity.get("historyMix")?)?,
        _ => return None,
    };
    let seen = value.get("seen").and_then(Value::as_bool).unwrap_or(true);
    Some(CollectionFeedEntry {
        occurred_at,
        seen,
        item,
    })
}

fn activity_date(raw: &str) -> Option<String> {
    let date = raw.get(..10)?;
    let bytes = date.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let month: u32 = date.get(5..7)?.parse().ok()?;
    let day: u32 = date.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(date.to_string())
}

fn mix_sections(value: &Value, context: &PageContext) -> Vec<CatalogSection> {
    normalize_v1_page_with_title(value, context, "Seus mixes")
        .into_iter()
        .filter(|section| section.kind == section_kinds::MIX_LIST)
        .collect()
}

fn personalized_from_pages(
    for_you: Option<&Value>,
    my_mixes: Option<&Value>,
    context: &PageContext,
) -> Vec<CatalogSection> {
    if let Some(value) = for_you {
        let sections = normalize_v1_page_with_title(value, context, "Para você");
        if !sections.is_empty() {
            return sections;
        }
    }
    my_mixes
        .map(|value| normalize_v1_page_with_title(value, context, "Seus mixes"))
        .unwrap_or_default()
}

async fn resolve_for_you_sections<Fp, Fg, FpFut, FgFut>(
    audience: &str,
    openapi: bool,
    fetch_personalized: Fp,
    fetch_generic: Fg,
) -> std::result::Result<SectionsAndFeeds, CatalogError>
where
    Fp: FnOnce() -> FpFut,
    FpFut: std::future::Future<Output = std::result::Result<SectionsAndFeeds, CatalogError>>,
    Fg: FnOnce() -> FgFut,
    FgFut: std::future::Future<Output = std::result::Result<SectionsAndFeeds, CatalogError>>,
{
    if audience == audiences::USER && !openapi {
        fetch_personalized().await
    } else {
        let (generic, feeds) = fetch_generic().await?;
        Ok((home_sections(audience, Vec::new(), generic), feeds))
    }
}

fn personal_sections_and_feeds(
    for_you: Option<&Value>,
    my_mixes: Option<&Value>,
    context: &PageContext,
) -> SectionsAndFeeds {
    let sections = personalized_from_pages(for_you, my_mixes, context);
    let feeds = for_you
        .map(|value| home_feeds(feeds_from(value)))
        .filter(|feeds| !feeds.is_empty())
        .or_else(|| my_mixes.map(|value| home_feeds(feeds_from(value))))
        .unwrap_or_default();
    (sections, feeds)
}

fn home_sections(
    audience: &str,
    personalized: Vec<CatalogSection>,
    generic: Vec<CatalogSection>,
) -> Vec<CatalogSection> {
    let personalized = if audience == audiences::USER {
        personalized
    } else {
        Vec::new()
    };
    merge_home_sections(personalized, generic)
}

fn editorial_page(
    value: std::result::Result<Value, CatalogError>,
    context: &PageContext,
) -> std::result::Result<Option<SectionsAndFeeds>, CatalogError> {
    match value {
        Ok(value) => {
            let sections = normalize_v1_page_with_title(&value, context, "Escolhas da equipe");
            Ok((!sections.is_empty()).then(|| (sections, home_feeds(feeds_from(&value)))))
        }
        Err(CatalogError::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

fn merge_home_sections(
    personalized: Vec<CatalogSection>,
    generic: Vec<CatalogSection>,
) -> Vec<CatalogSection> {
    let mut seen_sections = std::collections::HashSet::new();
    let mut sections = Vec::new();
    for mut section in personalized.into_iter().chain(generic) {
        if !seen_sections.insert((section.kind.clone(), section.id.clone())) {
            continue;
        }
        section.items = dedupe_items(section.items);
        if section.items.is_empty() {
            continue;
        }
        sections.push(section);
        if sections.len() >= MAX_HOME_SECTIONS {
            break;
        }
    }
    sections
}

fn kind_from_items(items: &[CatalogItem]) -> Option<&'static str> {
    let first = items.first()?;
    if items.iter().any(|item| item.item_type != first.item_type) {
        return None;
    }
    match first.item_type.as_str() {
        "album" => Some("album_list"),
        "artist" => Some("artist_list"),
        "playlist" => Some("playlist_list"),
        "track" => Some("track_list"),
        "video" => Some("video_list"),
        _ => None,
    }
}

fn normalize_v2_page(value: &Value, context: &PageContext) -> Vec<CatalogSection> {
    let included = value
        .get("included")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut modules = included
        .iter()
        .filter(|resource| {
            resource
                .get("type")
                .and_then(Value::as_str)
                .map(|kind| kind.to_ascii_lowercase().contains("module"))
                .unwrap_or(false)
        })
        .cloned()
        .collect::<Vec<_>>();
    if modules.is_empty() {
        modules = value
            .get("data")
            .and_then(|data| data.get("dynamicModules"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }

    let mut sections = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        let attributes = module.get("attributes").unwrap_or(module);
        let module_type = text(attributes, "moduleType")
            .or_else(|| text(attributes, "type"))
            .unwrap_or_default()
            .to_ascii_uppercase();
        let (base_kind, layout) = match module_type.as_str() {
            "COMPACT_GRID_CARD" => ("unknown", section_layouts::COMPACT),
            "COMPACT_HORIZONTAL_LIST"
            | "HORIZONTAL_LIST"
            | "HORIZONTAL_LIST_WITH_CONTEXT"
            | "GRID_CARD" => ("unknown", section_layouts::GRID),
            "TRACK_LIST" => ("track_list", section_layouts::LIST),
            "ARTIST_LIST" => ("artist_list", section_layouts::GRID),
            "PUBLIC_PLAYLIST_LIST" => ("playlist_list", section_layouts::GRID),
            "SHORTCUT_LIST" => ("unknown", section_layouts::SHORTCUT),
            _ => ("unknown", section_layouts::GRID),
        };
        let mut items = v2_module_items(module, attributes, &included, context.limit);
        let kind = if base_kind == "unknown" {
            kind_from_items(&items).unwrap_or(base_kind)
        } else {
            base_kind
        };
        if kind == "album_list" {
            items = sort_albums(dedupe_albums(items));
        }
        if items.is_empty() {
            continue;
        }
        let title = text(attributes, "title")
            .or_else(|| text(attributes, "name"))
            .unwrap_or_else(|| "Destaques".to_string());
        let section_id = text(module, "id")
            .or_else(|| text(attributes, "moduleId"))
            .unwrap_or_else(|| format!("{kind}-{}", index + 1));
        let mut section = CatalogSection::new(section_id, kind, title, items);
        section.layout = Some(layout.to_string());
        sections.push(section);
    }
    sections
}

fn v2_kind(raw: &str) -> &str {
    match raw.to_ascii_uppercase().as_str() {
        "ARTIST" | "ARTISTS" => "ARTIST",
        "ALBUM" | "ALBUMS" => "ALBUM",
        "PLAYLIST" | "PLAYLISTS" | "PUBLICPLAYLIST" | "PUBLIC_PLAYLISTS" => "PLAYLIST",
        "TRACK" | "TRACKS" => "TRACK",
        "VIDEO" | "VIDEOS" => "VIDEO",
        "MIX" | "MIXES" => "MIX",
        _ => raw,
    }
}

fn clean_description(raw: &str) -> String {
    const LIMIT: usize = 2000;
    let mut out = String::with_capacity(raw.len().min(LIMIT));
    let mut pending_space = false;
    let mut chars = raw.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        if character == '<' {
            for (_, next) in chars.by_ref() {
                if next == '>' {
                    break;
                }
            }
            pending_space = true;
            continue;
        }
        if character == '[' {
            let rest = &raw[index + 1..];
            if let Some(end) = rest.find(']') {
                let tag = &rest[..end];
                if is_bracket_tag(tag) {
                    for _ in 0..tag.chars().count() + 1 {
                        chars.next();
                    }
                    continue;
                }
            }
        }
        if character.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(character);
        if out.len() >= LIMIT {
            break;
        }
    }
    while out.len() > LIMIT {
        out.pop();
    }
    out
}

fn is_bracket_tag(tag: &str) -> bool {
    let tag = tag.trim_start();
    tag.eq_ignore_ascii_case("wimplink")
        || tag.eq_ignore_ascii_case("/wimplink")
        || tag.to_ascii_lowercase().starts_with("wimplink ")
}

fn feeds_from(value: &Value) -> Vec<String> {
    let mut feeds = Vec::new();
    for vibe in value
        .pointer("/header/vibes/items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let feed = match vibe.get("type").and_then(Value::as_str) {
            Some("STATIC") => catalog_feeds::FOR_YOU,
            Some("EDITORIAL") => catalog_feeds::EDITORIAL,
            Some("UPLOADS") => catalog_feeds::UPLOADS,
            _ => continue,
        };
        if !feeds.iter().any(|known| known == feed) {
            feeds.push(feed.to_string());
        }
    }
    feeds
}

fn home_feeds(feeds: Vec<String>) -> Vec<String> {
    if feeds.is_empty() {
        vec![
            catalog_feeds::FOR_YOU.to_string(),
            catalog_feeds::EDITORIAL.to_string(),
        ]
    } else {
        feeds
    }
}

fn explore_links(value: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    for module in value
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|row| {
            row.get("modules")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
    {
        if module.get("type").and_then(Value::as_str) != Some("PAGE_LINKS") {
            continue;
        }
        for item in module
            .get("pagedList")
            .and_then(|list| list.get("items"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(path) = item
                .get("apiPath")
                .and_then(Value::as_str)
                .and_then(api_path)
            else {
                continue;
            };
            if path.starts_with("pages/explore_") && !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

fn api_path(raw: &str) -> Option<String> {
    let path = raw.trim();
    let path = path
        .strip_prefix("https://api.tidal.com/v1/")
        .or_else(|| path.strip_prefix("/v1/"))
        .or_else(|| path.strip_prefix('/'))
        .unwrap_or(path);
    (path.starts_with("pages/") && !path.starts_with("pages/data/")).then(|| path.to_string())
}

fn review_from(value: &Value) -> Option<AlbumReview> {
    let body = clean_description(value.get("text").and_then(Value::as_str)?);
    if body.is_empty() {
        return None;
    }
    Some(AlbumReview {
        source: text(value, "source").unwrap_or_else(|| "TIDAL".to_string()),
        text: body,
    })
}

fn credit_roles(value: &Value) -> Vec<CreditRole> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(credit_role)
        .collect()
}

fn credit_role(entry: &Value) -> Option<CreditRole> {
    let role = text(entry, "type")?;
    let contributors = entry
        .get("contributors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(credit_contributor)
        .collect::<Vec<_>>();
    if contributors.is_empty() {
        return None;
    }
    Some(CreditRole { role, contributors })
}

fn credit_contributor(value: &Value) -> Option<CreditContributor> {
    let name = text(value, "name")?;
    let artist_id = value.get("id").and_then(|id| {
        id.as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .or_else(|| id.as_i64().map(|number| number.to_string()))
    });
    Some(CreditContributor { name, artist_id })
}

fn track_credits(value: &Value) -> Vec<TrackCredits> {
    value
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry
                .get("type")
                .and_then(Value::as_str)
                .is_none_or(|kind| kind.eq_ignore_ascii_case("track"))
        })
        .filter_map(|entry| {
            let item = entry.get("item")?;
            let track_id = item.get("id").and_then(|id| {
                id.as_i64()
                    .or_else(|| id.as_str().and_then(|id| id.parse::<i64>().ok()))
            })?;
            let roles = credit_roles(entry.get("credits")?);
            if roles.is_empty() {
                return None;
            }
            Some(TrackCredits { track_id, roles })
        })
        .collect()
}

fn artist_videos_section(value: &Value, limit: u32) -> Option<CatalogSection> {
    let items = map_items("VIDEO", value, limit);
    if items.is_empty() {
        return None;
    }
    let mut section = CatalogSection::new(
        section_kinds::VIDEOS,
        section_kinds::VIDEOS,
        "Vídeos",
        items,
    );
    section.layout = Some(section_layouts::GRID.to_string());
    section.total = value.get("totalNumberOfItems").and_then(Value::as_u64);
    Some(section)
}

fn latest_release_section(
    items: Vec<CatalogItem>,
    today: (i64, u32, u32),
) -> Option<CatalogSection> {
    let cutoff = format!(
        "{:04}-{:02}-{:02}",
        today.0 - LATEST_RELEASE_YEARS,
        today.1,
        previous_year_day(today.0, today.1, today.2)
    );
    let now = format!("{:04}-{:02}-{:02}", today.0, today.1, today.2);
    let item = items.into_iter().find(|item| {
        item.release_date
            .as_deref()
            .and_then(release_day)
            .is_some_and(|day| day >= cutoff && day <= now)
    })?;
    let mut section = CatalogSection::new(
        section_kinds::LATEST_RELEASE,
        section_kinds::LATEST_RELEASE,
        "Lançamento recente",
        vec![item],
    );
    section.layout = Some(section_layouts::GRID.to_string());
    Some(section)
}

fn release_day(raw: &str) -> Option<String> {
    let day = raw.trim().get(..10)?;
    let mut parts = day.split('-');
    let year = parts.next()?;
    let month = parts.next()?;
    let date = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if year.len() != 4
        || month.len() != 2
        || date.len() != 2
        || !day
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'-')
    {
        return None;
    }
    let month: u32 = month.parse().ok()?;
    let date: u32 = date.parse().ok()?;
    if !(1..=12).contains(&month) || date == 0 || date > days_in_month(year.parse().ok()?, month) {
        return None;
    }
    Some(day.to_string())
}

fn previous_year_day(year: i64, month: u32, day: u32) -> u32 {
    day.min(days_in_month(year - 1, month))
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        _ => 28,
    }
}

fn utc_today() -> (i64, u32, u32) {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| (elapsed.as_secs() / 86_400) as i64)
        .unwrap_or(0);
    civil_from_days(days)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = (if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn jsonapi_id(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_string)
        .or_else(|| value.as_i64().map(|number| number.to_string()))
}

fn jsonapi_resources(value: &Value) -> Vec<&Value> {
    value
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|reference| jsonapi_resource(value, reference))
        .collect()
}

fn jsonapi_resource<'a>(value: &'a Value, reference: &Value) -> Option<&'a Value> {
    let kind = reference.get("type").and_then(Value::as_str)?;
    let id = reference.get("id").and_then(jsonapi_id)?;
    value
        .get("included")
        .and_then(Value::as_array)?
        .iter()
        .find(|resource| {
            resource.get("type").and_then(Value::as_str) == Some(kind)
                && resource
                    .get("id")
                    .and_then(jsonapi_id)
                    .as_deref()
                    .is_some_and(|found| found == id)
        })
}

fn jsonapi_related<'a>(value: &'a Value, resource: &Value, name: &str) -> Vec<&'a Value> {
    let data = resource
        .get("relationships")
        .and_then(|relationships| relationships.get(name))
        .and_then(|relationship| relationship.get("data"));
    match data {
        Some(Value::Array(references)) => references
            .iter()
            .filter_map(|reference| jsonapi_resource(value, reference))
            .collect(),
        Some(reference @ Value::Object(_)) => {
            jsonapi_resource(value, reference).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

fn jsonapi_next_cursor(value: &Value) -> Option<String> {
    if let Some(cursor) = value
        .pointer("/links/meta/nextCursor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cursor| !cursor.is_empty())
    {
        return Some(cursor.to_string());
    }
    let next = value.pointer("/links/next").and_then(Value::as_str)?;
    let query = next.split_once('?')?.1;
    url::form_urlencoded::parse(query.as_bytes()).find_map(|(key, cursor)| {
        (key == "page[cursor]" && !cursor.is_empty()).then(|| cursor.into_owned())
    })
}

fn openapi_artist_items(value: &Value) -> Vec<CatalogItem> {
    jsonapi_resources(value)
        .into_iter()
        .filter_map(|resource| openapi_artist_item(value, resource))
        .collect()
}

fn openapi_artist_item(value: &Value, resource: &Value) -> Option<CatalogItem> {
    let id = resource.get("id").and_then(jsonapi_id)?;
    let attributes = resource.get("attributes").unwrap_or(&Value::Null);
    let name = text(attributes, "name")?;
    let mut item = CatalogItem::new(item_types::ARTIST, id, name);
    item.image_id = jsonapi_related(value, resource, "profileArt")
        .into_iter()
        .find_map(artwork_image_id);
    Some(item)
}

fn openapi_video_items(value: &Value) -> Vec<CatalogItem> {
    jsonapi_resources(value)
        .into_iter()
        .filter_map(|resource| openapi_video_item(value, resource))
        .collect()
}

fn openapi_video_item(value: &Value, resource: &Value) -> Option<CatalogItem> {
    let id = resource.get("id").and_then(jsonapi_id)?;
    let attributes = resource.get("attributes").unwrap_or(&Value::Null);
    let title = text(attributes, "title")?;
    let mut item = CatalogItem::new(item_types::VIDEO, id, title);
    item.subtitle = openapi_artist_names(value, resource);
    item.duration_ms = text(attributes, "duration").and_then(|duration| iso_duration_ms(&duration));
    item.explicit = attributes.get("explicit").and_then(Value::as_bool);
    item.release_date = text(attributes, "releaseDate");
    Some(item)
}

fn openapi_artist_names(value: &Value, resource: &Value) -> Option<String> {
    let names = jsonapi_related(value, resource, "artists")
        .into_iter()
        .filter_map(|artist| text(artist.get("attributes").unwrap_or(&Value::Null), "name"))
        .collect::<Vec<_>>();
    (!names.is_empty()).then(|| names.join(", "))
}

fn artwork_image_id(artwork: &Value) -> Option<String> {
    artwork
        .get("attributes")
        .and_then(|attributes| attributes.get("files"))
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|file| file.get("href").and_then(Value::as_str))
        .find_map(any_ratio_image_id)
}

fn iso_duration_ms(raw: &str) -> Option<u64> {
    let rest = raw.trim().strip_prefix("PT")?;
    let mut total = 0.0f64;
    let mut number = String::new();
    let mut unit = false;
    for character in rest.chars() {
        match character {
            '0'..='9' | '.' => number.push(character),
            'H' | 'M' | 'S' => {
                let value: f64 = number.parse().ok()?;
                number.clear();
                total += match character {
                    'H' => value * 3600.0,
                    'M' => value * 60.0,
                    _ => value,
                };
                unit = true;
            }
            _ => return None,
        }
    }
    if !number.is_empty() || !unit || !total.is_finite() || total < 0.0 {
        return None;
    }
    Some((total * 1000.0).round() as u64)
}

fn v2_module_items(
    module: &Value,
    attributes: &Value,
    included: &[Value],
    limit: u32,
) -> Vec<CatalogItem> {
    let mut references: Vec<(String, String)> = Vec::new();
    if let Some(data) = module
        .get("relationships")
        .and_then(|relationships| relationships.get("items"))
        .and_then(|items| items.get("data"))
        .and_then(Value::as_array)
    {
        for reference in data {
            if let (Some(kind), Some(id)) = (
                reference.get("type").and_then(Value::as_str),
                reference.get("id").and_then(|id| {
                    id.as_str()
                        .map(str::to_string)
                        .or_else(|| id.as_i64().map(|number| number.to_string()))
                }),
            ) {
                references.push((kind.to_string(), id));
            }
        }
    }
    if let Some(data) = attributes.get("items").and_then(Value::as_array) {
        for entry in data {
            if let (Some(kind), Some(id)) = (
                entry.get("type").and_then(Value::as_str),
                entry.get("id").and_then(Value::as_str),
            ) {
                references.push((kind.to_string(), id.to_string()));
            }
        }
    }
    let mut items = Vec::new();
    for (kind, id) in references.into_iter().take(limit as usize) {
        let resource = included.iter().find(|resource| {
            resource.get("type").and_then(Value::as_str) == Some(kind.as_str())
                && resource
                    .get("id")
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::to_string)
                            .or_else(|| value.as_i64().map(|number| number.to_string()))
                            .as_deref()
                            == Some(id.as_str())
                    })
                    .unwrap_or(false)
        });
        let Some(resource) = resource else {
            continue;
        };
        let entity = resource.get("attributes").unwrap_or(&Value::Null);
        let mut entity = entity.clone();
        if let Value::Object(map) = &mut entity {
            if !map.contains_key("id") {
                if let Some(resource_id) = resource.get("id").cloned() {
                    map.insert("id".to_string(), resource_id);
                }
            }
        }
        if let Some(item) = item_from_v1(v2_kind(&kind), &entity) {
            items.push(item);
        }
    }
    dedupe_items(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(limit: u32) -> PageContext {
        PageContext {
            country: "BR".to_string(),
            locale: "pt-BR".to_string(),
            limit,
        }
    }

    fn for_you_value() -> Value {
        serde_json::from_str(
            r#"{
              "rows": [
                {"modules": [
                  {
                    "id": "mod-mixes",
                    "type": "MIX_LIST",
                    "title": "Custom mixes",
                    "pagedList": {
                      "dataApiPath": "pages/data/mixes",
                      "offset": 0,
                      "totalNumberOfItems": 3,
                      "items": [
                        {"id": "mix-1", "title": "My Mix 1", "subTitle": "A, B", "mixType": "DAILY_MIX", "images": {"MEDIUM": {"url": "https://resources.tidal.com/images/aa/bb/640x640.jpg"}}},
                        {"id": "mix-1", "title": "My Mix 1", "subTitle": "A, B"},
                        {"id": "mix-2", "title": "My Mix 2", "subTitle": "C"}
                      ]
                    }
                  },
                  {
                    "id": "mod-playlists",
                    "type": "PLAYLIST_LIST",
                    "title": "Playlists",
                    "pagedList": {
                      "items": [
                        {"id": "pl-1", "title": "Lista", "type": "EDITORIAL", "squareImage": "cc-dd"}
                      ]
                    }
                  },
                  {
                    "id": "mod-empty",
                    "type": "ALBUM_LIST",
                    "title": "Vazio",
                    "pagedList": {"items": []}
                  }
                ]}
              ]
            }"#,
        )
        .expect("json")
    }

    fn my_mixes_value() -> Value {
        serde_json::from_str(
            r#"{
              "rows": [
                {"modules": [
                  {
                    "id": "mod-my-mixes",
                    "type": "MIX_LIST",
                    "title": "",
                    "pagedList": {
                      "items": [
                        {"id": "mix-9", "title": "My Mix 9", "subTitle": "D"}
                      ]
                    }
                  }
                ]}
              ]
            }"#,
        )
        .expect("json")
    }

    fn test_item(kind: &str, id: &str, title: &str) -> CatalogItem {
        CatalogItem::new(kind, id, title)
    }

    fn test_section(kind: &str, id: &str, items: Vec<CatalogItem>) -> CatalogSection {
        CatalogSection::new(id, kind, format!("{kind} {id}"), items)
    }

    fn page_value() -> Value {
        serde_json::from_str(
            r#"{
              "rows": [
                {"modules": [
                  {
                    "id": "mod-albums",
                    "type": "ALBUM_LIST",
                    "title": "Novidades",
                    "description": "Recém-chegados",
                    "pagedList": {
                      "dataApiPath": "pages/data/albums",
                      "offset": 0,
                      "totalNumberOfItems": 5,
                      "items": [
                        {"id": 1, "title": "Velho", "releaseDate": "2019-01-01", "type": "ALBUM", "numberOfTracks": 10, "cover": "aa-bb-cc", "artist": {"id": 9, "name": "Artista"}},
                        {"id": 2, "title": "Novo", "releaseDate": "2026-05-01", "type": "ALBUM", "explicit": true, "numberOfTracks": 12, "cover": "dd-ee-ff", "artists": [{"id": 9, "name": "Artista"}]},
                        {"id": 1, "title": "Velho", "releaseDate": "2019-01-01", "type": "ALBUM", "numberOfTracks": 10, "cover": "aa-bb-cc"}
                      ]
                    }
                  },
                  {
                    "id": "mod-artists",
                    "type": "ARTIST_LIST",
                    "title": "Artistas",
                    "pagedList": {"offset": 0, "totalNumberOfItems": 1, "items": [{"id": 7, "name": "Artista", "picture": "11-22-33", "numberOfFollowers": 42}]}
                  },
                  {
                    "id": "mod-links",
                    "type": "PAGE_LINKS",
                    "title": "Links",
                    "pagedList": {"items": [{"title": "Gênero", "apiPath": "pages/genre_pop"}]}
                  }
                ]}
              ]
            }"#,
        )
        .expect("json")
    }

    #[test]
    fn for_you_maps_mixes_and_playlists() {
        let sections = personalized_from_pages(Some(&for_you_value()), None, &context(20));
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].id, "mod-mixes");
        assert_eq!(sections[0].kind, "mix_list");
        assert_eq!(sections[0].items.len(), 2);
        assert_eq!(sections[0].items[0].item_type, item_types::PLAYLIST);
        assert_eq!(sections[0].items[0].subtype.as_deref(), Some("mix"));
        assert_eq!(sections[0].items[0].image_id.as_deref(), Some("aa/bb"));
        assert!(sections[0].next_cursor.is_some());
        assert_eq!(sections[1].kind, "playlist_list");
        assert_eq!(sections[1].items[0].subtype.as_deref(), Some("editorial"));
    }

    #[test]
    fn for_you_falls_back_to_my_mixes_when_empty() {
        let empty: Value = serde_json::from_str(r#"{"rows":[]}"#).expect("json");
        let fallback = personalized_from_pages(Some(&empty), Some(&my_mixes_value()), &context(20));
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].title, "Seus mixes");
        assert_eq!(fallback[0].kind, "mix_list");
        let missing = personalized_from_pages(None, Some(&my_mixes_value()), &context(20));
        assert_eq!(missing.len(), 1);
        let preferred = personalized_from_pages(
            Some(&for_you_value()),
            Some(&my_mixes_value()),
            &context(20),
        );
        assert_eq!(preferred.len(), 2);
        assert_eq!(preferred[0].id, "mod-mixes");
    }

    #[test]
    fn empty_personalized_section_is_omitted() {
        let value: Value = serde_json::from_str(
            r#"{"rows":[{"modules":[{"id":"empty","type":"PLAYLIST_LIST","title":"Vazio","pagedList":{"items":[]}}]}]}"#,
        )
        .expect("json");
        assert!(personalized_from_pages(Some(&value), None, &context(20)).is_empty());
    }

    #[test]
    fn home_merge_keeps_personalized_first_and_dedupes_per_section() {
        let personalized = vec![
            test_section(
                "mix_list",
                "mod-mixes",
                vec![
                    test_item(item_types::PLAYLIST, "mix-1", "My Mix 1"),
                    test_item(item_types::PLAYLIST, "mix-2", "My Mix 2"),
                ],
            ),
            test_section(
                "playlist_list",
                "mod-playlists",
                vec![test_item(item_types::PLAYLIST, "pl-1", "Lista")],
            ),
        ];
        let generic = vec![
            test_section(
                "mix_list",
                "mod-mixes",
                vec![test_item(item_types::PLAYLIST, "mix-3", "Duplicada")],
            ),
            test_section(
                "track_list",
                "home-tracks",
                vec![
                    test_item(item_types::TRACK, "1", "Faixa"),
                    test_item(item_types::PLAYLIST, "pl-1", "Lista"),
                    test_item(item_types::PLAYLIST, "mix-1", "My Mix 1"),
                ],
            ),
        ];
        let sections = home_sections(audiences::USER, personalized, generic);
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].id, "mod-mixes");
        assert_eq!(sections[1].id, "mod-playlists");
        assert_eq!(sections[2].id, "home-tracks");
        assert_eq!(sections[2].items.len(), 3);
        assert_eq!(sections[2].items[0].id, "1");
    }

    #[test]
    fn home_merge_dedupes_repeated_items_inside_one_section() {
        let generic = vec![test_section(
            "track_list",
            "home-tracks",
            vec![
                test_item(item_types::TRACK, "1", "Faixa"),
                test_item(item_types::TRACK, "1", "Faixa"),
                test_item(item_types::TRACK, "2", "Outra"),
            ],
        )];
        let sections = home_sections(audiences::USER, Vec::new(), generic);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].items.len(), 2);
    }

    #[test]
    fn guest_keeps_only_generic_sections() {
        let personalized = vec![test_section(
            "mix_list",
            "mod-mixes",
            vec![test_item(item_types::PLAYLIST, "mix-1", "My Mix 1")],
        )];
        let generic = vec![test_section(
            "track_list",
            "home-tracks",
            vec![test_item(item_types::TRACK, "1", "Faixa")],
        )];
        let sections = home_sections(audiences::GUEST, personalized, generic);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].id, "home-tracks");
    }

    #[tokio::test]
    async fn for_you_logada_usa_so_a_fonte_pessoal() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let consultou_generica = Arc::new(AtomicBool::new(false));
        let marca = consultou_generica.clone();
        let (secoes, _) = resolve_for_you_sections(
            audiences::USER,
            false,
            || async {
                Ok((
                    vec![test_section(
                        "mix_list",
                        "mod-mixes",
                        vec![test_item(item_types::PLAYLIST, "mix-1", "Meu Mix 1")],
                    )],
                    vec![catalog_feeds::FOR_YOU.to_string()],
                ))
            },
            || async {
                marca.store(true, Ordering::SeqCst);
                Ok((Vec::new(), Vec::new()))
            },
        )
        .await
        .expect("pessoal");
        assert_eq!(secoes.len(), 1);
        assert_eq!(secoes[0].id, "mod-mixes");
        assert!(!consultou_generica.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn for_you_visitante_usa_a_base_generica() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let consultou_pessoal = Arc::new(AtomicBool::new(false));
        let marca = consultou_pessoal.clone();
        let (secoes, _) = resolve_for_you_sections(
            audiences::GUEST,
            false,
            || async {
                marca.store(true, Ordering::SeqCst);
                Ok((Vec::new(), Vec::new()))
            },
            || async {
                Ok((
                    vec![test_section(
                        "track_list",
                        "home-tracks",
                        vec![test_item(item_types::TRACK, "1", "Faixa")],
                    )],
                    vec![catalog_feeds::FOR_YOU.to_string()],
                ))
            },
        )
        .await
        .expect("generica");
        assert_eq!(secoes.len(), 1);
        assert_eq!(secoes[0].id, "home-tracks");
        assert!(!consultou_pessoal.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn for_you_logada_com_fonte_aberta_usa_a_base_generica() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let consultou_pessoal = Arc::new(AtomicBool::new(false));
        let marca = consultou_pessoal.clone();
        let (secoes, _) = resolve_for_you_sections(
            audiences::USER,
            true,
            || async {
                marca.store(true, Ordering::SeqCst);
                Ok((Vec::new(), Vec::new()))
            },
            || async {
                Ok((
                    vec![test_section(
                        "track_list",
                        "home-tracks",
                        vec![test_item(item_types::TRACK, "1", "Faixa")],
                    )],
                    vec![catalog_feeds::FOR_YOU.to_string()],
                ))
            },
        )
        .await
        .expect("generica");
        assert_eq!(secoes.len(), 1);
        assert_eq!(secoes[0].id, "home-tracks");
        assert!(!consultou_pessoal.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn for_you_logada_propaga_falha_da_fonte_pessoal() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let consultou_generica = Arc::new(AtomicBool::new(false));
        let marca = consultou_generica.clone();
        let erro = resolve_for_you_sections(
            audiences::USER,
            false,
            || async { Err(CatalogError::Unauthorized) },
            || async {
                marca.store(true, Ordering::SeqCst);
                Ok((Vec::new(), Vec::new()))
            },
        )
        .await
        .expect_err("sessao");
        assert!(matches!(erro, CatalogError::Unauthorized));
        assert!(!consultou_generica.load(Ordering::SeqCst));
    }

    #[test]
    fn paginas_pessoais_sem_conteudo_devolvem_vazio_honesto() {
        let vazia: Value = serde_json::from_str(r#"{"rows": []}"#).expect("json");
        let (secoes, _) = personal_sections_and_feeds(None, None, &context(20));
        assert!(secoes.is_empty());
        let (secoes, _) = personal_sections_and_feeds(Some(&vazia), None, &context(20));
        assert!(secoes.is_empty());
    }

    #[test]
    fn paginas_pessoais_priorizam_o_for_you_antes_dos_mixes() {
        let (secoes, _) = personal_sections_and_feeds(
            Some(&for_you_value()),
            Some(&my_mixes_value()),
            &context(20),
        );
        assert!(secoes.iter().any(|secao| secao.id == "mod-mixes"));
        assert!(secoes.iter().all(|secao| secao.id != "mod-my-mixes"));
        let vazia: Value = serde_json::from_str(r#"{"rows": []}"#).expect("json");
        let (secoes, _) =
            personal_sections_and_feeds(Some(&vazia), Some(&my_mixes_value()), &context(20));
        assert_eq!(secoes.len(), 1);
        assert_eq!(secoes[0].id, "mod-my-mixes");
    }

    #[test]
    fn home_caps_section_count() {
        assert_eq!(MAX_HOME_SECTIONS, 24);
        let generic = (0..MAX_HOME_SECTIONS + 2)
            .map(|index| {
                test_section(
                    "track_list",
                    &format!("s{index}"),
                    vec![test_item(item_types::TRACK, &index.to_string(), "Faixa")],
                )
            })
            .collect();
        let sections = home_sections(audiences::USER, Vec::new(), generic);
        assert_eq!(sections.len(), MAX_HOME_SECTIONS);
    }

    #[test]
    fn maps_home_modules_to_sections() {
        let sections = normalize_v1_page(&page_value(), &context(20));
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].id, "mod-albums");
        assert_eq!(sections[0].kind, "album_list");
        assert_eq!(sections[0].layout.as_deref(), Some("grid"));
        assert_eq!(sections[0].subtitle.as_deref(), Some("Recém-chegados"));
        assert_eq!(sections[0].items.len(), 2);
        assert_eq!(sections[0].items[0].title, "Novo");
        assert_eq!(sections[0].items[1].title, "Velho");
        assert_eq!(sections[0].total, Some(5));
        assert!(sections[0].next_cursor.is_some());
        assert_eq!(sections[1].kind, "artist_list");
        assert_eq!(sections[1].items[0].followers, Some(42));
    }

    #[test]
    fn unknown_module_has_unknown_kind_and_no_items() {
        let value: Value = serde_json::from_str(
            r#"{"rows":[{"modules":[{"id":"x","type":"ARTICLE_LIST","title":"Artigos","pagedList":{"items":[{"id":1,"title":"A"}]}}]}]}"#,
        )
        .expect("json");
        assert!(normalize_v1_page(&value, &context(20)).is_empty());
    }

    #[test]
    fn mixed_list_keeps_known_items_as_unknown_kind() {
        let value: Value = serde_json::from_str(
            r#"{"rows":[{"modules":[{"id":"x","type":"MIXED_TYPES_LIST","title":"Tudo","pagedList":{"items":[{"type":"TRACK","item":{"id":5,"title":"Faixa","duration":200}},{"type":"NOPE","item":{"id":6,"title":"Nada"}}]}}]}]}"#,
        )
        .expect("json");
        let sections = normalize_v1_page(&value, &context(20));
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].kind, "unknown");
        assert_eq!(sections[0].items.len(), 1);
        assert_eq!(sections[0].items[0].id, "5");
    }

    #[test]
    fn slices_sections_and_keeps_a_cursor() {
        let value: Value = serde_json::from_str(
            r#"{"rows":[{"modules":[{"id":"x","type":"TRACK_LIST","title":"Faixas","pagedList":{"dataApiPath":"pages/data/t","offset":0,"totalNumberOfItems":30,"items":[
                {"id":1,"title":"A"},{"id":2,"title":"B"},{"id":3,"title":"C"}
            ]}}]}]}"#,
        )
        .expect("json");
        let sections = normalize_v1_page(&value, &context(2));
        assert_eq!(sections[0].items.len(), 2);
        let cursor = sections[0].next_cursor.as_deref().expect("cursor");
        let decoded = decode_cursor(cursor).expect("decode");
        assert_eq!(decoded.offset, 2);
        assert_eq!(decoded.path.as_deref(), Some("pages/data/t"));
        assert_eq!(decoded.kind.as_deref(), Some("track_list"));
    }

    #[test]
    fn track_items_carry_playback_metadata() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"id":42,"title":"Faixa","duration":215,"explicit":true,"streamReady":false,"audioQuality":"LOSSLESS","trackNumber":3,"volumeNumber":2,"album":{"id":8,"cover":"aa-bb"},"artist":{"id":9,"name":"A"}}]}"#,
        )
        .expect("json");
        let items = map_items("TRACK", &value, 20);
        let item = &items[0];
        assert_eq!(item.id, "42");
        assert_eq!(item.duration_ms, Some(215_000));
        assert_eq!(item.available, Some(false));
        assert_eq!(item.quality, Some(Quality::Lossless));
        assert_eq!(item.track_number, Some(3));
        assert_eq!(item.volume_number, Some(2));
        assert_eq!(item.album_id.as_deref(), Some("8"));
        assert_eq!(item.artist_id.as_deref(), Some("9"));
        assert_eq!(item.image_id.as_deref(), Some("aa/bb"));
    }

    #[test]
    fn prefers_hires_lossless_tag_over_audio_quality_field() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"id":42,"title":"Get Lucky","duration":369,"audioQuality":"LOSSLESS","mediaMetadata":{"tags":["LOSSLESS","HIRES_LOSSLESS"]}}]}"#,
        )
        .expect("json");
        let items = map_items("TRACK", &value, 1);
        assert_eq!(items[0].quality, Some(Quality::HiResLossless));
    }

    #[test]
    fn rejects_mqa_tag_and_maps_hires_aliases() {
        assert_eq!(
            parse_api_quality("HIRES_LOSSLESS"),
            Some(Quality::HiResLossless)
        );
        assert_eq!(parse_api_quality("HIRES"), Some(Quality::HiResLossless));
        assert_eq!(parse_api_quality("MAX"), Some(Quality::HiResLossless));
        assert_eq!(parse_api_quality("MQA"), None);
        assert_eq!(Quality::parse("MQA"), None);
    }

    #[test]
    fn user_playlist_without_creator_name_has_no_owner() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"uuid":"00000000-0000-4000-8000-000000000002","title":"Minha","type":"USER","numberOfTracks":175,"creator":{"id":12345},"squareImage":"aa-bb-cc"}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtype.as_deref(), Some("user"));
        assert_eq!(items[0].subtitle, None);
    }

    #[test]
    fn user_playlist_uses_creator_name_when_present() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"uuid":"00000000-0000-4000-8000-000000000002","title":"Minha","type":"USER","creator":{"id":12345,"name":"  Maria  "}}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtitle.as_deref(), Some("Maria"));
    }

    #[test]
    fn user_playlist_with_blank_names_has_no_owner() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"uuid":"00000000-0000-4000-8000-000000000002","title":"Minha","type":"USER","creator":{"id":12345,"name":"   "},"creators":[{"id":12345,"name":""}]}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtitle, None);
    }

    #[test]
    fn user_playlist_falls_back_to_creators_list_name() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"uuid":"00000000-0000-4000-8000-000000000002","title":"Minha","type":"USER","creator":{"id":12345},"creators":[{"id":12345,"name":"Joao"}]}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtitle.as_deref(), Some("Joao"));
    }

    #[test]
    fn editorial_playlist_without_creator_name_is_tidal() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"uuid":"edb69797-fc65-4580-b938-55f0f4bd7c54","title":"Pop Classics","type":"EDITORIAL","creator":{"id":0},"promotedArtists":[{"id":10665,"name":"Rihanna"}],"squareImage":"aa-bb-cc"}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtitle.as_deref(), Some("TIDAL"));
    }

    #[test]
    fn artist_playlist_uses_promoted_artist_name() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"uuid":"aa-bb","title":"Essenciais","type":"ARTIST","creator":{"id":0},"promotedArtists":[{"id":8847,"name":"Daft Punk"}]}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtype.as_deref(), Some("artist"));
        assert_eq!(items[0].subtitle.as_deref(), Some("Daft Punk"));
    }

    #[test]
    fn artist_playlist_without_promoted_artist_has_no_owner() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"uuid":"aa-bb","title":"Essenciais","type":"ARTIST","creator":{"id":0},"promotedArtists":[]}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtitle, None);
    }

    #[test]
    fn playlist_uses_creator_list_and_square_image() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"id":"uuid","title":"Lista","type":"EDITORIAL","numberOfTracks":15,"creators":[],"squareImage":"aa-bb-cc"}]}"#,
        )
        .expect("json");
        let items = map_items("PLAYLIST", &value, 20);
        assert_eq!(items[0].subtitle.as_deref(), Some("TIDAL"));
        assert_eq!(items[0].subtype.as_deref(), Some("editorial"));
        assert_eq!(items[0].image_id.as_deref(), Some("aa/bb/cc"));
        assert_eq!(items[0].item_count, Some(15));
    }

    #[test]
    fn image_id_rejects_signed_and_wide_urls() {
        assert_eq!(
            image_id("https://resources.tidal.com/images/aa/bb/640x640.jpg"),
            Some("aa/bb".to_string())
        );
        assert_eq!(
            image_id("https://resources.tidal.com/images/aa/bb/640x480.jpg"),
            None
        );
        assert_eq!(image_id("https://images.tidal.com/0/aa-bb?token=abc"), None);
        assert_eq!(
            image_id("https://resources.tidal.com/images/aa/bb/640x640.jpg?token=abc"),
            None
        );
        assert_eq!(
            image_id("https://resources.tidal.com/images/aa/bb/640x640.jpg#x"),
            None
        );
        assert_eq!(
            image_id("https://user:pass@resources.tidal.com/images/a/b/1x1.jpg"),
            None
        );
    }

    #[test]
    fn mix_ids_are_thirty_hex_characters() {
        assert!(is_mix_id("016415b1665217ceed218a8b0799db"));
        assert!(is_mix_id("002EF4CA065843A952CC93AE430C40"));
        assert!(!is_mix_id("d7670392-5c9f-4225-9eb6-e57412716bf0"));
        assert!(!is_mix_id("016415b1665217ceed218a8b0799d"));
        assert!(!is_mix_id("016415b1665217ceed218a8b0799dg"));
    }

    #[test]
    fn mix_image_prefers_public_ids_and_turns_signed_urls_into_tickets() {
        let value: Value = serde_json::from_str(
            r#"{
              "images": {"SMALL": {"url": "https://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN"}},
              "squareImage": "aa-bb-cc"
            }"#,
        )
        .expect("json");
        assert_eq!(mix_image(&value).as_deref(), Some("aa/bb/cc"));

        let signed: Value = serde_json::from_str(
            r#"{"images": {"MEDIUM": {"url": "https://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN"}}}"#,
        )
        .expect("json");
        let ticket = mix_image(&signed).expect("ticket");
        assert!(talune_protocol::image_limits::is_ticket(&ticket));
        assert_eq!(
            crate::image_ticket::global().resolve(&ticket).as_deref(),
            Some("https://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN")
        );

        let public: Value = serde_json::from_str(
            r#"{"detailImages": {"LARGE": {"url": "https://resources.tidal.com/images/aa/bb/640x640.jpg"}}}"#,
        )
        .expect("json");
        assert_eq!(mix_image(&public).as_deref(), Some("aa/bb"));

        let mixed: Value = serde_json::from_str(
            r#"{"mixImages": [
              {"url": "https://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN"},
              {"url": "https://resources.tidal.com/images/aa/bb/640x640.jpg"}
            ]}"#,
        )
        .expect("json");
        assert_eq!(mix_image(&mixed).as_deref(), Some("aa/bb"));
    }

    #[test]
    fn signed_mix_url_never_reaches_the_serialized_item() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"id":"mix1","title":"Mix","images":{"MEDIUM":{"url":"https://images.tidal.com/0/aa/bb?token=SYNTHETIC-TOKEN&expires=1"}}}]}"#,
        )
        .expect("json");
        let items = map_items("MIX", &value, 20);
        let json = serde_json::to_string(&items).expect("serialize");
        for forbidden in ["SYNTHETIC", "token", "images.tidal.com", "expires", "https"] {
            assert!(!json.contains(forbidden), "{forbidden} em {json}");
        }
        let page = CatalogPage::new(vec![CatalogSection::new("mixes", "mixes", "Mixes", items)]);
        let json = serde_json::to_string(&page).expect("serialize");
        assert!(!json.contains("SYNTHETIC") && !json.contains("images.tidal.com"));
    }

    #[test]
    fn mix_image_refuses_hosts_schemes_and_userinfo_outside_the_allowlist() {
        for url in [
            "https://evil.example/0/aa?token=SYNTHETIC-TOKEN",
            "http://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN",
            "https://images.tidal.com.evil.example/0/aa?token=SYNTHETIC-TOKEN",
            "https://user:pass@images.tidal.com/0/aa?token=SYNTHETIC-TOKEN",
            "https://images.tidal.com:8443/0/aa?token=SYNTHETIC-TOKEN",
            "https://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN#frag",
        ] {
            let value = serde_json::json!({"images": {"MEDIUM": {"url": url}}});
            assert_eq!(mix_image(&value), None, "{url}");
        }
    }

    #[test]
    fn mix_image_reads_every_signed_field_and_orders_v1_sizes() {
        let medium_first = serde_json::json!({"images": {
            "LARGE": {"url": "https://images.tidal.com/0/large?token=SYNTHETIC-L"},
            "SMALL": {"url": "https://images.tidal.com/0/small?token=SYNTHETIC-S"},
            "MEDIUM": {"url": "https://images.tidal.com/0/medium?token=SYNTHETIC-M"}
        }});
        let ticket = mix_image(&medium_first).expect("ticket");
        assert_eq!(
            crate::image_ticket::global().resolve(&ticket).as_deref(),
            Some("https://images.tidal.com/0/medium?token=SYNTHETIC-M")
        );

        for value in [
            serde_json::json!({"mixImages": [{"url": "https://images.tidal.com/0/a?token=SYNTHETIC-A"}]}),
            serde_json::json!({"detailMixImages": [{"url": "https://images.tidal.com/0/b?token=SYNTHETIC-B"}]}),
            serde_json::json!({"detailImages": {"LARGE": {"url": "https://images.tidal.com/0/c?token=SYNTHETIC-C"}}}),
            serde_json::json!({"imageLinks": [{"href": "https://images.tidal.com/0/d?token=SYNTHETIC-D"}]}),
            serde_json::json!({"graphic": {"images": [{"id": "dummy", "url": "https://images.tidal.com/0/e?token=SYNTHETIC-E"}]}}),
        ] {
            let ticket = mix_image(&value).expect("ticket");
            assert!(talune_protocol::image_limits::is_ticket(&ticket), "{value}");
        }
    }

    #[test]
    fn playlist_detail_uses_uuid_and_square_image() {
        let value: Value = serde_json::from_str(
            r#"{"uuid":"55b2c563-a238-4ebf-9a45-284fd5fbfa53","title":"Fresh House","type":"EDITORIAL","numberOfTracks":49,"duration":9781,"creator":{"name":"TIDAL"},"squareImage":"cd613d4e-f3a9-4713-aa32-20cd4c05acca"}"#,
        )
        .expect("json");
        let item = item_from_v1("PLAYLIST", &value).expect("playlist");
        assert_eq!(item.id, "55b2c563-a238-4ebf-9a45-284fd5fbfa53");
        assert_eq!(item.title, "Fresh House");
        assert_eq!(item.item_count, Some(49));
        assert_eq!(item.duration_ms, Some(9_781_000));
        assert_eq!(
            item.image_id.as_deref(),
            Some("cd613d4e/f3a9/4713/aa32/20cd4c05acca")
        );
    }

    #[test]
    fn playlist_accepts_public_image_fields() {
        for field in ["squareImage", "imageId", "cover"] {
            let value: Value = serde_json::from_str(&format!(
                r#"{{"items":[{{"id":"uuid","title":"Lista","{field}":"aa-bb"}}]}}"#
            ))
            .expect("json");
            let items = map_items("PLAYLIST", &value, 20);
            assert_eq!(items[0].image_id.as_deref(), Some("aa/bb"), "{field}");
        }
    }

    #[test]
    fn mix_page_builds_the_header_from_tracks_and_public_images() {
        let value: Value = serde_json::from_str(
            r#"{
              "title": "My Daily Discovery",
              "rows": [
                {"modules": [
                  {"type": "MIX_HEADER", "mix": {
                    "id": "016415b1665217ceed218a8b0799db",
                    "title": "My Daily Discovery",
                    "subTitle": "Songs by new artists",
                    "shortSubtitle": "Created by TIDAL",
                    "images": {"MEDIUM": {"url": "https://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN"}}
                  }},
                  {"type": "TRACK_LIST", "pagedList": {
                    "totalNumberOfItems": 42,
                    "items": [
                      {"id": 1, "title": "A", "duration": 180, "album": {"cover": "aa-bb"}},
                      {"id": 2, "title": "B", "duration": 120, "album": {"cover": "cc-dd"}}
                    ]
                  }}
                ]}
              ]
            }"#,
        )
        .expect("json");
        let (item, section) =
            normalize_mix_page("016415b1665217ceed218a8b0799db", &value, &context(20))
                .expect("mix");
        assert_eq!(item.item_type, item_types::PLAYLIST);
        assert_eq!(item.title, "My Daily Discovery");
        assert_eq!(item.subtitle.as_deref(), Some("Songs by new artists"));
        assert_eq!(item.subtype.as_deref(), Some("mix"));
        let ticket = item.image_id.as_deref().expect("ticket do cabeçalho");
        assert!(talune_protocol::image_limits::is_ticket(ticket));
        assert_eq!(item.item_count, Some(42));
        assert_eq!(item.duration_ms, Some(300_000));
        let section = section.expect("faixas");
        assert_eq!(section.items.len(), 2);
        assert_eq!(section.total, Some(42));

        let mut without_header_image = value.clone();
        without_header_image["rows"][0]["modules"][0]["mix"]
            .as_object_mut()
            .expect("mix")
            .remove("images");
        let (item, _) = normalize_mix_page(
            "016415b1665217ceed218a8b0799db",
            &without_header_image,
            &context(20),
        )
        .expect("mix");
        assert_eq!(item.image_id.as_deref(), Some("aa/bb"));
    }

    #[test]
    fn mix_page_without_header_is_not_found() {
        let value: Value = serde_json::from_str(r#"{"rows":[{"modules":[]}]}"#).expect("json");
        assert!(
            normalize_mix_page("016415b1665217ceed218a8b0799db", &value, &context(20)).is_none()
        );
    }

    #[test]
    fn dedupe_albums_prefers_explicit_and_rich_edition() {
        let value: Value = serde_json::from_str(
            r#"{"items":[
                {"id":10,"title":"Mesmo","type":"ALBUM","numberOfTracks":8,"releaseDate":"2020-01-01"},
                {"id":11,"title":"Mesmo","type":"ALBUM","explicit":true,"numberOfTracks":10,"releaseDate":"2020-01-01"},
                {"id":12,"title":"Mesmo","type":"ALBUM","explicit":true,"numberOfTracks":10,"releaseDate":"2020-01-01"}
            ]}"#,
        )
        .expect("json");
        let albums = sort_albums(dedupe_albums(map_items("ALBUM", &value, 20)));
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].id, "11");
    }

    #[test]
    fn cursor_roundtrip_and_validation() {
        let cursor = Cursor {
            v: 1,
            path: Some("pages/data/abc".to_string()),
            detail: None,
            id: None,
            section: Some("s".to_string()),
            kind: Some("album_list".to_string()),
            title: Some("Álbuns".to_string()),
            offset: 20,
            country: Some("BR".to_string()),
            locale: Some("pt-BR".to_string()),
        };
        let encoded = encode_cursor(&cursor).expect("encode");
        let decoded = decode_cursor(&encoded).expect("decode");
        assert_eq!(decoded.offset, 20);
        assert_eq!(decoded.path.as_deref(), Some("pages/data/abc"));
        assert!(matches!(
            decode_cursor("nope"),
            Err(CatalogError::InvalidRequest(_))
        ));
        let bad = URL_SAFE_NO_PAD.encode(br#"{"v":1,"path":"tracks/1","offset":1}"#);
        assert!(matches!(
            decode_cursor(&bad),
            Err(CatalogError::InvalidRequest(_))
        ));
    }

    fn artist_cursor(section: &str, offset: u64) -> Cursor {
        Cursor {
            v: 1,
            path: None,
            detail: Some(ARTIST_DISCOGRAPHY_DETAIL.to_string()),
            id: Some("37312".to_string()),
            section: Some(section.to_string()),
            kind: Some(section.to_string()),
            title: Some("Álbuns".to_string()),
            offset,
            country: Some("BR".to_string()),
            locale: Some("pt-BR".to_string()),
        }
    }

    fn album_page(ids: &[u64], total: u64) -> Value {
        let items: Vec<Value> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": id, "title": format!("Álbum {id}"), "type": "ALBUM",
                    "releaseDate": format!("20{:02}-01-01", id % 30)
                })
            })
            .collect();
        serde_json::json!({"items": items, "totalNumberOfItems": total})
    }

    #[test]
    fn artist_discography_section_pages_by_raw_count_even_after_dedupe() {
        let mut value = album_page(&[1, 2, 3], 10);
        value["items"][2]["title"] = Value::from("Álbum 2");
        let section =
            artist_discography_section(&value, 3, artist_cursor("albums", 0)).expect("section");
        assert_eq!(section.total, Some(10));
        let next = decode_cursor(section.next_cursor.as_deref().expect("cursor")).expect("decode");
        assert_eq!(next.offset, 3);
        assert_eq!(next.detail.as_deref(), Some(ARTIST_DISCOGRAPHY_DETAIL));
        assert_eq!(next.section.as_deref(), Some("albums"));
    }

    #[test]
    fn artist_discography_section_stops_at_the_total() {
        let section =
            artist_discography_section(&album_page(&[8, 9], 10), 20, artist_cursor("albums", 8))
                .expect("section");
        assert_eq!(section.next_cursor, None);
        assert!(
            artist_discography_section(&album_page(&[], 0), 20, artist_cursor("albums", 0))
                .is_none()
        );
    }

    #[test]
    fn artist_top_tracks_section_carries_a_cursor_while_there_is_more() {
        let value = serde_json::json!({
            "items": [
                {"id": 1, "title": "Um", "duration": 100},
                {"id": 2, "title": "Dois", "duration": 100}
            ],
            "totalNumberOfItems": 5
        });
        let section =
            artist_top_tracks_section(&value, 2, artist_cursor("top_tracks", 0)).expect("section");
        assert_eq!(section.kind, "top_tracks");
        let next = decode_cursor(section.next_cursor.as_deref().expect("cursor")).expect("decode");
        assert_eq!(next.offset, 2);
    }

    #[test]
    fn artist_discography_request_maps_sections_to_filters() {
        assert_eq!(
            artist_discography_request("37312", "albums"),
            Some(("artists/37312/albums".to_string(), Some("ALBUMS")))
        );
        assert_eq!(
            artist_discography_request("37312", "singles"),
            Some(("artists/37312/albums".to_string(), Some("EPSANDSINGLES")))
        );
        assert_eq!(
            artist_discography_request("37312", "compilations"),
            Some(("artists/37312/albums".to_string(), Some("COMPILATIONS")))
        );
        assert_eq!(
            artist_discography_request("37312", "top_tracks"),
            Some(("artists/37312/toptracks".to_string(), None))
        );
        assert_eq!(artist_discography_request("37312", "videos"), None);
        assert_eq!(artist_discography_request("../x", "albums"), None);
    }

    #[test]
    fn artist_discography_cursor_is_accepted_and_unknown_detail_refused() {
        let encoded = encode_cursor(&artist_cursor("singles", 20)).expect("encode");
        let decoded = decode_cursor(&encoded).expect("decode");
        assert_eq!(decoded.section.as_deref(), Some("singles"));
        let bad =
            URL_SAFE_NO_PAD.encode(br#"{"v":1,"detail":"artist_videos","id":"1","offset":1}"#);
        assert!(decode_cursor(&bad).is_err());
    }

    #[test]
    fn maps_http_status_to_protocol_codes() {
        assert_eq!(CatalogError::from_status(401, None).code(), "unauthorized");
        assert_eq!(CatalogError::from_status(404, None).code(), "not_found");
        assert_eq!(
            CatalogError::from_status(429, Some(7)).code(),
            "rate_limited"
        );
        assert_eq!(
            CatalogError::from_status(429, Some(7)).retry_after_seconds(),
            Some(7)
        );
        assert_eq!(CatalogError::from_status(500, None).code(), "internal");
        assert!(CatalogError::from_status(500, None).retryable());
        assert!(!CatalogError::from_status(404, None).retryable());
    }

    #[test]
    fn rejects_out_of_range_limits() {
        assert!(matches!(
            clamp_limit(Some(0), 20),
            Err(CatalogError::InvalidRequest(_))
        ));
        assert!(matches!(
            clamp_limit(Some(101), 20),
            Err(CatalogError::InvalidRequest(_))
        ));
        assert_eq!(clamp_limit(None, 20).expect("default"), 20);
    }

    #[test]
    fn maps_v2_modules_from_included() {
        let value: Value = serde_json::from_str(
            r#"{
              "included": [
                {"type": "dynamicModules", "id": "m1", "attributes": {"moduleType": "ARTIST_LIST", "title": "Artistas"},
                 "relationships": {"items": {"data": [{"type": "artists", "id": "9"}]}}},
                {"type": "artists", "id": "9", "attributes": {"name": "Artista", "picture": "aa-bb"}}
              ]
            }"#,
        )
        .expect("json");
        let sections = normalize_v2_page(&value, &context(20));
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].title, "Artistas");
        assert_eq!(sections[0].items[0].title, "Artista");
        assert_eq!(sections[0].items[0].image_id.as_deref(), Some("aa/bb"));
    }

    #[test]
    fn mix_items_use_playlist_type_and_turn_signed_image_into_a_ticket() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"id":"mix1","title":"Mix","subTitle":"Para você","images":{"SMALL":{"url":"https://images.tidal.com/0/aa?token=SYNTHETIC-TOKEN"}}}]}"#,
        )
        .expect("json");
        let items = map_items("MIX", &value, 20);
        assert_eq!(items[0].item_type, item_types::PLAYLIST);
        assert_eq!(items[0].subtype.as_deref(), Some("mix"));
        let ticket = items[0].image_id.as_deref().expect("ticket");
        assert!(talune_protocol::image_limits::is_ticket(ticket));
    }

    #[test]
    fn mix_image_accepts_wide_public_urls_image_links_and_graphic_ids() {
        let wide: Value = serde_json::from_str(
            r#"{"images":{"MEDIUM":{"url":"https://resources.tidal.com/images/aa/bb/640x428.jpg"}}}"#,
        )
        .expect("json");
        assert_eq!(mix_image(&wide).as_deref(), Some("aa/bb"));
        let links: Value = serde_json::from_str(
            r#"{"imageLinks":[{"href":"https://resources.tidal.com/images/cc/dd/1080x720.jpg"}]}"#,
        )
        .expect("json");
        assert_eq!(mix_image(&links).as_deref(), Some("cc/dd"));
        let graphic: Value =
            serde_json::from_str(r#"{"graphic":{"images":[{"id":"dummy"},{"id":"ee-ff"}]}}"#)
                .expect("json");
        assert_eq!(mix_image(&graphic).as_deref(), Some("ee/ff"));
        let placeholder: Value =
            serde_json::from_str(r#"{"graphic":{"images":[{"id":"dummy"}]}}"#).expect("json");
        assert_eq!(mix_image(&placeholder), None);
        for id in ["dummy-placeholder", "DUMMY", "dummy/placeholder"] {
            let value = serde_json::json!({"graphic": {"images": [{"id": id}]}});
            assert_eq!(mix_image(&value), None, "{id}");
        }
    }

    #[test]
    fn mix_image_prefers_the_signed_cover_over_the_placeholder_graphic() {
        let value: Value = serde_json::from_str(
            r#"{"id":"016415b1665217ceed218a8b0799db","title":"My Daily Discovery",
                "graphic":{"type":"SQUARES_GRID","images":[{"id":"dummy-placeholder","type":"ARTIST"}]},
                "images":{
                  "SMALL":{"width":320,"height":320,"url":"https://images.tidal.com/0/SMALL/fixture?token=SYNTHETIC-S"},
                  "MEDIUM":{"width":640,"height":640,"url":"https://images.tidal.com/0/MEDIUM/fixture?token=SYNTHETIC-M"},
                  "LARGE":{"width":1500,"height":1500,"url":"https://images.tidal.com/0/LARGE/fixture?token=SYNTHETIC-L"}
                },
                "mixType":"DISCOVERY_MIX"}"#,
        )
        .expect("json");
        let ticket = mix_image(&value).expect("ticket");
        assert!(
            talune_protocol::image_limits::is_ticket(&ticket),
            "{ticket}"
        );
        assert_eq!(
            crate::image_ticket::global().resolve(&ticket).as_deref(),
            Some("https://images.tidal.com/0/MEDIUM/fixture?token=SYNTHETIC-M")
        );
    }

    #[test]
    fn mix_image_uses_a_real_graphic_id_only_without_a_signed_cover() {
        let value = serde_json::json!({
            "graphic": {"images": [{"id": "ee-ff"}]},
            "images": {"MEDIUM": {"url": "https://images.tidal.com/0/a?token=SYNTHETIC"}}
        });
        let ticket = mix_image(&value).expect("ticket");
        assert!(
            talune_protocol::image_limits::is_ticket(&ticket),
            "{ticket}"
        );
    }

    fn mix_page(header_count: Option<u64>, total: Option<u64>, tracks: usize) -> Value {
        let items: Vec<Value> = (1..=tracks)
            .map(
                |id| serde_json::json!({"id": id, "title": format!("Faixa {id}"), "duration": 100}),
            )
            .collect();
        let mut list = serde_json::json!({"items": items});
        if let Some(total) = total {
            list["totalNumberOfItems"] = serde_json::json!(total);
        }
        let mut mix = serde_json::json!({"title": "Rádio"});
        if let Some(count) = header_count {
            mix["numberOfTracks"] = serde_json::json!(count);
        }
        serde_json::json!({"rows": [{"modules": [
            {"type": "MIX_HEADER", "mix": mix},
            {"type": "TRACK_LIST", "pagedList": list}
        ]}]})
    }

    #[test]
    fn mix_item_count_follows_the_real_track_list_not_the_header() {
        let (item, _) = normalize_mix_page("m", &mix_page(Some(100), Some(50), 50), &context(100))
            .expect("mix");
        assert_eq!(item.item_count, Some(50));
        let (item, _) =
            normalize_mix_page("m", &mix_page(Some(100), None, 3), &context(100)).expect("mix");
        assert_eq!(item.item_count, Some(3));
        let (item, _) =
            normalize_mix_page("m", &mix_page(Some(100), None, 3), &context(3)).expect("mix");
        assert_eq!(item.item_count, Some(100));
        let (item, _) =
            normalize_mix_page("m", &mix_page(None, None, 0), &context(100)).expect("mix");
        assert_eq!(item.item_count, None);
    }

    #[test]
    fn album_and_track_items_expose_a_typed_quality_tier() {
        let album: Value = serde_json::from_str(
            r#"{"id":1,"title":"A","audioQuality":"LOSSLESS","mediaMetadata":{"tags":["LOSSLESS","HIRES_LOSSLESS"]}}"#,
        )
        .expect("json");
        let item = item_from_v1("ALBUM", &album).expect("album");
        assert_eq!(item.quality_tier.as_deref(), Some("hi_res"));
        let track: Value =
            serde_json::from_str(r#"{"id":2,"title":"T","audioQuality":"HIGH"}"#).expect("json");
        let item = item_from_v1("TRACK", &track).expect("track");
        assert_eq!(item.quality_tier.as_deref(), Some("lossy"));
        let bare: Value = serde_json::from_str(r#"{"id":3,"title":"T"}"#).expect("json");
        assert_eq!(
            item_from_v1("TRACK", &bare).expect("track").quality_tier,
            None
        );
    }

    #[test]
    fn album_video_cover_becomes_a_template_id_and_other_kinds_never_carry_it() {
        let album: Value = serde_json::from_str(
            r#"{"id":1,"title":"A","cover":"aa-bb-cc","videoCover":"11-22-33-44-55"}"#,
        )
        .expect("json");
        let item = item_from_v1("ALBUM", &album).expect("album");
        assert_eq!(item.video_cover_id.as_deref(), Some("11/22/33/44/55"));
        assert_eq!(item.image_id.as_deref(), Some("aa/bb/cc"));

        let json = serde_json::to_string(&item).expect("serialize");
        assert!(json.contains("\"video_cover_id\":\"11/22/33/44/55\""));
        assert!(!json.contains("videoCover") && !json.contains("://"));

        for other in ["TRACK", "ARTIST", "PLAYLIST"] {
            let value: Value =
                serde_json::from_str(r#"{"id":1,"title":"T","name":"N","videoCover":"11-22-33"}"#)
                    .expect("json");
            if let Some(item) = item_from_v1(other, &value) {
                assert_eq!(item.video_cover_id, None, "{other}");
            }
        }
    }

    #[test]
    fn album_video_cover_absent_or_invalid_leaves_the_field_empty() {
        for body in [
            r#"{"id":1,"title":"A"}"#,
            r#"{"id":1,"title":"A","videoCover":null}"#,
            r#"{"id":1,"title":"A","videoCover":""}"#,
            r#"{"id":1,"title":"A","videoCover":"   "}"#,
            r#"{"id":1,"title":"A","videoCover":12}"#,
            r#"{"id":1,"title":"A","videoCover":"https://resources.tidal.com/videos/aa/bb/640x640.mp4"}"#,
            r#"{"id":1,"title":"A","videoCover":"https://resources.tidal.com/images/aa/bb/640x640.jpg"}"#,
            r#"{"id":1,"title":"A","videoCover":"aa-bb?token=SYNTHETIC-TOKEN"}"#,
            r#"{"id":1,"title":"A","videoCover":"aa--bb"}"#,
            r#"{"id":1,"title":"A","videoCover":"-aa"}"#,
            r#"{"id":1,"title":"A","videoCover":"aa.bb"}"#,
            r#"{"id":1,"title":"A","videoCover":"../etc"}"#,
        ] {
            let value: Value = serde_json::from_str(body).expect("json");
            let item = item_from_v1("ALBUM", &value).expect("album");
            assert_eq!(item.video_cover_id, None, "{body}");
        }
        let long = format!(
            r#"{{"id":1,"title":"A","videoCover":"{}"}}"#,
            "a".repeat(257)
        );
        let value: Value = serde_json::from_str(&long).expect("json");
        assert_eq!(
            item_from_v1("ALBUM", &value).expect("album").video_cover_id,
            None
        );
    }

    #[test]
    fn biography_markup_is_stripped() {
        let value: Value = serde_json::from_str(
            r#"{"id":7,"name":"Artista","bio":"<p>Olá <b>mundo</b></p>\nSegunda linha"}"#,
        )
        .expect("json");
        let item = item_from_v1("ARTIST", &value).expect("artist");
        assert_eq!(item.description.as_deref(), Some("Olá mundo Segunda linha"));
        assert_eq!(clean_description("<p>a</p>").as_str(), "a");
        assert!(clean_description(&"x".repeat(5000)).len() <= 2000);
    }

    #[test]
    fn track_detail_drops_unknown_keys_and_url_image_ids() {
        let value: Value = serde_json::from_str(
            r#"{
              "id": 1,
              "title": "Faixa",
              "artist": {"name": "Artista"},
              "album": {"title": "Álbum", "cover": "https://images.example/aa"},
              "duration": 215,
              "streamUrl": "https://cdn.example/track",
              "licenseUrl": "https://cdn.example/license"
            }"#,
        )
        .expect("json");
        let detail = track_detail(&value).expect("detail");
        assert_eq!(detail.id, 1);
        assert_eq!(detail.title.as_deref(), Some("Faixa"));
        assert_eq!(detail.artist.as_deref(), Some("Artista"));
        assert_eq!(detail.album.as_deref(), Some("Álbum"));
        assert_eq!(detail.image_id, None);
        assert_eq!(detail.duration_ms, Some(215_000));
        let encoded = serde_json::to_value(&detail).expect("json");
        assert!(encoded.get("streamUrl").is_none());
        assert!(encoded.get("licenseUrl").is_none());
        let images = detail.images.expect("molde");
        assert!(images.url.contains("{id}"));
        assert!(images.url.contains("{size}"));
        assert!(!images.url.contains('?'));
    }

    #[test]
    fn track_detail_normalizes_album_cover_to_image_path() {
        let value: Value = serde_json::from_str(
            r#"{"id": 2, "title": "Faixa", "album": {"cover": "0a1b2c3d-4e5f-6a7b-8c9d-0e1f2a3b4c5d"}}"#,
        )
        .expect("json");
        let detail = track_detail(&value).expect("detail");
        assert_eq!(
            detail.image_id.as_deref(),
            Some("0a1b2c3d/4e5f/6a7b/8c9d/0e1f2a3b4c5d")
        );
    }

    #[test]
    fn track_detail_carries_album_id_and_one_artist() {
        let value: Value = serde_json::from_str(
            r#"{"id": 3, "title": "Faixa", "artist": {"id": 10, "name": "Artista"}, "album": {"id": 100, "title": "Álbum"}}"#,
        )
        .expect("json");
        let detail = track_detail(&value).expect("detail");
        assert_eq!(detail.album_id.as_deref(), Some("100"));
        assert_eq!(detail.artist_id.as_deref(), Some("10"));
        assert_eq!(
            detail.artists,
            vec![TrackArtist {
                id: "10".into(),
                name: "Artista".into()
            }]
        );
    }

    #[test]
    fn track_detail_keeps_every_artist_in_api_order() {
        let value: Value = serde_json::from_str(
            r#"{"id": 4, "title": "Faixa", "artist": {"id": 10, "name": "A"}, "artists": [{"id": 10, "name": "A"}, {"id": "11", "name": "B"}, {"name": "Sem id"}, {"id": 12}], "album": {"id": 100}}"#,
        )
        .expect("json");
        let detail = track_detail(&value).expect("detail");
        let pairs: Vec<(&str, &str)> = detail
            .artists
            .iter()
            .map(|artist| (artist.id.as_str(), artist.name.as_str()))
            .collect();
        assert_eq!(pairs, vec![("10", "A"), ("11", "B")]);
    }

    #[test]
    fn track_detail_without_artist_ids_has_no_artists() {
        let value: Value =
            serde_json::from_str(r#"{"id": 5, "title": "Faixa", "artist": {"name": "A"}}"#)
                .expect("json");
        let detail = track_detail(&value).expect("detail");
        assert!(detail.artists.is_empty());
        assert_eq!(detail.album_id, None);
    }

    #[test]
    fn track_detail_rejects_a_string_id() {
        let value: Value = serde_json::from_str(r#"{"id": "1", "title": "Faixa"}"#).expect("json");
        assert!(track_detail(&value).is_none());
    }

    fn test_catalog() -> Catalog {
        let store = Arc::new(crate::secret::memory::MemoryStore::new());
        let auth = Auth::new(
            crate::config::Config {
                client_id: "talune-test".to_string(),
                client_secret: None,
                redirect_uri: "http://127.0.0.1/callback".to_string(),
                scopes: String::new(),
                country: "BR".to_string(),
                client_unique_key: None,
            },
            store,
        );
        Catalog::new(auth)
    }

    #[test]
    fn feed_parses_known_values_and_never_normalizes_unknown() {
        assert_eq!(
            CatalogFeed::parse(None).expect("padrão"),
            CatalogFeed::ForYou
        );
        assert_eq!(
            CatalogFeed::parse(Some("for_you")).expect("for_you"),
            CatalogFeed::ForYou
        );
        assert_eq!(
            CatalogFeed::parse(Some("editorial")).expect("editorial"),
            CatalogFeed::Editorial
        );
        assert_eq!(
            CatalogFeed::parse(Some("uploads")).expect("uploads"),
            CatalogFeed::Uploads
        );
        for unknown in ["", "future", "For_You", " editorial "] {
            assert!(
                matches!(
                    CatalogFeed::parse(Some(unknown)),
                    Err(CatalogError::InvalidRequest(_))
                ),
                "{unknown}"
            );
        }
    }

    #[test]
    fn editorial_page_maps_missing_and_empty_to_none() {
        let ctx = context(20);
        assert!(editorial_page(Err(CatalogError::NotFound), &ctx)
            .expect("ausente")
            .is_none());
        assert!(editorial_page(Ok(serde_json::json!({"rows": []})), &ctx)
            .expect("vazio")
            .is_none());
        assert!(matches!(
            editorial_page(Err(CatalogError::Unauthorized), &ctx),
            Err(CatalogError::Unauthorized)
        ));
    }

    #[test]
    fn editorial_page_normalizes_staff_picks() {
        let value: Value = serde_json::from_str(
            r#"{"rows":[{"modules":[{
                "id": "staff-picks",
                "type": "ALBUM_LIST",
                "title": "",
                "pagedList": {"items": [{"id": 1, "title": "A"}]}
            }]}]}"#,
        )
        .expect("json");
        let (sections, feeds) = editorial_page(Ok(value), &context(20))
            .expect("editorial")
            .expect("seções");
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].title, "Escolhas da equipe");
        assert_eq!(
            feeds,
            vec![catalog_feeds::FOR_YOU, catalog_feeds::EDITORIAL]
        );
    }

    #[tokio::test]
    async fn uploads_feed_is_invalid_request_before_any_network() {
        let params = CatalogHomeParams {
            feed: Some("uploads".to_string()),
            ..CatalogHomeParams::default()
        };
        let error = test_catalog().home(&params).await.expect_err("uploads");
        assert!(matches!(error, CatalogError::InvalidRequest(_)));
    }

    #[tokio::test]
    async fn unknown_feed_is_invalid_request_without_fallback() {
        let params = CatalogHomeParams {
            feed: Some("future".to_string()),
            ..CatalogHomeParams::default()
        };
        let error = test_catalog().home(&params).await.expect_err("futuro");
        assert_eq!(error.code(), "invalid_request");
        assert!(!error.retryable());
    }

    #[test]
    fn compact_grid_card_uses_the_compact_layout() {
        let value: Value = serde_json::from_str(
            r#"{
              "included": [
                {"type": "dynamicModules", "id": "m1", "attributes": {"moduleType": "COMPACT_GRID_CARD", "title": "Compacto"},
                 "relationships": {"items": {"data": [{"type": "albums", "id": "1"}]}}},
                {"type": "albums", "id": "1", "attributes": {"title": "Álbum", "cover": "aa-bb"}}
              ]
            }"#,
        )
        .expect("json");
        let sections = normalize_v2_page(&value, &context(20));
        assert_eq!(sections.len(), 1);
        assert_eq!(
            sections[0].layout.as_deref(),
            Some(section_layouts::COMPACT)
        );
    }

    #[test]
    fn limit_slices_items_per_section_never_the_module_count() {
        let value: Value = serde_json::from_str(
            r#"{"rows":[{"modules":[
                {"id":"a","type":"TRACK_LIST","title":"A","pagedList":{"items":[{"id":1,"title":"1"},{"id":2,"title":"2"},{"id":3,"title":"3"}]}},
                {"id":"b","type":"ARTIST_LIST","title":"B","pagedList":{"items":[{"id":4,"name":"4"},{"id":5,"name":"5"},{"id":6,"name":"6"}]}}
            ]}]}"#,
        )
        .expect("json");
        let sections = normalize_v1_page(&value, &context(2));
        assert_eq!(sections.len(), 2);
        assert!(sections.iter().all(|section| section.items.len() == 2));
    }

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    fn response(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn server(responses: Vec<String>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = seen.clone();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                if let Some(line) = request.lines().next() {
                    recorder
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .push(line.to_string());
                }
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        (base, seen)
    }

    fn catalog_with_token() -> Catalog {
        let store = Arc::new(crate::secret::memory::MemoryStore::new());
        let tokens = StoredTokens {
            access_token: "access".to_string(),
            refresh_token: None,
            expires_at: crate::store::now_secs() + 3600,
            token_type: "Bearer".to_string(),
            scope: None,
            client_id: "talune-test".to_string(),
            client_unique_key: None,
        };
        crate::store::save_tokens_with(store.as_ref(), &tokens).expect("tokens");
        let auth = Auth::new(
            crate::config::Config {
                client_id: "talune-test".to_string(),
                client_secret: None,
                redirect_uri: "http://127.0.0.1/callback".to_string(),
                scopes: String::new(),
                country: "BR".to_string(),
                client_unique_key: None,
            },
            store,
        );
        Catalog::new(auth)
    }

    #[test]
    fn clean_description_strips_wimp_links_and_keeps_loose_brackets() {
        assert_eq!(
            clean_description(
                r#"Born in Detroit, [wimpLink artistId="123"]Some Artist[/wimpLink] began.<br/>Later [work."#
            ),
            "Born in Detroit, Some Artist began. Later [work."
        );
        assert_eq!(clean_description("<p>a</p>").as_str(), "a");
    }

    #[test]
    fn review_requires_text_and_falls_back_to_tidal_as_source() {
        let review = review_from(&serde_json::json!({
            "source": "TiVo",
            "text": "<p>An album [wimpLink albumId=\"9\"]review[/wimpLink].</p>"
        }))
        .expect("review");
        assert_eq!(review.source, "TiVo");
        assert_eq!(review.text, "An album review.");
        assert!(review_from(&serde_json::json!({"text": "   "})).is_none());
        let no_source = review_from(&serde_json::json!({"text": "Text"})).expect("review");
        assert_eq!(no_source.source, "TIDAL");
    }

    #[test]
    fn credits_keep_unknown_roles_and_drop_missing_artist_ids() {
        let roles = credit_roles(&serde_json::json!([
            {"type": "Producer", "contributors": [{"name": "Ana", "id": 7}, {"name": "Bia"}]},
            {"type": "CustomRole", "contributors": [{"name": "Caio", "id": "9"}]},
            {"type": "", "contributors": [{"name": "Ignorado"}]},
            {"type": "Empty", "contributors": []}
        ]));
        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0].role, "Producer");
        assert_eq!(roles[0].contributors[0].artist_id.as_deref(), Some("7"));
        assert_eq!(roles[0].contributors[1].artist_id, None);
        assert_eq!(roles[1].role, "CustomRole");
        assert_eq!(roles[1].contributors[0].artist_id.as_deref(), Some("9"));
    }

    #[test]
    fn track_credits_skip_videos_and_inconsistent_ids() {
        let tracks = track_credits(&serde_json::json!({
            "items": [
                {"type": "track", "item": {"id": 1, "title": "A"}, "credits": [{"type": "Producer", "contributors": [{"name": "Ana"}]}]},
                {"type": "video", "item": {"id": 2}, "credits": [{"type": "Producer", "contributors": [{"name": "Bia"}]}]},
                {"type": "track", "item": {"id": "abc"}, "credits": [{"type": "Producer", "contributors": [{"name": "Caio"}]}]},
                {"type": "track", "item": {"id": 3}, "credits": []}
            ]
        }));
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].track_id, 1);
        assert_eq!(tracks[0].roles[0].contributors[0].name, "Ana");
    }

    #[test]
    fn latest_release_needs_a_date_inside_the_last_year() {
        let item = |date: &str| CatalogItem {
            release_date: Some(date.to_string()),
            ..CatalogItem::new(item_types::ALBUM, date, "Álbum")
        };
        let today = (2026, 11, 9);
        let recent = latest_release_section(vec![item("2026-02-01")], today).expect("recente");
        assert_eq!(recent.kind, section_kinds::LATEST_RELEASE);
        assert_eq!(recent.items.len(), 1);
        assert!(latest_release_section(vec![item("2025-01-01")], today).is_none());
        assert!(latest_release_section(vec![item("2027-01-01")], today).is_none());
        assert!(latest_release_section(Vec::new(), today).is_none());
        assert!(latest_release_section(vec![item("ontem")], today).is_none());
        let next_recent =
            latest_release_section(vec![item("2027-01-01"), item("2026-10-01")], today)
                .expect("segundo item");
        assert_eq!(
            next_recent.items[0].release_date.as_deref(),
            Some("2026-10-01")
        );
    }

    #[test]
    fn latest_release_compares_the_same_day_of_the_previous_year() {
        assert_eq!(previous_year_day(2024, 2, 29), 28);
        assert_eq!(previous_year_day(2025, 2, 28), 28);
        assert_eq!(previous_year_day(2026, 11, 9), 9);
    }

    #[test]
    fn civil_days_round_trip_the_epoch_and_a_known_date() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_732), (2026, 10, 6));
    }

    #[test]
    fn feeds_come_from_the_server_vibes_and_fall_back_to_v1_tabs() {
        let value = serde_json::json!({
            "header": {"vibes": {"items": [
                {"name": "For you", "type": "STATIC"},
                {"name": "Staff Picks", "type": "EDITORIAL"},
                {"name": "Future", "type": "FUTURE"},
                {"name": "For you", "type": "STATIC"}
            ]}}
        });
        assert_eq!(
            feeds_from(&value),
            vec![catalog_feeds::FOR_YOU, catalog_feeds::EDITORIAL]
        );
        assert_eq!(
            home_feeds(Vec::new()),
            vec![catalog_feeds::FOR_YOU, catalog_feeds::EDITORIAL]
        );
        assert_eq!(home_feeds(vec!["custom".into()]), vec!["custom"]);
    }

    #[test]
    fn explore_links_keep_only_explore_pages() {
        let value = serde_json::json!({
            "rows": [{"modules": [
                {"type": "PAGE_LINKS", "pagedList": {"items": [
                    {"title": "New", "apiPath": "/v1/pages/explore_new_music"},
                    {"title": "Top", "apiPath": "pages/explore_top_music"},
                    {"title": "Genre", "apiPath": "pages/genre_pop"},
                    {"title": "Data", "apiPath": "pages/data/explore"}
                ]}}
            ]}]
        });
        assert_eq!(
            explore_links(&value),
            vec!["pages/explore_new_music", "pages/explore_top_music"]
        );
    }

    #[test]
    fn similar_artists_use_profile_art_from_the_included_resources() {
        let value = serde_json::json!({
            "data": [{"type": "artists", "id": "10"}, {"type": "artists", "id": "11"}],
            "included": [
                {"type": "artists", "id": "10", "attributes": {"name": "Ana"},
                 "relationships": {"profileArt": {"data": [{"type": "artworks", "id": "art-1"}]}}},
                {"type": "artists", "id": "11", "attributes": {"name": "Bia"}},
                {"type": "artworks", "id": "art-1", "attributes": {"files": [
                    {"href": "https://resources.tidal.com/images/aa/bb/cc/dd/ee/320x320.jpg"}
                ]}}
            ]
        });
        let items = openapi_artist_items(&value);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Ana");
        assert_eq!(items[0].image_id.as_deref(), Some("aa/bb/cc/dd/ee"));
        assert_eq!(items[1].image_id, None);
    }

    #[test]
    fn suggested_videos_parse_iso_durations_and_artists() {
        let value = serde_json::json!({
            "data": [{"type": "videos", "id": "4002"}],
            "included": [
                {"type": "videos", "id": "4002", "attributes": {
                    "title": "Clipe", "duration": "PT3M5S", "explicit": false, "releaseDate": "2020-05-23"
                }, "relationships": {"artists": {"data": [{"type": "artists", "id": "10"}]}}},
                {"type": "artists", "id": "10", "attributes": {"name": "Ana"}}
            ]
        });
        let items = openapi_video_items(&value);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "4002");
        assert_eq!(items[0].subtitle.as_deref(), Some("Ana"));
        assert_eq!(items[0].duration_ms, Some(185_000));
        assert_eq!(items[0].release_date.as_deref(), Some("2020-05-23"));
        assert!(items[0].image_id.is_none());
    }

    #[test]
    fn iso_durations_accept_compact_forms_and_reject_garbage() {
        assert_eq!(iso_duration_ms("PT1H2M"), Some(3_720_000));
        assert_eq!(iso_duration_ms("PT12.5S"), Some(12_500));
        assert_eq!(iso_duration_ms("3:05"), None);
        assert_eq!(iso_duration_ms("PT"), None);
    }

    #[tokio::test]
    async fn album_credits_read_review_release_roles_and_track_roles() {
        let (base, seen) = server(vec![
            response("404 Not Found", "{}"),
            response(
                "200 OK",
                r#"[{"type":"Producer","contributors":[{"name":"Ana","id":7},{"name":"Bia"}]}]"#,
            ),
            response(
                "200 OK",
                r#"{"items":[{"type":"track","item":{"id":1,"title":"A"},"credits":[{"type":"Producer","contributors":[{"name":"Ana"}]}]}],"totalNumberOfItems":1}"#,
            ),
        ]);
        let catalog = catalog_with_token().with_base_url(base);
        let credits = catalog
            .album_credits(&CatalogCreditsParams {
                id: "42".to_string(),
            })
            .await
            .expect("créditos");
        assert_eq!(credits.review, None);
        assert_eq!(credits.roles.len(), 1);
        assert_eq!(credits.roles[0].contributors[1].artist_id, None);
        assert_eq!(credits.tracks.len(), 1);
        assert_eq!(credits.tracks[0].track_id, 1);
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| line.contains("/albums/42/review")));
        assert!(seen.iter().any(|line| line.contains("/albums/42/credits")));
        assert!(seen
            .iter()
            .any(|line| line.contains("/albums/42/items/credits")));
    }

    #[tokio::test]
    async fn album_credits_cap_the_track_pages_at_one_thousand() {
        let mut responses = vec![response("404 Not Found", "{}"), response("200 OK", "[]")];
        for page in 0..10u64 {
            let items = (0..100)
                .map(|index| {
                    serde_json::json!({
                        "type": "track",
                        "item": {"id": page * 100 + index + 1},
                        "credits": [{"type": "Producer", "contributors": [{"name": "P"}]}]
                    })
                })
                .collect::<Vec<_>>();
            let body = serde_json::to_string(&serde_json::json!({
                "items": items,
                "totalNumberOfItems": 5000
            }))
            .expect("json");
            responses.push(response("200 OK", &body));
        }
        let (base, seen) = server(responses);
        let catalog = catalog_with_token().with_base_url(base);
        let credits = catalog
            .album_credits(&CatalogCreditsParams {
                id: "77".to_string(),
            })
            .await
            .expect("créditos");
        assert_eq!(credits.tracks.len(), 1000);
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(
            seen.iter()
                .filter(|line| line.contains("/albums/77/items/credits"))
                .count(),
            10
        );
    }

    #[tokio::test]
    async fn album_review_maps_markup_to_plain_text() {
        let (base, seen) = server(vec![response(
            "200 OK",
            r#"{"source":"TiVo","text":"Third record by [wimpLink artistId=\"7\"]Ada[/wimpLink] with guests.<br/>A diary in plain words."}"#,
        )]);
        let catalog = catalog_with_token().with_base_url(base);
        let review = catalog
            .album_review(&CatalogCreditsParams {
                id: "42".to_string(),
            })
            .await
            .expect("review")
            .expect("some");
        assert_eq!(review.source, "TiVo");
        assert_eq!(
            review.text,
            "Third record by Ada with guests. A diary in plain words."
        );
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| line.contains("/albums/42/review")));
    }

    #[tokio::test]
    async fn album_review_404_or_blank_is_none() {
        for body in ["{}", r#"{"text":"   "}"#] {
            let status = if body == "{}" {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let (base, seen) = server(vec![response(status, body)]);
            let catalog = catalog_with_token().with_base_url(base);
            let review = catalog
                .album_review(&CatalogCreditsParams {
                    id: "42".to_string(),
                })
                .await
                .expect("review");
            assert_eq!(review, None);
            let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
            assert!(seen.iter().any(|line| line.contains("/albums/42/review")));
        }
    }

    #[tokio::test]
    async fn artist_bio_maps_markup_to_plain_text() {
        let (base, seen) = server(vec![response(
            "200 OK",
            r#"{"source":"TiVo","text":"Duo formed in 1993.<br/><br/>Rose with <i>Discovery</i> in 2001."}"#,
        )]);
        let catalog = catalog_with_token().with_base_url(base);
        let bio = catalog
            .artist_bio(&CatalogCreditsParams {
                id: "7".to_string(),
            })
            .await
            .expect("bio")
            .expect("some");
        assert_eq!(
            bio,
            ArtistBio {
                source: "TiVo".to_string(),
                text: "Duo formed in 1993. Rose with Discovery in 2001.".to_string(),
            }
        );
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| line.contains("/artists/7/bio")));
    }

    #[tokio::test]
    async fn artist_bio_404_is_none() {
        let (base, seen) = server(vec![response("404 Not Found", "{}")]);
        let catalog = catalog_with_token().with_base_url(base);
        let bio = catalog
            .artist_bio(&CatalogCreditsParams {
                id: "7".to_string(),
            })
            .await
            .expect("bio");
        assert_eq!(bio, None);
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| line.contains("/artists/7/bio")));
    }

    #[tokio::test]
    async fn review_and_bio_refuse_blank_ids_without_touching_the_network() {
        let catalog = catalog_with_token();
        for params in [
            CatalogCreditsParams {
                id: " ".to_string(),
            },
            CatalogCreditsParams { id: String::new() },
        ] {
            assert!(matches!(
                catalog.album_review(&params).await,
                Err(CatalogError::InvalidRequest(_))
            ));
            assert!(matches!(
                catalog.artist_bio(&params).await,
                Err(CatalogError::InvalidRequest(_))
            ));
        }
    }

    #[tokio::test]
    async fn artist_page_carries_bio_in_description() {
        let (base, seen) = server(vec![
            response("200 OK", r#"{"id":7,"name":"Ada","picture":"aa-bb"}"#),
            response(
                "200 OK",
                r#"{"source":"TiVo","text":"Duo formed in 1993.<br/>Rose fast."}"#,
            ),
        ]);
        let catalog = catalog_with_token().with_base_url(base);
        let page = catalog.artist(&detail_params("7")).await.expect("page");
        let item = page.item.expect("item");
        assert_eq!(
            item.description.as_deref(),
            Some("Duo formed in 1993. Rose fast.")
        );
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| line.contains("/artists/7/bio")));
    }

    #[tokio::test]
    async fn artist_page_without_bio_keeps_working() {
        let (base, seen) = server(vec![
            response("200 OK", r#"{"id":7,"name":"Ada","picture":"aa-bb"}"#),
            response("404 Not Found", "{}"),
        ]);
        let catalog = catalog_with_token().with_base_url(base);
        let page = catalog.artist(&detail_params("7")).await.expect("page");
        assert_eq!(page.item.expect("item").description, None);
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| line.contains("/artists/7/bio")));
    }

    #[tokio::test]
    async fn explore_normalizes_the_page_and_follows_explore_links() {
        let (base, _seen) = server(vec![
            response(
                "200 OK",
                r#"{"rows":[{"modules":[{"id":"links","type":"PAGE_LINKS","pagedList":{"items":[{"title":"New","apiPath":"pages/explore_new_music"}]}}]}]}"#,
            ),
            response(
                "200 OK",
                r#"{"rows":[{"modules":[{"id":"new","type":"ALBUM_LIST","title":"Novidades","pagedList":{"items":[{"id":1,"title":"A","releaseDate":"2026-01-01"}]}}]}]}"#,
            ),
        ]);
        let catalog = catalog_with_token().with_base_url(base);
        let page = catalog
            .explore(&CatalogExploreParams {
                limit: Some(10),
                ..CatalogExploreParams::default()
            })
            .await
            .expect("explorar");
        assert_eq!(page.sections.len(), 1);
        assert_eq!(page.sections[0].id, "new");
        assert_eq!(page.sections[0].title, "Novidades");
        assert_eq!(page.sections[0].items.len(), 1);
    }

    #[tokio::test]
    async fn video_reads_metadata_and_openapi_similar_videos() {
        let (base, seen) = server(vec![
            response(
                "200 OK",
                r#"{"id":4001,"title":"Clipe","duration":185,"imageId":"aa-bb-cc-dd-ee","releaseDate":"2020-05-23","artist":{"id":10,"name":"Ana"},"artists":[{"id":10,"name":"Ana"}]}"#,
            ),
            response(
                "200 OK",
                r#"{"data":[{"type":"videos","id":"4001"},{"type":"videos","id":"4002"}],"included":[
                    {"type":"videos","id":"4001","attributes":{"title":"Clipe","duration":"PT3M5S"}},
                    {"type":"videos","id":"4002","attributes":{"title":"Clipe Dois","duration":"PT2M"},"relationships":{"artists":{"data":[{"type":"artists","id":"11"}]}}},
                    {"type":"artists","id":"11","attributes":{"name":"Bia"}}
                ]}"#,
            ),
        ]);
        let catalog = catalog_with_token()
            .with_base_url(base.clone())
            .with_openapi_base(base);
        let page = catalog
            .video(&CatalogDetailParams {
                id: "4001".to_string(),
                limit: None,
                country: None,
                locale: None,
            })
            .await
            .expect("vídeo");
        let item = page.item.expect("item");
        assert_eq!(item.id, "4001");
        assert_eq!(item.subtitle.as_deref(), Some("Ana"));
        assert_eq!(item.duration_ms, Some(185_000));
        assert_eq!(item.release_date.as_deref(), Some("2020-05-23"));
        assert!(item.image_id.is_none());
        let similar = page
            .sections
            .iter()
            .find(|section| section.kind == section_kinds::SIMILAR_VIDEOS)
            .expect("similares");
        assert_eq!(similar.items.len(), 1);
        assert_eq!(similar.items[0].id, "4002");
        assert!(!similar.items.iter().any(|item| item.id == "4001"));
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen
            .iter()
            .any(|line| line.contains("/relationships/suggestedVideos")));
    }

    #[tokio::test]
    async fn video_falls_back_to_the_artist_videos() {
        let (base, seen) = server(vec![
            response(
                "200 OK",
                r#"{"id":4001,"title":"Clipe","duration":185,"artist":{"id":10,"name":"Ana"}}"#,
            ),
            response("200 OK", r#"{"data":[]}"#),
            response(
                "200 OK",
                r#"{"items":[{"id":4001,"title":"Clipe"},{"id":4003,"title":"Outro"}],"totalNumberOfItems":2}"#,
            ),
        ]);
        let catalog = catalog_with_token()
            .with_base_url(base.clone())
            .with_openapi_base(base);
        let page = catalog
            .video(&CatalogDetailParams {
                id: "4001".to_string(),
                limit: None,
                country: None,
                locale: None,
            })
            .await
            .expect("vídeo");
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        let similar = page
            .sections
            .iter()
            .find(|section| section.kind == section_kinds::SIMILAR_VIDEOS)
            .unwrap_or_else(|| panic!("similares: {seen:?}"));
        assert_eq!(similar.items.len(), 1);
        assert_eq!(similar.items[0].id, "4003");
        assert!(seen.iter().any(|line| line.contains("/artists/10/videos")));
    }

    #[tokio::test]
    async fn mixes_read_the_personal_page_as_mix_sections_with_ticket_covers() {
        let (base, seen) = server(vec![response(
            "200 OK",
            r#"{"rows":[{"modules":[
                {"id":"mod-my-mixes","type":"MIX_LIST","title":"Seus mixes","pagedList":{"dataApiPath":"pages/data/mixes","offset":0,"totalNumberOfItems":3,"items":[
                    {"id":"mix-1","title":"Meu Mix 1","subTitle":"A, B","mixType":"DAILY_MIX","images":{"MEDIUM":{"url":"https://images.tidal.com/0/fixture/mix.jpg?token=SYNTHETIC-TOKEN"}}},
                    {"id":"mix-2","title":"Meu Mix 2","subTitle":"C"}
                ]}},
                {"id":"mod-other","type":"PLAYLIST_LIST","title":"Outros","pagedList":{"items":[{"id":"pl-1","title":"Lista"}]}}
            ]}]}"#,
        )]);
        let page = catalog_with_token()
            .with_base_url(base)
            .mixes(&SaveLaterListParams::default())
            .await
            .expect("mixes");
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen
            .iter()
            .any(|line| line.contains("/pages/my_collection_my_mixes")));
        assert_eq!(page.sections.len(), 1);
        let section = &page.sections[0];
        assert_eq!(section.kind, section_kinds::MIX_LIST);
        assert_eq!(section.title, "Seus mixes");
        assert_eq!(section.items.len(), 2);
        assert!(section
            .items
            .iter()
            .all(|item| item.item_type == item_types::PLAYLIST));
        assert!(section
            .items
            .iter()
            .all(|item| item.subtype.as_deref() == Some("mix")));
        let ticket = section.items[0].image_id.as_deref().expect("ticket");
        assert!(talune_protocol::image_limits::is_ticket(ticket));
        assert_eq!(
            crate::image_ticket::global().resolve(ticket).as_deref(),
            Some("https://images.tidal.com/0/fixture/mix.jpg?token=SYNTHETIC-TOKEN")
        );
        assert!(section.next_cursor.is_some());
        assert_eq!(page.audience.as_deref(), Some(audiences::USER));
    }

    #[tokio::test]
    async fn mixes_empty_page_returns_no_sections() {
        let (base, _seen) = server(vec![response("200 OK", r#"{"rows":[]}"#)]);
        let page = catalog_with_token()
            .with_base_url(base)
            .mixes(&SaveLaterListParams::default())
            .await
            .expect("mixes");
        assert!(page.sections.is_empty());
        assert_eq!(page.audience.as_deref(), Some(audiences::USER));
    }

    #[tokio::test]
    async fn mixes_follow_the_cursor_to_the_next_module_page() {
        let cursor = encode_cursor(&Cursor {
            v: 1,
            path: Some("pages/data/mixes".to_string()),
            detail: None,
            id: None,
            section: Some("mod-my-mixes".to_string()),
            kind: Some("mix_list".to_string()),
            title: Some("Seus mixes".to_string()),
            offset: 2,
            country: Some("BR".to_string()),
            locale: Some("pt-BR".to_string()),
        })
        .expect("cursor");
        let (base, seen) = server(vec![response(
            "200 OK",
            r#"{"items":[{"id":"mix-3","title":"Meu Mix 3"}],"totalNumberOfItems":3,"offset":2}"#,
        )]);
        let page = catalog_with_token()
            .with_base_url(base)
            .mixes(&SaveLaterListParams {
                limit: None,
                cursor: Some(cursor),
            })
            .await
            .expect("mixes");
        assert_eq!(page.sections.len(), 1);
        assert_eq!(page.sections[0].items[0].id, "mix-3");
        assert!(page.sections[0].next_cursor.is_none());
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen
            .iter()
            .any(|line| line.contains("/pages/data/mixes") && line.contains("offset=2")));
    }

    fn mix_list_body(id: &str) -> String {
        serde_json::json!({"rows": [{"modules": [{
            "id": "mod-my-mixes",
            "type": "MIX_LIST",
            "title": "Seus mixes",
            "pagedList": {"offset": 0, "totalNumberOfItems": 1, "items": [{
                "id": id,
                "title": "Meu Mix",
                "subTitle": "A, B",
                "mixType": "DAILY_MIX",
                "images": {"MEDIUM": {"url": "https://images.tidal.com/0/fixture/mix.jpg?token=SYNTHETIC-TOKEN"}}
            }]}
        }]}]})
        .to_string()
    }

    fn mix_detail_body(id: &str, header_images: Option<Value>) -> String {
        let mut mix = serde_json::json!({"id": id, "title": "Meu Mix", "subTitle": "A, B"});
        if let Some(images) = header_images {
            mix["images"] = images;
        }
        serde_json::json!({"rows": [{"modules": [
            {"type": "MIX_HEADER", "mix": mix},
            {"type": "TRACK_LIST", "pagedList": {"totalNumberOfItems": 1, "items": [
                {"id": 1, "title": "Faixa", "duration": 180, "album": {"cover": "aa-bb"}}
            ]}}
        ]}]})
        .to_string()
    }

    fn detail_params(id: &str) -> CatalogDetailParams {
        CatalogDetailParams {
            id: id.to_string(),
            limit: None,
            country: None,
            locale: None,
        }
    }

    #[tokio::test]
    async fn mix_card_and_detail_page_share_the_same_collection_key_in_both_hex_cases() {
        for id in [
            "016415b1665217ceed218a8b0799db",
            "002EF4CA065843A952CC93AE430C40",
        ] {
            let (base, _seen) = server(vec![
                response("200 OK", &mix_list_body(id)),
                response("200 OK", &mix_detail_body(id, None)),
            ]);
            let catalog = catalog_with_token().with_base_url(base);
            let list = catalog
                .mixes(&SaveLaterListParams::default())
                .await
                .expect("mixes");
            let card = &list.sections[0].items[0];
            let detail = catalog
                .playlist(&detail_params(&card.id))
                .await
                .expect("detalhe");
            let header = detail.item.expect("item");
            assert_eq!(card.id, id);
            assert_eq!(header.id, card.id, "{id}");
            assert_eq!(header.item_type, card.item_type, "{id}");
            assert_eq!(header.item_type, item_types::PLAYLIST);
        }
    }

    #[tokio::test]
    async fn playlist_card_and_detail_page_share_the_same_collection_key_for_uuid_ids() {
        let uuid = "55b2c563-a238-4ebf-9a45-284fd5fbfa53";
        let card_json: Value = serde_json::from_value(serde_json::json!({
            "items": [{"uuid": uuid, "title": "Fresh House", "type": "EDITORIAL"}]
        }))
        .expect("json");
        let card = map_items("PLAYLIST", &card_json, 20).remove(0);
        let (base, _seen) = server(vec![
            response(
                "200 OK",
                &serde_json::json!({"uuid": uuid, "title": "Fresh House", "type": "EDITORIAL"})
                    .to_string(),
            ),
            response("200 OK", r#"{"items":[],"totalNumberOfItems":0}"#),
        ]);
        let detail = catalog_with_token()
            .with_base_url(base)
            .playlist(&detail_params(&card.id))
            .await
            .expect("detalhe");
        let header = detail.item.expect("item");
        assert_eq!(card.id, uuid);
        assert_eq!(header.id, card.id);
        assert_eq!(header.item_type, card.item_type);
        assert_eq!(header.item_type, item_types::PLAYLIST);
    }

    #[tokio::test]
    async fn mix_detail_without_header_image_reports_the_first_track_cover_as_its_own() {
        let id = "016415b1665217ceed218a8b0799db";
        let (base, _seen) = server(vec![response("200 OK", &mix_detail_body(id, None))]);
        let detail = catalog_with_token()
            .with_base_url(base)
            .playlist(&detail_params(id))
            .await
            .expect("detalhe");
        let header = detail.item.expect("item");
        let first_track = &detail.sections[0].items[0];
        assert_eq!(header.image_id, first_track.image_id);
        assert_eq!(header.image_id.as_deref(), Some("aa/bb"));
    }

    #[tokio::test]
    async fn mixes_without_session_are_unauthorized_before_network() {
        let error = test_catalog()
            .mixes(&SaveLaterListParams::default())
            .await
            .expect_err("sem sessão");
        assert_eq!(error, CatalogError::Unauthorized);
    }

    #[tokio::test]
    async fn mixes_validate_limit_and_cursor_shape() {
        let error = test_catalog()
            .mixes(&SaveLaterListParams {
                limit: Some(0),
                cursor: None,
            })
            .await
            .expect_err("limite");
        assert!(matches!(error, CatalogError::InvalidRequest(_)));
        let error = test_catalog()
            .mixes(&SaveLaterListParams {
                limit: None,
                cursor: Some(
                    encode_cursor(&Cursor {
                        v: 1,
                        path: Some("pages/data/albums".to_string()),
                        detail: None,
                        id: None,
                        section: None,
                        kind: Some("album_list".to_string()),
                        title: None,
                        offset: 0,
                        country: None,
                        locale: None,
                    })
                    .expect("cursor"),
                ),
            })
            .await
            .expect_err("cursor");
        assert!(matches!(error, CatalogError::InvalidRequest(_)));
    }

    #[test]
    fn activity_feed_skips_unknown_and_unparsable_activities() {
        let value = serde_json::json!({
            "activities": [
                {"followableActivity": {
                    "activityType": "NEW_ALBUM_RELEASE",
                    "occurredAt": "2026-11-01T00:00:00.000Z",
                    "album": {"id": 561498456, "title": "Mad", "type": "SINGLE", "explicit": true,
                        "cover": "alb/2001", "artists": [{"id": 9028244, "name": "Pip Millett"}]}
                }, "seen": false},
                {"followableActivity": {
                    "activityType": "NEW_HISTORY_MIX",
                    "occurredAt": "2026-10-01T09:14:56.499Z",
                    "historyMix": {"id": "mix-1", "title": "Outubro 2026", "subTitle": "Ana, Bia",
                        "images": {"MEDIUM": {"url": "https://resources.tidal.com/images/aa/bb/640x640.jpg"}}}
                }, "seen": true},
                {"followableActivity": {"activityType": "SOMETHING_NEW", "occurredAt": "2026-08-01T00:00:00Z"}},
                {"followableActivity": {"activityType": "NEW_ALBUM_RELEASE", "album": {"title": "sem id"}}},
                {"followableActivity": {"activityType": "NEW_ALBUM_RELEASE", "occurredAt": "ontem", "album": {"id": 1, "title": "Data ruim"}}},
                {"followableActivity": {"activityType": "NEW_ALBUM_RELEASE", "occurredAt": "2026-07-01", "album": {"id": 2, "title": "Sem selo"}}},
                "junk"
            ],
            "stats": {"totalNotSeenActivities": 1}
        });
        let feed = activity_feed(&value, 20);
        assert_eq!(feed.entries.len(), 3);
        assert_eq!(feed.unseen_total, 1);
        assert!(feed.images.is_some());
        assert_eq!(feed.entries[0].occurred_at, "2026-11-01");
        assert!(!feed.entries[0].seen);
        assert_eq!(feed.entries[0].item.item_type, item_types::ALBUM);
        assert_eq!(feed.entries[0].item.subtype.as_deref(), Some("single"));
        assert_eq!(feed.entries[0].item.artist_id.as_deref(), Some("9028244"));
        assert_eq!(feed.entries[1].occurred_at, "2026-10-01");
        assert!(feed.entries[1].seen);
        assert_eq!(feed.entries[1].item.item_type, item_types::PLAYLIST);
        assert_eq!(feed.entries[1].item.subtype.as_deref(), Some("mix"));
        assert!(feed.entries[2].seen);
    }

    #[test]
    fn activity_feed_counts_unseen_without_stats_and_trims_after_the_count() {
        let value = serde_json::json!({
            "activities": [
                {"followableActivity": {"activityType": "NEW_ALBUM_RELEASE", "occurredAt": "2026-11-03",
                    "album": {"id": 1, "title": "Um"}}, "seen": false},
                {"followableActivity": {"activityType": "NEW_ALBUM_RELEASE", "occurredAt": "2026-11-02",
                    "album": {"id": 2, "title": "Dois"}}, "seen": false},
                {"followableActivity": {"activityType": "NEW_ALBUM_RELEASE", "occurredAt": "2026-11-01",
                    "album": {"id": 3, "title": "Três"}}, "seen": true}
            ]
        });
        let feed = activity_feed(&value, 1);
        assert_eq!(feed.entries.len(), 1);
        assert_eq!(feed.entries[0].item.id, "1");
        assert_eq!(feed.unseen_total, 2);
    }

    #[test]
    fn activity_feed_accepts_an_empty_or_odd_answer() {
        for value in [
            serde_json::json!({}),
            serde_json::json!({"activities": null}),
            serde_json::json!({"activities": ["junk"]}),
        ] {
            let feed = activity_feed(&value, 20);
            assert!(feed.entries.is_empty());
            assert_eq!(feed.unseen_total, 0);
        }
    }

    #[tokio::test]
    async fn activity_feed_reads_the_v2_endpoint_with_camel_case_queries() {
        let body = r#"{
            "activities": [{
                "followableActivity": {
                    "activityType": "NEW_ALBUM_RELEASE",
                    "occurredAt": "2026-11-01T00:00:00.000Z",
                    "album": {"id": 7, "title": "Novo", "type": "ALBUM"}
                },
                "seen": false
            }],
            "stats": {"totalNotSeenActivities": 1}
        }"#;
        let (base, seen) = server(vec![response("200 OK", body)]);
        let feed = catalog_with_token()
            .with_openapi_base(base)
            .feed(&CollectionFeedParams { limit: Some(10) })
            .await
            .expect("feed");
        assert_eq!(feed.entries.len(), 1);
        assert_eq!(feed.entries[0].item.id, "7");
        assert_eq!(feed.unseen_total, 1);
        let seen = seen.lock().unwrap_or_else(|error| error.into_inner());
        assert!(seen.iter().any(|line| {
            line.contains("/feed/activities")
                && line.contains("deviceType=BROWSER")
                && line.contains("locale=pt-BR")
        }));
    }

    #[tokio::test]
    async fn activity_feed_without_session_is_unauthorized_before_network() {
        let error = test_catalog()
            .feed(&CollectionFeedParams::default())
            .await
            .expect_err("sem sessão");
        assert_eq!(error, CatalogError::Unauthorized);
    }

    #[tokio::test]
    async fn activity_feed_validates_limit() {
        for limit in [Some(0), Some(101)] {
            let error = test_catalog()
                .feed(&CollectionFeedParams { limit })
                .await
                .expect_err("limite");
            assert!(matches!(error, CatalogError::InvalidRequest(_)));
        }
    }
}
