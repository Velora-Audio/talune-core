use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use rand::distributions::Alphanumeric;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::secret::SecretStore;

pub const API_BASE: &str = "https://ws.audioscrobbler.com/2.0/";
pub const AUTH_PAGE: &str = "https://www.last.fm/api/auth/";
pub const SESSION_ACCOUNT: &str = "lastfm.session";
pub const ENV_API_KEY: &str = "TALUNE_LASTFM_API_KEY";
pub const ENV_API_SECRET: &str = "TALUNE_LASTFM_API_SECRET";
pub const LOGIN_TTL_SECS: u64 = 300;
pub const MIN_TRACK_MS: u64 = 30_000;
pub const MAX_THRESHOLD_MS: u64 = 240_000;
pub const BATCH_LIMIT: usize = 50;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LastFmError {
    #[error("Last.fm recusou: {0}")]
    Rejected(String),
    #[error("sessão do Last.fm inválida")]
    SessionInvalid,
    #[error("token do Last.fm ainda não autorizado")]
    TokenPending,
    #[error("rate limited no Last.fm")]
    RateLimited(Option<u64>),
    #[error("falha de rede no Last.fm")]
    Network,
    #[error("resposta inválida do Last.fm")]
    Decode,
}

impl LastFmError {
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited(_) | Self::Network | Self::TokenPending
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastFmResponse {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub body: String,
}

pub type LastFmFuture<'a> =
    Pin<Box<dyn Future<Output = Result<LastFmResponse, LastFmError>> + Send + 'a>>;

pub trait LastFmTransport: Send + Sync {
    fn call<'a>(&'a self, params: &'a [(String, String)]) -> LastFmFuture<'a>;
}

pub struct HttpLastFmTransport {
    http: reqwest::Client,
}

impl HttpLastFmTransport {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(TOTAL_TIMEOUT)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    async fn post(&self, params: &[(String, String)]) -> Result<LastFmResponse, LastFmError> {
        let response = self
            .http
            .post(API_BASE)
            .form(params)
            .send()
            .await
            .map_err(|_| LastFmError::Network)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(|value| value.min(3600));
        let body = response.text().await.map_err(|_| LastFmError::Network)?;
        Ok(LastFmResponse {
            status,
            retry_after,
            body,
        })
    }
}

impl Default for HttpLastFmTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl LastFmTransport for HttpLastFmTransport {
    fn call<'a>(&'a self, params: &'a [(String, String)]) -> LastFmFuture<'a> {
        Box::pin(self.post(params))
    }
}

pub trait BrowserOpener: Send + Sync {
    fn open(&self, url: &str) -> bool;
}

pub struct SystemBrowser;

impl BrowserOpener for SystemBrowser {
    fn open(&self, url: &str) -> bool {
        webbrowser::open(url).is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrobbleTrack {
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub duration_ms: u64,
}

impl ScrobbleTrack {
    pub fn is_usable(&self) -> bool {
        !self.artist.trim().is_empty() && !self.title.trim().is_empty()
    }

    fn params(&self, suffix: &str) -> Vec<(String, String)> {
        let mut params = vec![
            (format!("artist{suffix}"), self.artist.clone()),
            (format!("track{suffix}"), self.title.clone()),
        ];
        if let Some(album) = self
            .album
            .as_deref()
            .filter(|album| !album.trim().is_empty())
        {
            params.push((format!("album{suffix}"), album.to_owned()));
        }
        if self.duration_ms >= 1000 {
            params.push((
                format!("duration{suffix}"),
                self.duration_ms.div_ceil(1000).to_string(),
            ));
        }
        params
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastFmSession {
    pub key: String,
    pub username: String,
}

impl LastFmSession {
    pub fn load(store: &dyn SecretStore) -> Result<Option<Self>> {
        let Some(raw) = store.load(SESSION_ACCOUNT)? else {
            return Ok(None);
        };
        Ok(serde_json::from_str(&raw).ok())
    }

    pub fn save(&self, store: &dyn SecretStore) -> Result<()> {
        let raw = serde_json::to_string(self)?;
        store.save(SESSION_ACCOUNT, &raw)
    }

    pub fn clear(store: &dyn SecretStore) -> Result<()> {
        store.clear(SESSION_ACCOUNT)
    }
}

#[derive(Clone)]
pub struct LastFmClient {
    key: String,
    secret: String,
    transport: Arc<dyn LastFmTransport>,
}

impl LastFmClient {
    pub fn new(key: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            secret: secret.into(),
            transport: Arc::new(HttpLastFmTransport::new()),
        }
    }

    pub fn from_env() -> Option<Self> {
        let key = option_env!("TALUNE_LASTFM_API_KEY")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var(ENV_API_KEY)
                    .ok()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            })?;
        let secret = option_env!("TALUNE_LASTFM_API_SECRET")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var(ENV_API_SECRET)
                    .ok()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            })?;
        Some(Self::new(key, secret))
    }

