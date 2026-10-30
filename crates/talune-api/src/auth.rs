use crate::config::Config;
use crate::store::{load_tokens, now_secs, save_tokens, StoredTokens, TokenResponse};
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
use std::pin::Pin;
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

#[derive(Clone)]
pub struct Auth {
    http: reqwest::Client,
    config: Config,
}

impl Auth {
    pub fn new(config: Config) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http, config }
    }

    pub fn config(&self) -> &Config {
        &self.config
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

        let mut authorize = Url::parse(AUTH_URL)?;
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
        save_tokens(&tokens)?;
        Ok(tokens)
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
        let mut request = self.http.post(TOKEN_URL);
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

        let mut authorize = Url::parse(AUTH_URL)?;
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
        let line = line.trim();
        if line.is_empty() {
            return Err(anyhow!("URL de retorno vazia"));
        }
        let callback = Url::parse(line).context("URL de retorno inválida")?;
        let mut code = None;
        let mut returned_state = None;
        for (key, value) in callback.query_pairs() {
            match key.as_ref() {
                "code" => code = Some(value.to_string()),
                "state" => returned_state = Some(value.to_string()),
                _ => {}
            }
        }
        if returned_state.as_deref() != Some(state.as_str()) {
            return Err(anyhow!("state inválido"));
        }
        let code = code.ok_or_else(|| anyhow!("URL sem code"))?;
        let tokens = self
            .exchange_code_with(code.as_str(), &verifier, redirect)
            .await?;
        save_tokens(&tokens)?;
        Ok(tokens)
    }

    pub async fn login_device(&self) -> Result<StoredTokens> {
        let mut form = vec![("client_id", self.config.client_id.clone())];
        if !self.config.scopes.is_empty() {
            form.push(("scope", self.config.scopes.clone()));
        }
        let mut request = self.http.post(DEVICE_URL);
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
            let mut request = self.http.post(TOKEN_URL);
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
                save_tokens(&tokens)?;
                return Ok(tokens);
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
        let expires_in = parsed.expires_in.unwrap_or(3600);
        Ok(StoredTokens {
            access_token: parsed.access_token,
            refresh_token: parsed.refresh_token,
            expires_at: now_secs() + expires_in,
            token_type: parsed.token_type.unwrap_or_else(|| "Bearer".to_string()),
            scope: parsed.scope,
            client_id: self.config.client_id.clone(),
        })
    }

    pub async fn refresh(&self, tokens: &StoredTokens) -> Result<StoredTokens> {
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
        save_tokens(&refreshed)?;
        Ok(refreshed)
    }

    pub async fn client_credentials(&self) -> Result<StoredTokens> {
        self.post_token(vec![("grant_type", "client_credentials".to_string())])
            .await
            .context("client credentials")
    }

    pub async fn logout(&self, tokens: &StoredTokens) -> Result<()> {
        let _ = self
            .http
            .post(format!("{API_BASE}/logout"))
            .header("Authorization", format!("Bearer {}", tokens.access_token))
            .send()
            .await;
        crate::store::clear_tokens()
    }

    async fn parse_token_response(&self, response: reqwest::Response) -> Result<StoredTokens> {
        let status = response.status();
        let text = response.text().await.context("ler token response")?;
        if !status.is_success() {
            return Err(anyhow!("token endpoint {status}: {text}"));
        }
        let parsed: TokenResponse = serde_json::from_str(&text).context("parse token response")?;
        let expires_in = parsed.expires_in.unwrap_or(3600);
        Ok(StoredTokens {
            access_token: parsed.access_token,
            refresh_token: parsed.refresh_token,
            expires_at: now_secs() + expires_in,
            token_type: parsed.token_type.unwrap_or_else(|| "Bearer".to_string()),
            scope: parsed.scope,
            client_id: self.config.client_id.clone(),
        })
    }

    pub async fn valid_tokens(&self) -> Result<StoredTokens> {
        match load_tokens()? {
            Some(tokens) if !tokens.is_expired() => Ok(tokens),
            Some(tokens) if tokens.refresh_token.is_some() => self.refresh(&tokens).await,
            Some(_) => Err(anyhow!("token expirado; faça login novamente")),
            None => Err(anyhow!(
                "sem sessão; rode `login` (client_credentials não serve para playback)"
            )),
        }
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
    use super::loopback_addr;
    use url::Url;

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
