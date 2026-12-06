use std::fmt;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use reqwest::StatusCode;
use sha2::{Digest, Sha256};
use tokio::time::Instant;
use url::Url;

use super::device::{LoginChallenge, LoginError, LoginFlow};
use super::{new_client_unique_key, random_string, Auth, TokenEndpointError};
use crate::store::StoredTokens;

const EXPIRES_IN: u64 = 300;

pub struct ExternalLogin {
    auth: Auth,
    challenge: LoginChallenge,
    redirect: String,
    verifier: String,
    state: String,
    client_unique_key: String,
    deadline: Instant,
}

impl fmt::Debug for ExternalLogin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExternalLogin")
            .field("challenge", &self.challenge)
            .finish_non_exhaustive()
    }
}

impl Auth {
    pub async fn start_external_login(&self, redirect: &str) -> Result<ExternalLogin, LoginError> {
        let redirect_url = Url::parse(redirect)
            .map_err(|_| LoginError::Internal("redirect URI inválido".into()))?;
        if !redirect_url.has_host() {
            return Err(LoginError::Internal("redirect URI inválido".into()));
        }
        let verifier = random_string(64);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = random_string(24);
        // PKCE como no TidalGPUI: client_unique_key por login, appMode
        // android, sem scope na authorize (scope vai na troca do token).
        let client_unique_key = new_client_unique_key();

        let mut authorize = Url::parse(&self.endpoints.auth)
            .map_err(|_| LoginError::Internal("endpoint de autorização inválido".into()))?;
        {
            let mut query = authorize.query_pairs_mut();
            query.append_pair("response_type", "code");
            query.append_pair("client_id", &self.config.client_id);
            query.append_pair("redirect_uri", redirect);
            query.append_pair("lang", "EN");
            query.append_pair("appMode", "android");
            query.append_pair("client_unique_key", &client_unique_key);
            query.append_pair("code_challenge_method", "S256");
            query.append_pair("code_challenge", &challenge);
            query.append_pair("restrict_signup", "true");
            query.append_pair("state", &state);
        }

        let challenge = LoginChallenge {
            login_id: random_string(22),
            flow: LoginFlow::External,
            user_code: None,
            verification_uri: authorize.to_string(),
            verification_uri_complete: None,
            expires_in: EXPIRES_IN,
            interval: 0,
        };
        Ok(ExternalLogin {
            auth: self.clone(),
            challenge,
            redirect: redirect.to_string(),
            verifier,
            state,
            client_unique_key,
            deadline: Instant::now() + Duration::from_secs(EXPIRES_IN),
        })
    }
}

impl ExternalLogin {
    pub fn challenge(&self) -> &LoginChallenge {
        &self.challenge
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub async fn finish(self, callback_url: &str) -> Result<StoredTokens, LoginError> {
        if self.deadline <= Instant::now() {
            return Err(LoginError::Expired);
        }
        let code = match parse_callback(callback_url, &self.state)? {
            Callback::Code(code) => code,
            Callback::Error(error) => return Err(error),
        };
        self.auth
            .exchange_code_with(
                &code,
                &self.verifier,
                &self.redirect,
                Some(&self.client_unique_key),
            )
            .await
            .map_err(exchange_error)
    }
}

#[derive(Debug)]
enum Callback {
    Code(String),
    Error(LoginError),
}

fn parse_callback(callback_url: &str, expected_state: &str) -> Result<Callback, LoginError> {
    let line = callback_url.trim();
    if line.is_empty() {
        return Err(LoginError::Internal("URL de retorno vazia".into()));
    }
    let callback =
        Url::parse(line).map_err(|_| LoginError::Internal("URL de retorno inválida".into()))?;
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
    if returned_state.as_deref() != Some(expected_state) {
        return Err(LoginError::Internal("state inválido".into()));
    }
    if let Some(error) = error {
        return Ok(Callback::Error(redirect_error(&error)));
    }
    match code {
        Some(code) if !code.is_empty() => Ok(Callback::Code(code)),
        _ => Err(LoginError::Internal("URL sem code".into())),
    }
}

fn redirect_error(error: &str) -> LoginError {
    if error.contains("expired") {
        LoginError::Expired
    } else {
        LoginError::Denied
    }
}

fn exchange_error(error: anyhow::Error) -> LoginError {
    if let Some(token) = error.downcast_ref::<TokenEndpointError>() {
        if token.status == StatusCode::BAD_REQUEST && token.body.contains("invalid_grant") {
            return LoginError::Expired;
        }
        let message = format!("token {}", token.status);
        return if is_transient(token.status) {
            LoginError::Network(message)
        } else {
            LoginError::Internal(message)
        };
    }
    if error.downcast_ref::<reqwest::Error>().is_some() {
        return LoginError::Network("token endpoint".into());
    }
    LoginError::Internal(error.to_string())
}

fn is_transient(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_valid_callback() {
        let callback = parse_callback("https://127.0.0.1:8788/callback?code=abc&state=xyz", "xyz")
            .expect("callback");
        assert!(matches!(callback, Callback::Code(code) if code == "abc"));
    }

    #[test]
    fn rejects_empty_and_malformed_callbacks() {
        assert_eq!(
            parse_callback("  ", "xyz").unwrap_err(),
            LoginError::Internal("URL de retorno vazia".into())
        );
        assert_eq!(
            parse_callback("not a url", "xyz").unwrap_err(),
            LoginError::Internal("URL de retorno inválida".into())
        );
    }

    #[test]
    fn rejects_a_wrong_state_before_the_error() {
        assert_eq!(
            parse_callback(
                "https://127.0.0.1/callback?error=access_denied&state=wrong",
                "xyz"
            )
            .unwrap_err(),
            LoginError::Internal("state inválido".into())
        );
    }

    #[test]
    fn rejects_a_callback_without_code() {
        assert_eq!(
            parse_callback("https://127.0.0.1/callback?state=xyz", "xyz").unwrap_err(),
            LoginError::Internal("URL sem code".into())
        );
        assert_eq!(
            parse_callback("https://127.0.0.1/callback?code=&state=xyz", "xyz").unwrap_err(),
            LoginError::Internal("URL sem code".into())
        );
    }

    #[test]
    fn maps_denied_and_expired_redirects() {
        assert_eq!(redirect_error("access_denied"), LoginError::Denied);
        assert_eq!(redirect_error("expired_token"), LoginError::Expired);
    }

    #[test]
    fn external_login_debug_hides_the_verifier() {
        let login = ExternalLogin {
            auth: Auth::new(
                crate::config::Config {
                    client_id: "client".into(),
                    client_secret: None,
                    redirect_uri: "https://127.0.0.1:8788/callback".into(),
                    scopes: "r_usr".into(),
                    country: "BR".into(),
                    client_unique_key: None,
                },
                std::sync::Arc::new(crate::secret::memory::MemoryStore::new()),
            ),
            challenge: LoginChallenge {
                login_id: "login-1".into(),
                flow: LoginFlow::External,
                user_code: None,
                verification_uri: "https://login.example/authorize".into(),
                verification_uri_complete: None,
                expires_in: EXPIRES_IN,
                interval: 0,
            },
            redirect: "https://127.0.0.1:8788/callback".into(),
            verifier: "secret-verifier".into(),
            state: "secret-state".into(),
            client_unique_key: "0123456789abcdef".to_string(),
            deadline: Instant::now() + Duration::from_secs(EXPIRES_IN),
        };
        let debug = format!("{login:?}");
        assert!(!debug.contains("secret-verifier"));
        assert!(!debug.contains("secret-state"));
        assert!(debug.contains("login-1"));
    }
}