    pub fn with_transport(mut self, transport: Arc<dyn LastFmTransport>) -> Self {
        self.transport = transport;
        self
    }

    pub fn is_configured(&self) -> bool {
        !self.key.trim().is_empty() && !self.secret.is_empty()
    }

    pub fn authorization_url(&self, token: &str) -> String {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("api_key", &self.key)
            .append_pair("token", token)
            .finish();
        format!("{AUTH_PAGE}?{query}")
    }

    pub fn signature(&self, params: &[(String, String)]) -> String {
        let mut sorted = params.to_vec();
        sorted.sort_by(|left, right| left.0.cmp(&right.0));
        let mut payload = String::new();
        for (name, value) in &sorted {
            payload.push_str(name);
            payload.push_str(value);
        }
        payload.push_str(&self.secret);
        md5_hex(payload.as_bytes())
    }

    pub async fn token(&self) -> Result<String, LastFmError> {
        let value = self.call("auth.getToken", Vec::new(), None).await?;
        value
            .get("token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
            .ok_or(LastFmError::Decode)
    }

    pub async fn session(&self, token: &str) -> Result<LastFmSession, LastFmError> {
        let value = self
            .call(
                "auth.getSession",
                vec![("token".to_owned(), token.to_owned())],
                None,
            )
            .await?;
        let session = value.get("session").ok_or(LastFmError::Decode)?;
        let key = session
            .get("key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
            .ok_or(LastFmError::Decode)?;
        let username = session
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or(LastFmError::Decode)?;
        Ok(LastFmSession {
            key: key.to_owned(),
            username: username.to_owned(),
        })
    }

    pub async fn now_playing(
        &self,
        session: &str,
        track: &ScrobbleTrack,
    ) -> Result<(), LastFmError> {
        self.call("track.updateNowPlaying", track.params(""), Some(session))
            .await
            .map(drop)
    }

    pub async fn scrobble(
        &self,
        session: &str,
        track: &ScrobbleTrack,
        played_at: u64,
    ) -> Result<(), LastFmError> {
        self.scrobble_batch(session, &[(track.clone(), played_at)])
            .await
    }

    pub async fn scrobble_batch(
        &self,
        session: &str,
        entries: &[(ScrobbleTrack, u64)],
    ) -> Result<(), LastFmError> {
        let mut params = Vec::new();
        for (index, (track, played_at)) in entries.iter().enumerate().take(BATCH_LIMIT) {
            let suffix = format!("[{index}]");
            params.extend(track.params(&suffix));
            params.push((format!("timestamp{suffix}"), played_at.to_string()));
        }
        self.call("track.scrobble", params, Some(session))
            .await
            .map(drop)
    }

    async fn call(
        &self,
        method: &str,
        extra: Vec<(String, String)>,
        session: Option<&str>,
    ) -> Result<Value, LastFmError> {
        let signed = self.signed_params(method, extra, session);
        let response = self.transport.call(&signed).await?;
        match response.status {
            429 => return Err(LastFmError::RateLimited(response.retry_after)),
            200..=299 => {}
            401 | 403 => return Err(LastFmError::Rejected("credencial recusada".to_owned())),
            _ => return Err(LastFmError::Network),
        }
        let value: Value = serde_json::from_str(&response.body).map_err(|_| LastFmError::Decode)?;
        if let Some(code) = value.get("error").and_then(Value::as_u64) {
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("erro")
                .to_owned();
            return Err(match code {
                9 => LastFmError::SessionInvalid,
                14 | 15 => LastFmError::TokenPending,
                29 => LastFmError::RateLimited(None),
                11 | 16 => LastFmError::Network,
                _ => LastFmError::Rejected(message),
            });
        }
        Ok(value)
    }

    fn signed_params(
        &self,
        method: &str,
        extra: Vec<(String, String)>,
        session: Option<&str>,
    ) -> Vec<(String, String)> {
        let mut params = extra;
        params.push(("method".to_owned(), method.to_owned()));
        params.push(("api_key".to_owned(), self.key.clone()));
        if let Some(session) = session {
            params.push(("sk".to_owned(), session.to_owned()));
        }
        let signature = self.signature(&params);
        params.push(("api_sig".to_owned(), signature));
        params.push(("format".to_owned(), "json".to_owned()));
        params
    }
}

pub fn should_scrobble(duration_ms: u64, position_ms: u64) -> bool {
    duration_ms >= MIN_TRACK_MS && position_ms >= (duration_ms / 2).min(MAX_THRESHOLD_MS)
}

pub fn login_id() -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(16)
        .map(char::from)
        .collect()
}

fn md5_hex(bytes: &[u8]) -> String {
    let digest = md5(bytes);
    let mut hex = String::with_capacity(32);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn md5(bytes: &[u8]) -> [u8; 16] {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const TABLE: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let mut message = bytes.to_vec();
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());

    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for chunk in message.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (index, word) in words.iter_mut().enumerate() {
            let start = index * 4;
            *word = u32::from_le_bytes([
                chunk[start],
                chunk[start + 1],
                chunk[start + 2],
                chunk[start + 3],
            ]);
        }
        let [mut a, mut b, mut c, mut d] = state;
        for index in 0..64 {
            let (mix, position) = match index / 16 {
                0 => ((b & c) | (!b & d), index),
                1 => ((d & b) | (!d & c), (5 * index + 1) % 16),
                2 => (b ^ c ^ d, (3 * index + 5) % 16),
                _ => (c ^ (b | !d), (7 * index) % 16),
            };
            let rotated = a
                .wrapping_add(mix)
                .wrapping_add(TABLE[index])
                .wrapping_add(words[position])
                .rotate_left(SHIFTS[index]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(rotated);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeTransport {
        seen: Mutex<Vec<Vec<(String, String)>>>,
        response: Mutex<Result<LastFmResponse, LastFmError>>,
    }

    impl FakeTransport {
        fn new(body: &str) -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                response: Mutex::new(Ok(LastFmResponse {
                    status: 200,
                    retry_after: None,
                    body: body.to_owned(),
                })),
            }
        }

        fn failing(error: LastFmError) -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                response: Mutex::new(Err(error)),
            }
        }

