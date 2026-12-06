use super::{random_string, Auth, DEVICE_GRANT};
use crate::store::StoredTokens;
use reqwest::StatusCode;
use serde::Deserialize;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;
use url::Url;

const DEFAULT_EXPIRES_IN: u64 = 300;
const DEFAULT_INTERVAL: u64 = 5;
const ERROR_LABEL_LIMIT: usize = 64;
const CHALLENGE_URI_ERROR: &str = "URL de verificação do desafio não é https válida";

#[derive(Clone, Copy, Debug)]
pub(super) struct Polling {
    pub(super) min_interval: Duration,
    pub(super) slow_down_step: Duration,
}

impl Polling {
    pub(super) fn production() -> Self {
        Self {
            min_interval: Duration::from_secs(1),
            slow_down_step: Duration::from_secs(5),
        }
    }
}

#[derive(Deserialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LoginFlow {
    Device,
    External,
}

impl LoginFlow {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::External => "external",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "device" => Some(Self::Device),
            "external" => Some(Self::External),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginChallenge {
    pub login_id: String,
    pub flow: LoginFlow,
    pub user_code: Option<String>,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    #[error("login expirou")]
    Expired,
    #[error("autorização negada")]
    Denied,
    #[error("login cancelado")]
    Cancelled,
    #[error("falha de rede: {0}")]
    Network(String),
    #[error("falha interna: {0}")]
    Internal(String),
}

impl LoginError {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Denied => "denied",
            Self::Cancelled => "cancelled",
            Self::Network(_) => "network",
            Self::Internal(_) => "internal",
        }
    }
}

#[derive(Clone)]
pub struct LoginCancel {
    signal: Arc<watch::Sender<bool>>,
}

impl Default for LoginCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginCancel {
    pub fn new() -> Self {
        Self {
            signal: Arc::new(watch::channel(false).0),
        }
    }

    pub fn cancel(&self) {
        self.signal.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.signal.borrow()
    }

    async fn cancelled(&self) {
        let mut receiver = self.signal.subscribe();
        let _ = receiver.wait_for(|cancelled| *cancelled).await;
    }
}

pub struct DeviceLogin {
    auth: Auth,
    challenge: LoginChallenge,
    device_code: String,
    deadline: Instant,
}

impl fmt::Debug for DeviceLogin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeviceLogin")
            .field("challenge", &self.challenge)
            .finish_non_exhaustive()
    }
}

enum PollOutcome {
    Tokens(StoredTokens),
    Pending,
    SlowDown,
}

impl Auth {
    pub async fn start_device_login(&self) -> Result<DeviceLogin, LoginError> {
        // Inicio do device flow e publico: client device (nao o PKCE), sem secret.
        let (device_client_id, _) = self.config.device_client();
        let mut form = vec![("client_id", device_client_id)];
        if !self.config.scopes.is_empty() {
            form.push(("scope", self.config.scopes.clone()));
        }
        let request = self.http.post(&self.endpoints.device);
        let response = request.form(&form).send().await.map_err(network_error)?;
        let status = response.status();
        let body = response.text().await.map_err(network_error)?;
        if !status.is_success() {
            return Err(start_error(status, &body));
        }
        let device: DeviceAuthorization = serde_json::from_str(&body).map_err(|_| {
            LoginError::Internal("resposta de device authorization ilegível".to_string())
        })?;
        ensure_challenge_url(&device.verification_uri)?;
        if let Some(complete) = &device.verification_uri_complete {
            ensure_challenge_url(complete)?;
        }

        let expires_in = device.expires_in.unwrap_or(DEFAULT_EXPIRES_IN);
        let challenge = LoginChallenge {
            login_id: random_string(22),
            flow: LoginFlow::Device,
            user_code: Some(device.user_code),
            verification_uri: device.verification_uri,
            verification_uri_complete: device.verification_uri_complete,
            expires_in,
            interval: device.interval.unwrap_or(DEFAULT_INTERVAL),
        };
        Ok(DeviceLogin {
            auth: self.clone(),
            challenge,
            device_code: device.device_code,
            deadline: Instant::now() + Duration::from_secs(expires_in),
        })
    }
}

impl DeviceLogin {
    pub fn challenge(&self) -> &LoginChallenge {
        &self.challenge
    }

