use crate::config::Config;
use crate::secret::SecretStore;
use crate::store::{
    clear_tokens_at, clear_tokens_with, load_tokens_from, load_tokens_with, now_secs,
    save_tokens_to, save_tokens_with, StoredTokens, TokenResponse,
};
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::distributions::Alphanumeric;
use rand::Rng;
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};
use std::future::Future;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::{Host, Url};

const AUTH_URL: &str = "https://login.tidal.com/authorize";
const TOKEN_URL: &str = "https://auth.tidal.com/v1/oauth2/token";
const API_BASE: &str = "https://api.tidal.com/v1";
const DEVICE_URL: &str = "https://auth.tidal.com/v1/oauth2/device_authorization";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

mod device;
#[cfg(test)]
mod device_tests;
mod external;
#[cfg(test)]
mod external_tests;
mod manager;
#[cfg(test)]
mod manager_tests;
#[cfg(test)]
mod test_support;

pub use device::{DeviceLogin, LoginCancel, LoginChallenge, LoginError, LoginFlow};
pub use external::ExternalLogin;
pub use manager::{LoginEvent, LoginManager, LoginState, LoginStatus};

pub trait TokenSource: Send + Sync {
    fn access_token(&self) -> String;
    fn refresh(&self) -> Pin<Box<dyn Future<Output = Result<String>> + Send + '_>>;
}

type SessionLostHandler = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, thiserror::Error)]
#[error("token endpoint {status}: {body}")]
struct TokenEndpointError {
    status: reqwest::StatusCode,
    body: String,
}

impl TokenEndpointError {
    fn rejects_refresh_token(&self) -> bool {
        matches!(self.status.as_u16(), 400 | 401) && self.body.contains("invalid_grant")
    }
}

#[derive(Clone, Debug)]
struct Endpoints {
    auth: String,
    token: String,
    api: String,
    device: String,
}

impl Endpoints {
    fn production() -> Self {
        Self {
            auth: AUTH_URL.to_string(),
            token: TOKEN_URL.to_string(),
            api: API_BASE.to_string(),
            device: DEVICE_URL.to_string(),
        }
    }
}

/// Identidade OAuth de um fluxo no endpoint de token. Portado do crate
/// `tidal` do TidalGPUI: PKCE e device usam clientes distintos.
#[derive(Clone)]
struct TokenClient {
    client_id: String,
    client_secret: Option<String>,
    /// Device manda o secret como campo do form; PKCE customizado usa Basic.
    secret_as_form: bool,
    client_unique_key: Option<String>,
    scope: Option<String>,
}

/// `client_unique_key` de um login PKCE: 16 hex, gerado por login.
fn new_client_unique_key() -> String {
    format!("{:016x}", rand::thread_rng().gen::<u64>())
}

#[derive(Clone)]
pub struct Auth {
    http: reqwest::Client,
    config: Config,
    store: Arc<dyn SecretStore>,
    session: Arc<RwLock<Option<StoredTokens>>>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    endpoints: Endpoints,
    token_path: Option<PathBuf>,
    polling: device::Polling,
    session_lost: Arc<RwLock<Option<SessionLostHandler>>>,
}