        fn last(&self) -> Vec<(String, String)> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .last()
                .cloned()
                .unwrap_or_default()
        }
    }

    impl LastFmTransport for FakeTransport {
        fn call<'a>(&'a self, params: &'a [(String, String)]) -> LastFmFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(params.to_vec());
            let response = self
                .response
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            Box::pin(async move { response })
        }
    }

    fn client(transport: Arc<FakeTransport>) -> LastFmClient {
        LastFmClient::new("chave-publica", "segredo").with_transport(transport)
    }

    fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
        params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn md5_matches_the_reference_vectors() {
        for (input, expected) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        ] {
            assert_eq!(md5_hex(input.as_bytes()), expected);
        }
    }

    #[test]
    fn signature_sorts_params_and_appends_the_secret() {
        let transport = Arc::new(FakeTransport::new("{}"));
        let client = client(transport);
        let signature = client.signature(&[
            ("token".to_owned(), "abc".to_owned()),
            ("api_key".to_owned(), "chave-publica".to_owned()),
            ("method".to_owned(), "auth.getSession".to_owned()),
        ]);
        assert_eq!(signature, "3fe69cca5de433a2b5e839b619b4251a");
    }

    #[tokio::test]
    async fn session_request_never_sends_the_secret() {
        let transport = Arc::new(FakeTransport::new(
            r#"{"session":{"name":"ouvinte","key":"sessao"}}"#,
        ));
        let session = client(transport.clone())
            .session("pedido")
            .await
            .expect("sessao");
        assert_eq!(session.key, "sessao");
        let params = transport.last();
        assert_eq!(param(&params, "method"), Some("auth.getSession"));
        assert_eq!(param(&params, "token"), Some("pedido"));
        assert_eq!(param(&params, "api_key"), Some("chave-publica"));
        assert_eq!(param(&params, "format"), Some("json"));
        assert!(param(&params, "api_sig").is_some_and(|value| value.len() == 32));
        assert!(params.iter().all(|(_, value)| !value.contains("segredo")));
    }

    #[tokio::test]
    async fn session_requires_a_key_and_a_name() {
        let transport = Arc::new(FakeTransport::new(
            r#"{"session":{"name":"ouvinte","key":"sessao","subscriber":0}}"#,
        ));
        let session = client(transport.clone())
            .session("pedido")
            .await
            .expect("sessao");
        assert_eq!(session.username, "ouvinte");
        assert_eq!(session.key, "sessao");
        assert_eq!(param(&transport.last(), "token"), Some("pedido"));

        let transport = Arc::new(FakeTransport::new(r#"{"session":{"name":"ouvinte"}}"#));
        assert!(matches!(
            client(transport).session("pedido").await,
            Err(LastFmError::Decode)
        ));
    }

    #[tokio::test]
    async fn pending_token_is_not_treated_as_a_hard_rejection() {
        let transport = Arc::new(FakeTransport::new(
            r#"{"error":14,"message":"Unauthorized Token"}"#,
        ));
        assert!(matches!(
            client(transport).session("pedido").await,
            Err(LastFmError::TokenPending)
        ));
    }

    #[tokio::test]
    async fn scrobble_carries_the_session_and_the_timestamp() {
        let transport = Arc::new(FakeTransport::new(r#"{"scrobbles":{}}"#));
        let client = client(transport.clone());
        client
            .scrobble(
                "sessao",
                &ScrobbleTrack {
                    artist: "Artista".to_owned(),
                    title: "Faixa".to_owned(),
                    album: Some("Álbum".to_owned()),
                    duration_ms: 193_000,
                },
                1_760_000_000,
            )
            .await
            .expect("scrobble");
        let params = transport.last();
        assert_eq!(param(&params, "method"), Some("track.scrobble"));
        assert_eq!(param(&params, "sk"), Some("sessao"));
        assert_eq!(param(&params, "artist[0]"), Some("Artista"));
        assert_eq!(param(&params, "track[0]"), Some("Faixa"));
        assert_eq!(param(&params, "album[0]"), Some("Álbum"));
        assert_eq!(param(&params, "duration[0]"), Some("193"));
        assert_eq!(param(&params, "timestamp[0]"), Some("1760000000"));
        assert!(params.iter().all(|(_, value)| !value.contains("segredo")));
    }

    #[tokio::test]
    async fn scrobble_batch_indexes_up_to_fifty_entries() {
        let transport = Arc::new(FakeTransport::new(r#"{"scrobbles":{}}"#));
        let client = client(transport.clone());
        let entries: Vec<(ScrobbleTrack, u64)> = (0..55)
            .map(|index| {
                (
                    ScrobbleTrack {
                        artist: "Artista".to_owned(),
                        title: "Faixa".to_owned(),
                        album: None,
                        duration_ms: 200_000,
                    },
                    1_760_000_000 + index,
                )
            })
            .collect();
        client
            .scrobble_batch("sessao", &entries)
            .await
            .expect("lote");
        let params = transport.last();
        assert_eq!(param(&params, "artist[0]"), Some("Artista"));
        assert_eq!(param(&params, "artist[49]"), Some("Artista"));
        assert!(param(&params, "artist[50]").is_none());
        assert!(param(&params, "timestamp[50]").is_none());
    }

    #[tokio::test]
    async fn request_token_is_parsed_and_never_persisted() {
        let transport = Arc::new(FakeTransport::new(r#"{"token":"pedido-abc"}"#));
        let token = client(transport.clone()).token().await.expect("token");
        assert_eq!(token, "pedido-abc");
        let params = transport.last();
        assert_eq!(param(&params, "method"), Some("auth.getToken"));
        assert!(param(&params, "token").is_none());
        assert!(param(&params, "sk").is_none());
        assert!(params.iter().all(|(_, value)| !value.contains("segredo")));
    }

    #[tokio::test]
    async fn invalid_session_is_not_retryable() {
        let transport = Arc::new(FakeTransport::new(
            r#"{"error":9,"message":"Invalid session key"}"#,
        ));
        let error = client(transport)
            .now_playing(
                "sessao",
                &ScrobbleTrack {
                    artist: "Artista".to_owned(),
                    title: "Faixa".to_owned(),
                    album: None,
                    duration_ms: 0,
                },
            )
            .await
            .expect_err("sessão inválida");
        assert_eq!(error, LastFmError::SessionInvalid);
        assert!(!error.retryable());
    }

    #[tokio::test]
    async fn rate_limit_is_retryable() {
        let transport = Arc::new(FakeTransport::new(
            r#"{"error":29,"message":"Rate limit exceeded"}"#,
        ));
        let error = client(transport)
            .now_playing(
                "sessao",
                &ScrobbleTrack {
                    artist: "Artista".to_owned(),
                    title: "Faixa".to_owned(),
                    album: None,
                    duration_ms: 0,
                },
            )
            .await
            .expect_err("rate limit");
        assert!(error.retryable());
    }

    #[tokio::test]
    async fn network_failure_is_retryable_and_http_500_is_network() {
        let error = client(Arc::new(FakeTransport::failing(LastFmError::Network)))
            .session("pedido")
            .await
            .expect_err("rede");
        assert!(error.retryable());

        let transport = Arc::new(FakeTransport::new("{}"));
        *transport
            .response
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Ok(LastFmResponse {
            status: 503,
            retry_after: None,
            body: String::new(),
        });
        assert!(matches!(
            client(transport).session("pedido").await,
            Err(LastFmError::Network)
        ));
    }

    #[test]
    fn threshold_follows_the_half_or_four_minutes_rule() {
        assert!(!should_scrobble(29_999, 29_999));
        assert!(should_scrobble(30_000, 15_000));
        assert!(!should_scrobble(30_000, 14_999));
        assert!(should_scrobble(600_000, 240_000));
        assert!(!should_scrobble(600_000, 239_999));
        assert!(should_scrobble(193_000, 96_500));
    }

    #[test]
    fn authorization_url_carries_only_the_public_key_and_the_token() {
        let client = client(Arc::new(FakeTransport::new("{}")));
        let url = client.authorization_url("pedido-abc");
        assert!(url.starts_with(AUTH_PAGE));
        assert!(url.contains("api_key=chave-publica"));
        assert!(url.contains("token=pedido-abc"));
        assert!(!url.to_lowercase().contains("cb="));
        assert!(!url.contains("segredo"));
        assert!(!url.contains("api_sig"));
        assert_eq!(AUTH_PAGE, "https://www.last.fm/api/auth/");
    }

    #[test]
    fn session_round_trips_through_the_secret_store() {
        use crate::secret::memory::MemoryStore;
        let store = MemoryStore::new();
        assert_eq!(LastFmSession::load(&store).expect("vazio"), None);
        let session = LastFmSession {
            key: "sessao".to_owned(),
            username: "ouvinte".to_owned(),
        };
        session.save(&store).expect("grava");
        assert_eq!(
            LastFmSession::load(&store).expect("lê"),
            Some(session.clone())
        );
        assert_eq!(
            store.raw(SESSION_ACCOUNT).as_deref(),
            Some(r#"{"key":"sessao","username":"ouvinte"}"#)
        );
        LastFmSession::clear(&store).expect("limpa");
        assert_eq!(LastFmSession::load(&store).expect("vazio"), None);
    }
}