    pub async fn complete(self, cancel: &LoginCancel) -> Result<StoredTokens, LoginError> {
        let auth = self.auth.clone();
        let tokens = self.poll(cancel).await?;
        auth.accept_tokens(tokens)
            .map_err(|error| LoginError::Internal(error.to_string()))
    }

    pub(super) fn deadline(&self) -> Instant {
        self.deadline
    }

    pub(super) async fn poll(self, cancel: &LoginCancel) -> Result<StoredTokens, LoginError> {
        let polling = self.auth.polling;
        let mut interval = Duration::from_secs(self.challenge.interval).max(polling.min_interval);
        loop {
            if Instant::now() >= self.deadline {
                return Err(LoginError::Expired);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LoginError::Cancelled),
                _ = tokio::time::sleep(interval) => {}
            }
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LoginError::Cancelled),
                outcome = self.poll_once() => outcome?,
            };
            match outcome {
                PollOutcome::Tokens(tokens) => return Ok(tokens),
                PollOutcome::Pending => {}
                PollOutcome::SlowDown => interval += polling.slow_down_step,
            }
        }
    }

    async fn poll_once(&self) -> Result<PollOutcome, LoginError> {
        // Poll do device flow: mesmo client device do inicio, secret como
        // campo do form (nunca Basic), com scope. Como no TidalGPUI.
        let (device_client_id, device_secret) = self.auth.config.device_client();
        let mut form = vec![
            ("grant_type", DEVICE_GRANT.to_string()),
            ("device_code", self.device_code.clone()),
            ("client_id", device_client_id),
        ];
        if !self.auth.config.scopes.is_empty() {
            form.push(("scope", self.auth.config.scopes.clone()));
        }
        if let Some(secret) = device_secret {
            form.push(("client_secret", secret));
        }
        let request = self.auth.http.post(&self.auth.endpoints.token);
        let response = request.form(&form).send().await.map_err(network_error)?;
        let status = response.status();
        let body = response.text().await.map_err(network_error)?;
        self.classify(status, &body)
    }

    fn classify(&self, status: StatusCode, body: &str) -> Result<PollOutcome, LoginError> {
        if status.is_success() {
            let (device_client_id, _) = self.auth.config.device_client();
            return self
                .auth
                .parse_token_text(body)
                .map(|mut tokens| {
                    tokens.client_id = device_client_id;
                    tokens.client_unique_key = None;
                    PollOutcome::Tokens(tokens)
                })
                .map_err(|_| LoginError::Internal("resposta de token ilegível".to_string()));
        }
        match oauth_error(body) {
            Some("authorization_pending") => Ok(PollOutcome::Pending),
            Some("slow_down") => Ok(PollOutcome::SlowDown),
            Some("expired_token") => Err(LoginError::Expired),
            Some("access_denied") => Err(LoginError::Denied),
            _ if is_transient(status) => Err(LoginError::Network(format!("device token {status}"))),
            _ => Err(LoginError::Internal(format!("device token {status}"))),
        }
    }
}

fn oauth_error(body: &str) -> Option<&'static str> {
    [
        "authorization_pending",
        "slow_down",
        "expired_token",
        "access_denied",
    ]
    .into_iter()
    .find(|code| body.contains(code))
}

fn is_transient(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn ensure_challenge_url(value: &str) -> Result<(), LoginError> {
    let uri =
        Url::parse(value).map_err(|_| LoginError::Internal(CHALLENGE_URI_ERROR.to_string()))?;
    if uri.scheme() != "https" || uri.host_str().is_none() || uri.host_str() == Some("") {
        return Err(LoginError::Internal(CHALLENGE_URI_ERROR.to_string()));
    }
    Ok(())
}

fn network_error(error: reqwest::Error) -> LoginError {
    LoginError::Network(error.without_url().to_string())
}

fn start_error(status: StatusCode, body: &str) -> LoginError {
    let label = error_label(body)
        .map(|label| format!(": {label}"))
        .unwrap_or_default();
    let message = format!("device authorization {status}{label}");
    if is_transient(status) {
        LoginError::Network(message)
    } else {
        LoginError::Internal(message)
    }
}

fn error_label(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let label = value.get("error")?.as_str()?;
    Some(label.chars().take(ERROR_LABEL_LIMIT).collect())
}