impl Auth {
    pub fn new(config: Config, store: Arc<dyn SecretStore>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            config,
            store,
            session: Arc::new(RwLock::new(None)),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            endpoints: Endpoints::production(),
            token_path: None,
            polling: device::Polling::production(),
            session_lost: Arc::new(RwLock::new(None)),
        }
    }

    #[cfg(test)]
    fn with_endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    #[cfg(test)]
    fn with_token_path(mut self, path: PathBuf) -> Self {
        self.token_path = Some(path);
        self
    }

    #[cfg(test)]
    fn with_polling(mut self, polling: device::Polling) -> Self {
        self.polling = polling;
        self
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn on_session_lost(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        *self
            .session_lost
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handler);
    }

    fn notify_session_lost(&self) {
        let handler = self
            .session_lost
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    fn lose_session(&self) {
        let _ = self.clear_stored();
        self.set_session(None);
        self.notify_session_lost();
    }

    fn has_session(&self) -> bool {
        self.snapshot().is_some() || matches!(self.load_stored(), Ok(Some(_)))
    }

    fn snapshot(&self) -> Option<StoredTokens> {
        self.session
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_session(&self, tokens: Option<StoredTokens>) {
        *self
            .session
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = tokens;
    }

    fn load_stored(&self) -> Result<Option<StoredTokens>> {
        match &self.token_path {
            Some(path) => load_tokens_from(self.store.as_ref(), path),
            None => load_tokens_with(self.store.as_ref()),
        }
    }

    fn save_stored(&self, tokens: &StoredTokens) -> Result<()> {
        match &self.token_path {
            Some(path) => save_tokens_to(self.store.as_ref(), path, tokens),
            None => save_tokens_with(self.store.as_ref(), tokens),
        }
    }

    fn clear_stored(&self) -> Result<()> {
        match &self.token_path {
            Some(path) => clear_tokens_at(self.store.as_ref(), path),
            None => clear_tokens_with(self.store.as_ref()),
        }
    }

    fn accept_tokens(&self, tokens: StoredTokens) -> Result<StoredTokens> {
        self.save_stored(&tokens)?;
        self.set_session(Some(tokens.clone()));
        Ok(tokens)
    }

    pub async fn login(&self) -> Result<StoredTokens> {
        let verifier = random_string(64);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = random_string(24);
        let client_unique_key = new_client_unique_key();

        let redirect = Url::parse(&self.config.redirect_uri).context("redirect URI inválido")?;
        let addr = loopback_addr(&redirect)?;
        let address = addr.to_string();
        let domain = if addr.is_ipv4() {
            Domain::IPV4
        } else {
            Domain::IPV6
        };
        let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))
            .with_context(|| format!("socket {address}"))?;
        socket
            .bind(&addr.into())
            .with_context(|| format!("bind {address}"))?;
        socket
            .listen(128)
            .with_context(|| format!("listen {address}"))?;
        socket.set_nonblocking(true)?;
        let std_listener: std::net::TcpListener = socket.into();
        let listener = tokio::net::TcpListener::from_std(std_listener)?;

        let mut authorize = Url::parse(&self.endpoints.auth)?;
        {
            let mut q = authorize.query_pairs_mut();
            q.append_pair("response_type", "code");
            q.append_pair("client_id", &self.config.client_id);
            q.append_pair("redirect_uri", &self.config.redirect_uri);
            q.append_pair("code_challenge_method", "S256");
            q.append_pair("code_challenge", &challenge);
            q.append_pair("state", &state);
            q.append_pair("lang", "EN");
            q.append_pair("appMode", "android");
            q.append_pair("client_unique_key", &client_unique_key);
            q.append_pair("restrict_signup", "true");
        }

        println!("Abra a URL para autorizar o Talune:");
        println!("{authorize}");
        let _ = std::io::stdout().flush();
        let _ = webbrowser::open(authorize.as_str());

        let callback_path = redirect.path().to_string();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        let body = "<html><body style='background:#0b0b0f;color:#fff;font-family:sans-serif'><h2>Talune conectado</h2><p>Pode fechar esta aba.</p></body></html>";
        let (code, returned_state, error) = loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(anyhow!("login expirou"));
            }
            let (mut socket, _) = tokio::time::timeout(remaining, listener.accept())
                .await
                .map_err(|_| anyhow!("login expirou"))?
                .context("accept callback")?;

            let mut buf = vec![0u8; 8192];
            let read_timeout = remaining.min(Duration::from_secs(5));
            let n = match tokio::time::timeout(read_timeout, socket.read(&mut buf)).await {
                Ok(Ok(n)) => n,
                _ => continue,
            };
            let request = String::from_utf8_lossy(&buf[..n]);
            let first = request.lines().next().unwrap_or_default();
            let target = first.split_whitespace().nth(1).unwrap_or("/");
            let callback = match Url::parse(&format!("http://localhost{target}")) {
                Ok(callback) => callback,
                Err(_) => {
                    let response =
                        "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                    continue;
                }
            };

            if callback.path() != callback_path {
                let response =
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
                continue;
            }

            let mut code = None;
            let mut returned_state = None;
            let mut error = None;
            for (key, value) in callback.query_pairs() {
                match key.as_ref() {
                    "code" => code = Some(value.to_string()),
                    "state" => returned_state = Some(value.to_string()),
                    "error" => error = Some(value.to_string()),
                    _ => {}
                }
            }
            if returned_state.as_deref() != Some(state.as_str()) {
                let response =
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
                continue;
            }
            if code.is_none() && error.is_none() {
                let response =
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
                continue;
            }

            let status = if error.is_some() {
                "400 Bad Request"
            } else {
                "200 OK"
            };
            let response_body = if error.is_some() {
                "Falha na autorização."
            } else {
                body
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
            break (code, returned_state, error);
        };
        if let Some(err) = error {
            return Err(anyhow!("autorização recusada: {err}"));
        }
        if returned_state.as_deref() != Some(state.as_str()) {
            return Err(anyhow!("state inválido"));
        }
        let code = code.ok_or_else(|| anyhow!("callback sem code"))?;

        let tokens = self
            .exchange_code_with(
                &code,
                &verifier,
                &self.config.redirect_uri.clone(),
                Some(&client_unique_key),
            )
            .await?;
        self.accept_tokens(tokens)
    }

    async fn exchange_code_with(
        &self,
        code: &str,
        verifier: &str,
        redirect: &str,
        client_unique_key: Option<&str>,
    ) -> Result<StoredTokens> {
        let form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", redirect.to_string()),
            ("code_verifier", verifier.to_string()),
        ];
        let key = client_unique_key
            .map(str::to_string)
            .or_else(|| self.config.client_unique_key.clone());
        self.post_token_as(form, &self.pkce_token_client(key))
            .await
            .context("token exchange")
    }

    fn pkce_token_client(&self, client_unique_key: Option<String>) -> TokenClient {
        TokenClient {
            client_id: self.config.client_id.clone(),
            client_secret: self.config.client_secret.clone(),
            secret_as_form: false,
            client_unique_key,
            scope: Some(self.config.scopes.clone()),
        }
    }

    fn device_token_client(&self) -> TokenClient {
        let (client_id, client_secret) = self.config.device_client();
        TokenClient {
            client_id,
            client_secret,
            secret_as_form: true,
            client_unique_key: None,
            scope: Some(self.config.scopes.clone()),
        }
    }

    async fn post_token(&self, form: Vec<(&'static str, String)>) -> Result<StoredTokens> {
        let client = TokenClient {
            client_id: self.config.client_id.clone(),
            client_secret: self.config.client_secret.clone(),
            secret_as_form: false,
            client_unique_key: None,
            scope: None,
        };
        self.post_token_as(form, &client).await
    }

    async fn post_token_as(
        &self,
        mut form: Vec<(&'static str, String)>,
        client: &TokenClient,
    ) -> Result<StoredTokens> {
        if let Some(scope) = &client.scope {
            if !scope.is_empty() && !form.iter().any(|(name, _)| *name == "scope") {
                form.push(("scope", scope.clone()));
            }
        }
        if let Some(key) = &client.client_unique_key {
            form.push(("client_unique_key", key.clone()));
        }
        let mut request = self.http.post(&self.endpoints.token);
        match &client.client_secret {
            Some(secret) if client.secret_as_form => {
                form.push(("client_secret", secret.clone()));
                form.push(("client_id", client.client_id.clone()));
            }
            Some(secret) => {
                request = request.basic_auth(&client.client_id, Some(secret));
            }
            None => {
                form.push(("client_id", client.client_id.clone()));
            }
        }
        let response = request.form(&form).send().await.context("token endpoint")?;
        self.parse_token_response_as(response, client).await
    }

    pub async fn login_external(&self, redirect: &str) -> Result<StoredTokens> {
        let login = self.start_external_login(redirect).await?;
        println!("Abra a URL, autorize e cole aqui a URL final do navegador:");
        println!("{}", login.challenge().verification_uri);
        let _ = webbrowser::open(&login.challenge().verification_uri);

        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("ler URL de retorno")?;
        let tokens = login.finish(line.trim()).await?;
        self.accept_tokens(tokens)
    }

    pub async fn login_device(&self) -> Result<StoredTokens> {
        let login = self.start_device_login().await?;
        Ok(login.complete(&LoginCancel::new()).await?)
    }

    pub async fn end_session(&self) -> Result<()> {
        match self.current_or_stored() {
            Ok(Some(tokens)) => self.logout(&tokens).await,
            _ => {
                let _guard = self.refresh_lock.lock().await;
                let result = self.clear_stored();
                self.set_session(None);
                result
            }
        }
    }

    fn parse_token_text(&self, text: &str) -> Result<StoredTokens> {
        let parsed: TokenResponse = serde_json::from_str(text).context("parse token response")?;
        Ok(self.tokens_from_response(parsed))
    }

    fn tokens_from_response(&self, parsed: TokenResponse) -> StoredTokens {
        let client = TokenClient {
            client_id: self.config.client_id.clone(),
            client_secret: None,
            secret_as_form: false,
            client_unique_key: self.config.client_unique_key.clone(),
            scope: None,
        };
        self.tokens_from_response_as(parsed, &client)
    }

    fn tokens_from_response_as(&self, parsed: TokenResponse, client: &TokenClient) -> StoredTokens {
        let expires_in = parsed.expires_in.unwrap_or(3600);
        StoredTokens {
            access_token: parsed.access_token,
            refresh_token: parsed.refresh_token,
            expires_at: now_secs() + expires_in,
            token_type: parsed.token_type.unwrap_or_else(|| "Bearer".to_string()),
            scope: parsed.scope,
            client_id: client.client_id.clone(),
            client_unique_key: client.client_unique_key.clone(),
        }
    }

    pub async fn refresh(&self, tokens: &StoredTokens) -> Result<StoredTokens> {
        let _guard = self.refresh_lock.lock().await;
        self.refresh_locked(tokens).await
    }

    async fn refresh_locked(&self, tokens: &StoredTokens) -> Result<StoredTokens> {
        if let Some(current) = self.snapshot() {
            if current.has_access_token()
                && !current.is_expired()
                && current.expires_at >= tokens.expires_at
                && (tokens.access_token.is_empty() || current.access_token != tokens.access_token)
            {
                return Ok(current);
            }
        }
        if tokens.refresh_token.is_none() {
            self.lose_session();
            return Err(anyhow!("sem refresh token; faça login"));
        }
        if !self.is_known_client(&tokens.client_id) {
            self.lose_session();
            return Err(anyhow!("sessão de outro client; faça login"));
        }
        let refresh_token = tokens
            .refresh_token
            .as_ref()
            .ok_or_else(|| anyhow!("sem refresh token; faça login"))?;
        let form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_token.clone()),
        ];
        // Refresh usa o MESMO cliente que mintou o grant (device ou PKCE),
        // como no crate tidal do TidalGPUI (auth/refresh.rs).
        let client = if tokens.client_id == self.device_token_client().client_id {
            self.device_token_client()
        } else {
            self.pkce_token_client(
                tokens
                    .client_unique_key
                    .clone()
                    .or_else(|| self.config.client_unique_key.clone()),
            )
        };
        let mut refreshed = match self.post_token_as(form, &client).await {
            Ok(refreshed) => refreshed,
            Err(error) => {
                let rejected = error
                    .downcast_ref::<TokenEndpointError>()
                    .is_some_and(TokenEndpointError::rejects_refresh_token);
                let superseded = self
                    .snapshot()
                    .and_then(|current| current.refresh_token)
                    .is_some_and(|current| Some(&current) != tokens.refresh_token.as_ref());
                if rejected && !superseded {
                    self.lose_session();
                }
                return Err(error.context("refresh token"));
            }
        };
        if refreshed.refresh_token.is_none() {
            refreshed.refresh_token = tokens.refresh_token.clone();
        }
        self.accept_tokens(refreshed)
    }

    pub async fn client_credentials(&self) -> Result<StoredTokens> {
        self.post_token(vec![("grant_type", "client_credentials".to_string())])
            .await
            .context("client credentials")
    }

    pub async fn logout(&self, tokens: &StoredTokens) -> Result<()> {
        if tokens.has_access_token() {
            let _ = self
                .http
                .post(format!("{}/logout", self.endpoints.api))
                .header("Authorization", format!("Bearer {}", tokens.access_token))
                .send()
                .await;
        }
        let _guard = self.refresh_lock.lock().await;
        let result = self.clear_stored();
        self.set_session(None);
        result
    }

    async fn parse_token_response_as(
        &self,
        response: reqwest::Response,
        client: &TokenClient,
    ) -> Result<StoredTokens> {
        let status = response.status();
        let text = response.text().await.context("ler token response")?;
        if !status.is_success() {
            return Err(TokenEndpointError { status, body: text }.into());
        }
        let parsed: TokenResponse = serde_json::from_str(&text).context("parse token response")?;
        Ok(self.tokens_from_response_as(parsed, client))
    }

    fn is_known_client(&self, client_id: &str) -> bool {
        client_id == self.config.client_id || client_id == self.device_token_client().client_id
    }

    fn current_or_stored(&self) -> Result<Option<StoredTokens>> {
        if let Some(tokens) = self.snapshot() {
            return Ok(Some(tokens));
        }
        self.load_stored()
    }

    pub async fn valid_tokens(&self) -> Result<StoredTokens> {
        if let Some(tokens) = self.snapshot() {
            if !tokens.is_expired() {
                return Ok(tokens);
            }
        }

        let _guard = self.refresh_lock.lock().await;
        if let Some(tokens) = self.snapshot() {
            if !tokens.is_expired() {
                return Ok(tokens);
            }
        }

        match self.load_stored()? {
            Some(tokens) if !tokens.is_expired() => {
                if !self.is_known_client(&tokens.client_id) {
                    self.lose_session();
                    return Err(anyhow!("sessão de outro client; faça login"));
                }
                self.set_session(Some(tokens.clone()));
                Ok(tokens)
            }
            Some(tokens) if tokens.refresh_token.is_some() => self.refresh_locked(&tokens).await,
            Some(_) => {
                self.lose_session();
                Err(anyhow!("token expirado; faça login novamente"))
            }
            None => match self.snapshot() {
                Some(tokens) if tokens.refresh_token.is_some() => {
                    self.refresh_locked(&tokens).await
                }
                _ => Err(anyhow!(
                    "sem sessão; rode `login` (client_credentials não serve para playback)"
                )),
            },
        }
    }
}

