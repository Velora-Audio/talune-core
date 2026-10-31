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
use serde::Deserialize;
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

pub trait TokenSource: Send + Sync {
    fn access_token(&self) -> String;
    fn refresh(&self) -> Pin<Box<dyn Future<Output = Result<String>> + Send + '_>>;
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceAuthorization {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    interval: Option<u64>,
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

#[derive(Clone)]
pub struct Auth {
    http: reqwest::Client,
    config: Config,
    store: Arc<dyn SecretStore>,
    session: Arc<RwLock<Option<StoredTokens>>>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    endpoints: Endpoints,
    token_path: Option<PathBuf>,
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

    pub fn config(&self) -> &Config {
        &self.config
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
            if let Some(key) = &self.config.client_unique_key {
                q.append_pair("client_unique_key", key);
            }
            if !self.config.scopes.is_empty() {
                q.append_pair("scope", &self.config.scopes);
            }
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

        let tokens = self.exchange_code(&code, &verifier).await?;
        self.accept_tokens(tokens)
    }

    async fn exchange_code(&self, code: &str, verifier: &str) -> Result<StoredTokens> {
        self.exchange_code_with(code, verifier, &self.config.redirect_uri.clone())
            .await
    }

    async fn exchange_code_with(
        &self,
        code: &str,
        verifier: &str,
        redirect: &str,
    ) -> Result<StoredTokens> {
        let mut form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", redirect.to_string()),
            ("code_verifier", verifier.to_string()),
        ];
        if let Some(key) = &self.config.client_unique_key {
            form.push(("client_unique_key", key.clone()));
        }
        self.post_token(form).await.context("token exchange")
    }

    async fn post_token(&self, mut form: Vec<(&'static str, String)>) -> Result<StoredTokens> {
        let mut request = self.http.post(&self.endpoints.token);
        match &self.config.client_secret {
            Some(secret) => {
                request = request.basic_auth(&self.config.client_id, Some(secret));
            }
            None => {
                form.push(("client_id", self.config.client_id.clone()));
            }
        }
        let response = request.form(&form).send().await.context("token endpoint")?;
        self.parse_token_response(response).await
    }

    pub async fn login_external(&self, redirect: &str) -> Result<StoredTokens> {
        let verifier = random_string(64);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = random_string(24);

        let mut authorize = Url::parse(&self.endpoints.auth)?;
        {
            let mut q = authorize.query_pairs_mut();
            q.append_pair("response_type", "code");
            q.append_pair("client_id", &self.config.client_id);
            q.append_pair("redirect_uri", redirect);
            q.append_pair("code_challenge_method", "S256");
            q.append_pair("code_challenge", &challenge);
            q.append_pair("state", &state);
            if !self.config.scopes.is_empty() {
                q.append_pair("scope", &self.config.scopes);
            }
        }

        println!("Abra a URL, autorize e cole aqui a URL final do navegador:");
        println!("{authorize}");
        let _ = webbrowser::open(authorize.as_str());

        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("ler URL de retorno")?;
        self.finish_external_login(redirect, &verifier, &state, line.trim())
            .await
    }

    async fn finish_external_login(
        &self,
        redirect: &str,
        verifier: &str,
        expected_state: &str,
        callback_url: &str,
    ) -> Result<StoredTokens> {
        let line = callback_url.trim();
        if line.is_empty() {
            return Err(anyhow!("URL de retorno vazia"));
        }
        let callback = Url::parse(line).context("URL de retorno inválida")?;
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
        if let Some(error) = error {
            return Err(anyhow!("autorização recusada: {error}"));
        }
        if returned_state.as_deref() != Some(expected_state) {
            return Err(anyhow!("state inválido"));
        }
        let code = code.ok_or_else(|| anyhow!("URL sem code"))?;
        let tokens = self
            .exchange_code_with(code.as_str(), verifier, redirect)
            .await?;
        self.accept_tokens(tokens)
    }

    pub async fn login_device(&self) -> Result<StoredTokens> {
        let mut form = vec![("client_id", self.config.client_id.clone())];
        if !self.config.scopes.is_empty() {
            form.push(("scope", self.config.scopes.clone()));
        }
        let mut request = self.http.post(&self.endpoints.device);
        if let Some(secret) = &self.config.client_secret {
            request = request.basic_auth(&self.config.client_id, Some(secret));
        }
        let response = request
            .form(&form)
            .send()
            .await
            .context("device authorization")?;
        let status = response.status();
        let text = response.text().await.context("ler device authorization")?;
        if !status.is_success() {
            return Err(anyhow!("device authorization {status}: {text}"));
        }
        let device: DeviceAuthorization =
            serde_json::from_str(&text).context("parse device authorization")?;

        println!(
            "Autorize em {} com o código {}",
            device.verification_uri, device.user_code
        );
        if let Some(complete) = &device.verification_uri_complete {
            println!("Ou abra direto: {complete}");
            let _ = webbrowser::open(complete);
        } else {
            let _ = webbrowser::open(&device.verification_uri);
        }

        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(device.expires_in.unwrap_or(300));
        let mut interval = Duration::from_secs(device.interval.unwrap_or(5));
        loop {
            if tokio::time::Instant::now() >= deadline {
                return Err(anyhow!("device code expirou"));
            }
            tokio::time::sleep(interval).await;
            let mut form = vec![
                ("grant_type", DEVICE_GRANT.to_string()),
                ("device_code", device.device_code.clone()),
            ];
            let mut request = self.http.post(&self.endpoints.token);
            match &self.config.client_secret {
                Some(secret) => {
                    request = request.basic_auth(&self.config.client_id, Some(secret));
                }
                None => form.push(("client_id", self.config.client_id.clone())),
            }
            let response = request.form(&form).send().await.context("device token")?;
            let status = response.status();
            let body = response.text().await.context("ler device token")?;
            if status.is_success() {
                let tokens = self.parse_token_text(&body)?;
                return self.accept_tokens(tokens);
            }
            if body.contains("authorization_pending") {
                continue;
            }
            if body.contains("slow_down") {
                interval += Duration::from_secs(5);
                continue;
            }
            return Err(anyhow!("device token {status}: {body}"));
        }
    }

    fn parse_token_text(&self, text: &str) -> Result<StoredTokens> {
        let parsed: TokenResponse = serde_json::from_str(text).context("parse token response")?;
        Ok(self.tokens_from_response(parsed))
    }

    fn tokens_from_response(&self, parsed: TokenResponse) -> StoredTokens {
        let expires_in = parsed.expires_in.unwrap_or(3600);
        StoredTokens {
            access_token: parsed.access_token,
            refresh_token: parsed.refresh_token,
            expires_at: now_secs() + expires_in,
            token_type: parsed.token_type.unwrap_or_else(|| "Bearer".to_string()),
            scope: parsed.scope,
            client_id: self.config.client_id.clone(),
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
        let refresh_token = tokens
            .refresh_token
            .as_ref()
            .ok_or_else(|| anyhow!("sem refresh token; faça login"))?;
        let mut form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_token.clone()),
        ];
        if let Some(key) = &self.config.client_unique_key {
            form.push(("client_unique_key", key.clone()));
        }
        let mut refreshed = self.post_token(form).await.context("refresh token")?;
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

    async fn parse_token_response(&self, response: reqwest::Response) -> Result<StoredTokens> {
        let status = response.status();
        let text = response.text().await.context("ler token response")?;
        if !status.is_success() {
            return Err(anyhow!("token endpoint {status}: {text}"));
        }
        let parsed: TokenResponse = serde_json::from_str(&text).context("parse token response")?;
        Ok(self.tokens_from_response(parsed))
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
                self.set_session(Some(tokens.clone()));
                Ok(tokens)
            }
            Some(tokens) if tokens.refresh_token.is_some() => self.refresh_locked(&tokens).await,
            Some(_) => Err(anyhow!("token expirado; faça login novamente")),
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
        }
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

        let tokens = auth
            .finish_external_login(
                "http://127.0.0.1:8788/callback",
                "verifier",
                "state",
                "http://localhost/callback?code=code&state=state",
            )
            .await
            .expect("login");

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

        let error = auth
            .finish_external_login(
                "http://127.0.0.1:8788/callback",
                "verifier",
                "expected",
                "http://localhost/callback?code=code&state=wrong",
            )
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