impl TokenSource for Auth {
    fn access_token(&self) -> String {
        self.snapshot()
            .map(|tokens| tokens.access_token)
            .unwrap_or_default()
    }

    fn refresh(&self) -> Pin<Box<dyn Future<Output = Result<String>> + Send + '_>> {
        Box::pin(async move {
            let tokens = self
                .current_or_stored()?
                .ok_or_else(|| anyhow!("sem sessão; faça login novamente"))?;
            let refreshed = Auth::refresh(self, &tokens).await?;
            Ok(refreshed.access_token)
        })
    }
}

pub fn token_user_id(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    json.get("uid").map(|value| match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    })
}

fn loopback_addr(redirect: &Url) -> Result<SocketAddr> {
    if redirect.scheme() != "http" {
        return Err(anyhow!("redirect deve ser http em loopback"));
    }
    let ip: IpAddr = match redirect.host() {
        Some(Host::Domain(domain)) if domain.eq_ignore_ascii_case("localhost") => {
            Ipv4Addr::LOCALHOST.into()
        }
        Some(Host::Ipv4(ip)) if ip.is_loopback() => ip.into(),
        Some(Host::Ipv6(ip)) if ip.is_loopback() => ip.into(),
        _ => return Err(anyhow!("redirect deve ser http em loopback")),
    };
    let port = redirect.port_or_known_default().unwrap_or(8788);
    Ok(SocketAddr::new(ip, port))
}

fn random_string(len: usize) -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::memory::MemoryStore;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const TOKEN_BODY: &str = r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":14400,"token_type":"Bearer","scope":"r_usr"}"#;

    fn config() -> Config {
        Config {
            client_id: "client".to_string(),
            client_secret: None,
            redirect_uri: "http://127.0.0.1:8788/callback".to_string(),
            scopes: "r_usr w_usr".to_string(),
            country: "BR".to_string(),
            client_unique_key: None,
        }
    }

    fn endpoints(base: &str) -> Endpoints {
        Endpoints {
            auth: format!("{base}/authorize"),
            token: format!("{base}/token"),
            api: format!("{base}/v1"),
            device: format!("{base}/device"),
        }
    }

    struct TempPath(PathBuf);

    impl TempPath {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "talune-auth-{name}-{}-{nanos}.json",
                std::process::id()
            )))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn auth(store: &Arc<MemoryStore>, base: &str, path: &TempPath) -> Auth {
        Auth::new(config(), store.clone())
            .with_endpoints(endpoints(base))
            .with_token_path(path.path().to_path_buf())
    }

    fn old_tokens() -> StoredTokens {
        StoredTokens {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: now_secs() + 3600,
            token_type: "Bearer".to_string(),
            scope: None,
            client_id: "client".to_string(),
            client_unique_key: None,
        }
    }

    fn track_lost(auth: &Auth) -> Arc<AtomicUsize> {
        let lost = Arc::new(AtomicUsize::new(0));
        let counter = lost.clone();
        auth.on_session_lost(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        lost
    }

    #[tokio::test]
    async fn session_without_refresh_is_dropped_when_it_expires() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("zombie");
        let auth = auth(&store, &base, &path);
        let lost = track_lost(&auth);
        let mut tokens = old_tokens();
        tokens.refresh_token = None;
        tokens.expires_at = now_secs() - 60;
        auth.accept_tokens(tokens).expect("session");

        let error = auth.valid_tokens().await.expect_err("expirado sem refresh");

        assert!(error.to_string().contains("expirado"), "{error}");
        assert_eq!(lost.load(Ordering::SeqCst), 1);
        assert_eq!(store.clears.load(Ordering::SeqCst), 1);
        assert!(store.raw(crate::store::ACCOUNT).is_none());
        assert!(!path.path().exists());
        assert!(TokenSource::access_token(&auth).is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn refresh_without_a_refresh_token_drops_the_session() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("drop-on-refresh");
        let auth = auth(&store, &base, &path);
        let lost = track_lost(&auth);
        let mut tokens = old_tokens();
        tokens.refresh_token = None;
        auth.accept_tokens(tokens.clone()).expect("session");

        let error = auth.refresh(&tokens).await.expect_err("sem refresh");

        assert!(error.to_string().contains("refresh token"), "{error}");
        assert_eq!(lost.load(Ordering::SeqCst), 1);
        assert!(store.raw(crate::store::ACCOUNT).is_none());
        assert!(TokenSource::access_token(&auth).is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_session_of_another_client_fails_closed_without_the_network() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("other-client");
        let auth = auth(&store, &base, &path);
        let lost = track_lost(&auth);
        let mut tokens = old_tokens();
        tokens.client_id = "other".to_string();
        store.put(
            crate::store::ACCOUNT,
            &serde_json::to_string(&tokens).expect("json"),
        );

        let error = auth.valid_tokens().await.expect_err("outro client");

        assert!(error.to_string().contains("client"), "{error}");
        assert_eq!(lost.load(Ordering::SeqCst), 1);
        assert!(store.raw(crate::store::ACCOUNT).is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_expired_session_of_another_client_fails_closed_and_is_dropped() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("other-client-expired");
        let auth = auth(&store, &base, &path);
        let lost = track_lost(&auth);
        let mut tokens = old_tokens();
        tokens.client_id = "other".to_string();
        tokens.expires_at = now_secs() - 60;
        store.put(
            crate::store::ACCOUNT,
            &serde_json::to_string(&tokens).expect("json"),
        );

        let error = auth.valid_tokens().await.expect_err("outro client");

        assert!(error.to_string().contains("client"), "{error}");
        assert_eq!(lost.load(Ordering::SeqCst), 1);
        assert!(store.raw(crate::store::ACCOUNT).is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn refresh_refuses_a_session_of_another_client_without_the_network() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("other-client-refresh");
        let auth = auth(&store, &base, &path);
        let lost = track_lost(&auth);
        let mut tokens = old_tokens();
        tokens.client_id = "other".to_string();
        auth.accept_tokens(tokens.clone()).expect("session");

        let error = auth.refresh(&tokens).await.expect_err("outro client");

        assert!(error.to_string().contains("client"), "{error}");
        assert_eq!(lost.load(Ordering::SeqCst), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    async fn server(body: &str) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let body = body.to_string();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 8192];
                let _ = stream.read(&mut buffer).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (base, hits, handle)
    }

    #[tokio::test]
    async fn login_exchange_persists_refresh_and_keeps_access_in_memory() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("login");
        let auth = auth(&store, &base, &path);
        let login = auth
            .start_external_login("http://127.0.0.1:8788/callback")
            .await
            .expect("start");
        let state = Url::parse(&login.challenge().verification_uri)
            .expect("url")
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.into_owned())
            .expect("state");
        let callback = format!("http://localhost/callback?code=code&state={state}");

        let tokens = login.finish(&callback).await.expect("login");
        let tokens = auth.accept_tokens(tokens).expect("session");

        assert_eq!(tokens.access_token, "new-access");
        assert_eq!(tokens.refresh_token.as_deref(), Some("new-refresh"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let raw = store.raw(crate::store::ACCOUNT).expect("vault");
        assert!(!raw.contains("new-access"), "{raw}");
        assert!(raw.contains("new-refresh"), "{raw}");
        assert_eq!(TokenSource::access_token(&auth), "new-access");
        assert_eq!(store.loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn login_exchange_rejects_a_mismatched_state_before_network() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("state");
        let auth = auth(&store, &base, &path);
        let login = auth
            .start_external_login("http://127.0.0.1:8788/callback")
            .await
            .expect("start");

        let error = login
            .finish("http://localhost/callback?code=code&state=wrong")
            .await
            .expect_err("state mismatch");

        assert!(error.to_string().contains("state"), "{error}");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(store.raw(crate::store::ACCOUNT).is_none());
    }

    #[tokio::test]
    async fn refresh_is_single_flight_across_clones() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("single-flight");
        let auth = auth(&store, &base, &path);
        let tokens = old_tokens();

        let mut handles = Vec::new();
        for _ in 0..8 {
            let auth = auth.clone();
            let tokens = tokens.clone();
            handles.push(tokio::spawn(async move {
                auth.refresh(&tokens).await.expect("refresh").access_token
            }));
        }
        for handle in handles {
            assert_eq!(handle.await.expect("task"), "new-access");
        }

        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let raw = store.raw(crate::store::ACCOUNT).expect("vault");
        assert!(raw.contains("new-refresh"), "{raw}");
        assert!(!raw.contains("new-access"), "{raw}");
    }

    #[tokio::test]
    async fn valid_tokens_refreshes_once_after_restart() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        store.put(
            crate::store::ACCOUNT,
            r#"{"refresh_token":"old-refresh","expires_at":0,"token_type":"Bearer","client_id":"client"}"#,
        );
        let path = TempPath::new("restart");
        let auth = auth(&store, &base, &path);

        let mut handles = Vec::new();
        for _ in 0..8 {
            let auth = auth.clone();
            handles.push(tokio::spawn(async move {
                auth.valid_tokens().await.expect("tokens").access_token
            }));
        }
        for handle in handles {
            assert_eq!(handle.await.expect("task"), "new-access");
        }

        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(store.loads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn valid_tokens_uses_the_memory_session_without_reading_the_store() {
        let (base, _hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("memory");
        let auth = auth(&store, &base, &path);
        auth.accept_tokens(old_tokens()).expect("session");

        let tokens = auth.valid_tokens().await.expect("tokens");

        assert_eq!(tokens.access_token, "old-access");
        assert_eq!(store.loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn refresh_preserves_the_previous_refresh_token_when_omitted() {
        let body = r#"{"access_token":"new-access","expires_in":14400,"token_type":"Bearer"}"#;
        let (base, hits, _server) = server(body).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("preserve");
        let auth = auth(&store, &base, &path);

        let tokens = auth.refresh(&old_tokens()).await.expect("refresh");

        assert_eq!(tokens.refresh_token.as_deref(), Some("old-refresh"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let raw = store.raw(crate::store::ACCOUNT).expect("vault");
        assert!(raw.contains("old-refresh"), "{raw}");
    }

    #[tokio::test]
    async fn refresh_requires_a_refresh_token() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("no-refresh");
        let auth = auth(&store, &base, &path);
        let mut tokens = old_tokens();
        tokens.refresh_token = None;

        let error = auth.refresh(&tokens).await.expect_err("no refresh token");

        assert!(error.to_string().contains("refresh token"), "{error}");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn token_source_refreshes_the_current_session() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("source");
        let auth = auth(&store, &base, &path);
        let mut tokens = old_tokens();
        tokens.expires_at = now_secs();
        auth.accept_tokens(tokens).expect("session");

        let access = TokenSource::refresh(&auth).await.expect("refresh");

        assert_eq!(access, "new-access");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn token_source_refreshes_a_rejected_but_unexpired_token() {
        let (base, hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("rejected");
        let auth = auth(&store, &base, &path);
        let tokens = old_tokens();
        auth.accept_tokens(tokens).expect("session");

        let access = TokenSource::refresh(&auth).await.expect("refresh");

        assert_eq!(access, "new-access");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn logout_revokes_clears_the_vault_and_drops_the_memory_session() {
        let (base, hits, _server) = server("{}").await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("logout");
        let auth = auth(&store, &base, &path);
        let tokens = old_tokens();
        auth.accept_tokens(tokens.clone()).expect("session");

        auth.logout(&tokens).await.expect("logout");

        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(store.clears.load(Ordering::SeqCst), 1);
        assert!(store.raw(crate::store::ACCOUNT).is_none());
        assert!(!path.path().exists());
        assert_eq!(TokenSource::access_token(&auth), "");
        assert!(auth.valid_tokens().await.is_err());
    }

    #[tokio::test]
    async fn expired_session_without_refresh_reports_a_clear_error() {
        let (base, _hits, _server) = server(TOKEN_BODY).await;
        let store = Arc::new(MemoryStore::new());
        let path = TempPath::new("expired");
        let auth = auth(&store, &base, &path);
        let mut tokens = old_tokens();
        tokens.refresh_token = None;
        tokens.expires_at = now_secs();
        auth.accept_tokens(tokens).expect("session");

        let error = auth.valid_tokens().await.expect_err("expired");

        assert!(error.to_string().contains("expirado"), "{error}");
    }

    fn addr(uri: &str) -> Option<String> {
        loopback_addr(&Url::parse(uri).unwrap())
            .ok()
            .map(|addr| addr.to_string())
    }

    #[test]
    fn accepts_loopback_redirects() {
        assert_eq!(
            addr("http://127.0.0.1:8788/callback").as_deref(),
            Some("127.0.0.1:8788")
        );
        assert_eq!(
            addr("http://localhost:9000/callback").as_deref(),
            Some("127.0.0.1:9000")
        );
        assert_eq!(
            addr("http://[::1]:8788/callback").as_deref(),
            Some("[::1]:8788")
        );
    }

    #[test]
    fn rejects_non_loopback_redirects() {
        assert!(addr("https://127.0.0.1:8788/callback").is_none());
        assert!(addr("http://example.com/callback").is_none());
        assert!(addr("http://192.168.0.10:8788/callback").is_none());
    }
}
