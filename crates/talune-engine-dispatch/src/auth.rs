use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Value};
use talune_api::{LoginChallenge, LoginError, LoginEvent, LoginFlow, LoginManager, LoginStatus};
use talune_protocol::payloads::{
    AuthChallenge, AuthChanged, AuthCompleteParams, AuthLoginParams, AuthState,
};
use talune_protocol::{auth_states, error_codes, events, methods, Event, ProtocolError};

pub type LoginFuture<'a> =
    Pin<Box<dyn Future<Output = Result<LoginChallenge, LoginError>> + Send + 'a>>;
pub type CompleteFuture<'a> = Pin<Box<dyn Future<Output = Result<(), LoginError>> + Send + 'a>>;
pub type LogoutFuture<'a> = Pin<Box<dyn Future<Output = Result<(), LoginError>> + Send + 'a>>;

pub trait AuthApi: Send + Sync {
    fn status(&self) -> LoginStatus;
    fn login<'a>(&'a self, flow: LoginFlow) -> LoginFuture<'a>;
    fn complete_external<'a>(
        &'a self,
        login_id: &'a str,
        callback_url: &'a str,
    ) -> CompleteFuture<'a>;
    fn logout<'a>(&'a self) -> LogoutFuture<'a>;
}

impl AuthApi for LoginManager {
    fn status(&self) -> LoginStatus {
        LoginManager::status(self)
    }

    fn login<'a>(&'a self, flow: LoginFlow) -> LoginFuture<'a> {
        Box::pin(async move { LoginManager::login(self, flow).await })
    }

    fn complete_external<'a>(
        &'a self,
        login_id: &'a str,
        callback_url: &'a str,
    ) -> CompleteFuture<'a> {
        Box::pin(async move { LoginManager::complete_external(self, login_id, callback_url).await })
    }

    fn logout<'a>(&'a self) -> LogoutFuture<'a> {
        Box::pin(async move { LoginManager::logout(self).await })
    }
}

pub fn state(api: &dyn AuthApi, country: &str) -> AuthState {
    state_of(&api.status(), country)
}

pub async fn dispatch(
    api: &dyn AuthApi,
    method: &str,
    params: &Value,
    country: &str,
) -> Result<Value, ProtocolError> {
    match method {
        methods::AUTH_STATUS => to_json(state(api, country)),
        methods::AUTH_LOGIN => {
            let params = login_params(params)?;
            let flow = LoginFlow::parse(params.flow()).ok_or_else(|| {
                ProtocolError::new(
                    error_codes::UNSUPPORTED_CAPABILITY,
                    format!("fluxo não suportado: {}", params.flow()),
                )
            })?;
            let challenge = api.login(flow).await.map_err(failure)?;
            to_json(challenge_of(challenge)?)
        }
        methods::AUTH_COMPLETE => {
            let params = complete_params(params)?;
            if params.login_id.trim().is_empty() || params.callback_url.trim().is_empty() {
                return Err(ProtocolError::new(
                    error_codes::INVALID_REQUEST,
                    "params de auth.complete inválido",
                ));
            }
            api.complete_external(&params.login_id, &params.callback_url)
                .await
                .map_err(failure)?;
            to_json(state(api, country))
        }
        methods::AUTH_LOGOUT => {
            api.logout().await.map_err(failure)?;
            Ok(json!({}))
        }
        other => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {other}"),
        )),
    }
}

#[allow(dead_code)]
pub fn changed(
    event: LoginEvent,
    status: &LoginStatus,
    country: &str,
) -> Result<Event, ProtocolError> {
    let payload = match event {
        LoginEvent::Pending { login_id } => AuthChanged {
            state: auth_states::PENDING.to_owned(),
            login_id: Some(login_id),
            reason: None,
            auth: None,
        },
        LoginEvent::LoggedIn => AuthChanged {
            state: auth_states::LOGGED_IN.to_owned(),
            login_id: None,
            reason: None,
            auth: Some(state_of(status, country)),
        },
        LoginEvent::LoggedOut => AuthChanged {
            state: auth_states::LOGGED_OUT.to_owned(),
            login_id: None,
            reason: None,
            auth: Some(state_of(status, country)),
        },
        LoginEvent::Failed { login_id, error } => AuthChanged {
            state: auth_states::FAILED.to_owned(),
            login_id: Some(login_id),
            reason: Some(error.reason().to_owned()),
            auth: None,
        },
    };
    Event::with_payload(events::AUTH_CHANGED, &payload)
}

#[allow(dead_code)]
pub fn current(status: &LoginStatus, country: &str) -> Result<Event, ProtocolError> {
    let payload = match &status.pending {
        Some(pending) => AuthChanged {
            state: auth_states::PENDING.to_owned(),
            login_id: Some(pending.login_id.clone()),
            reason: None,
            auth: None,
        },
        None if status.logged_in => AuthChanged {
            state: auth_states::LOGGED_IN.to_owned(),
            login_id: None,
            reason: None,
            auth: Some(state_of(status, country)),
        },
        None => AuthChanged {
            state: auth_states::LOGGED_OUT.to_owned(),
            login_id: None,
            reason: None,
            auth: Some(state_of(status, country)),
        },
    };
    Event::with_payload(events::AUTH_CHANGED, &payload)
}

fn state_of(status: &LoginStatus, country: &str) -> AuthState {
    AuthState {
        logged_in: status.logged_in,
        tier: None,
        expires_at: None,
        country: status.logged_in.then(|| country.to_owned()),
        pending: status.pending.is_some().then_some(true),
        profile: None,
    }
}

fn challenge_of(challenge: LoginChallenge) -> Result<AuthChallenge, ProtocolError> {
    let external = challenge.flow == LoginFlow::External;
    let user_code = match challenge.user_code {
        Some(code) => code,
        None if external => String::new(),
        None => {
            return Err(ProtocolError::new(
                error_codes::INTERNAL,
                "desafio de device flow sem código",
            ));
        }
    };
    Ok(AuthChallenge {
        login_id: challenge.login_id,
        flow: challenge.flow.as_str().to_owned(),
        user_code,
        verification_uri: challenge.verification_uri,
        verification_uri_complete: challenge.verification_uri_complete,
        expires_in: challenge.expires_in,
        interval: challenge.interval,
    })
}

fn login_params(params: &Value) -> Result<AuthLoginParams, ProtocolError> {
    if params.is_null() {
        return Ok(AuthLoginParams::default());
    }
    serde_json::from_value(params.clone()).map_err(|_| {
        ProtocolError::new(
            error_codes::INVALID_REQUEST,
            "params de auth.login inválido",
        )
    })
}

fn complete_params(params: &Value) -> Result<AuthCompleteParams, ProtocolError> {
    if params.is_null() {
        return Err(ProtocolError::new(
            error_codes::INVALID_REQUEST,
            "params de auth.complete inválido",
        ));
    }
    serde_json::from_value(params.clone()).map_err(|_| {
        ProtocolError::new(
            error_codes::INVALID_REQUEST,
            "params de auth.complete inválido",
        )
    })
}

pub fn failure(error: LoginError) -> ProtocolError {
    let protocol = ProtocolError::new(error_codes::INTERNAL, error.to_string());
    if matches!(error, LoginError::Network(_)) {
        protocol.retryable()
    } else {
        protocol
    }
}

fn to_json(value: impl serde::Serialize) -> Result<Value, ProtocolError> {
    serde_json::to_value(value)
        .map_err(|error| ProtocolError::new(error_codes::INTERNAL, error.to_string()).retryable())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use talune_protocol::auth_failures;

    struct FakeAuth {
        status: Mutex<LoginStatus>,
        challenge: LoginChallenge,
        login_error: Option<LoginError>,
        complete_error: Option<LoginError>,
        logout_error: Option<LoginError>,
        logins: Mutex<Vec<String>>,
        completions: Mutex<Vec<String>>,
        logouts: AtomicUsize,
    }

    impl FakeAuth {
        fn new() -> Self {
            Self {
                status: Mutex::new(LoginStatus {
                    logged_in: false,
                    pending: None,
                }),
                challenge: challenge(),
                login_error: None,
                complete_error: None,
                logout_error: None,
                logins: Mutex::new(Vec::new()),
                completions: Mutex::new(Vec::new()),
                logouts: AtomicUsize::new(0),
            }
        }

        fn failing(error: LoginError) -> Self {
            Self {
                login_error: Some(error),
                ..Self::new()
            }
        }

        fn complete_failing(error: LoginError) -> Self {
            Self {
                complete_error: Some(error),
                ..Self::new()
            }
        }

        fn logout_failing(error: LoginError) -> Self {
            Self {
                logout_error: Some(error),
                ..Self::new()
            }
        }
    }

    impl AuthApi for FakeAuth {
        fn status(&self) -> LoginStatus {
            self.status
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        }

        fn login<'a>(&'a self, flow: LoginFlow) -> LoginFuture<'a> {
            Box::pin(async move {
                self.logins
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(flow.as_str().to_owned());
                match &self.login_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(self.challenge.clone()),
                }
            })
        }

        fn complete_external<'a>(
            &'a self,
            login_id: &'a str,
            callback_url: &'a str,
        ) -> CompleteFuture<'a> {
            Box::pin(async move {
                self.completions
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(login_id.to_owned());
                if callback_url.trim().is_empty() {
                    return Err(LoginError::Internal("URL de retorno vazia".into()));
                }
                match &self.complete_error {
                    Some(error) => Err(error.clone()),
                    None => {
                        self.status
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .logged_in = true;
                        Ok(())
                    }
                }
            })
        }

        fn logout<'a>(&'a self) -> LogoutFuture<'a> {
            Box::pin(async move {
                self.logouts.fetch_add(1, Ordering::SeqCst);
                match &self.logout_error {
                    Some(error) => Err(error.clone()),
                    None => {
                        self.status
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .logged_in = false;
                        Ok(())
                    }
                }
            })
        }
    }

    fn external_challenge() -> LoginChallenge {
        LoginChallenge {
            login_id: "login-2".to_owned(),
            flow: LoginFlow::External,
            user_code: None,
            verification_uri: "https://login.example/authorize?response_type=code&code_challenge_method=S256&code_challenge=abc&state=xyz".to_owned(),
            verification_uri_complete: None,
            expires_in: 300,
            interval: 0,
        }
    }

    fn challenge() -> LoginChallenge {
        LoginChallenge {
            login_id: "login-1".to_owned(),
            flow: LoginFlow::Device,
            user_code: Some("ABCDE".to_owned()),
            verification_uri: "https://link.example/device".to_owned(),
            verification_uri_complete: Some("https://link.example/device/ABCDE".to_owned()),
            expires_in: 300,
            interval: 5,
        }
    }

    fn pending() -> LoginStatus {
        let mut challenge = challenge();
        challenge.user_code = Some("ABCDE".to_owned());
        LoginStatus {
            logged_in: false,
            pending: Some(challenge),
        }
    }

    #[tokio::test]
    async fn status_reports_the_manager_state() {
        let fake = FakeAuth::new();
        *fake
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = pending();
        let result = dispatch(&fake, methods::AUTH_STATUS, &json!({}), "BR")
            .await
            .expect("status");
        let state: AuthState = serde_json::from_value(result).expect("estado");
        assert!(!state.logged_in);
        assert_eq!(state.pending, Some(true));
        assert_eq!(state.country, None);

        *fake
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = LoginStatus {
            logged_in: true,
            pending: None,
        };
        let result = dispatch(&fake, methods::AUTH_STATUS, &Value::Null, "BR")
            .await
            .expect("status");
        let state: AuthState = serde_json::from_value(result).expect("estado");
        assert!(state.logged_in);
        assert_eq!(state.pending, None);
        assert_eq!(state.country.as_deref(), Some("BR"));
    }

    #[tokio::test]
    async fn login_defaults_to_device_and_returns_the_protocol_challenge() {
        let fake = FakeAuth::new();
        let result = dispatch(&fake, methods::AUTH_LOGIN, &Value::Null, "BR")
            .await
            .expect("login");
        let challenge: AuthChallenge = serde_json::from_value(result).expect("desafio");
        assert_eq!(challenge.login_id, "login-1");
        assert_eq!(challenge.flow, "device");
        assert_eq!(challenge.user_code, "ABCDE");
        assert_eq!(
            challenge.verification_uri_complete.as_deref(),
            Some("https://link.example/device/ABCDE")
        );
        assert_eq!(
            *fake
                .logins
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
            vec!["device"]
        );
    }

    #[tokio::test]
    async fn login_rejects_an_unknown_flow_before_the_core() {
        let fake = FakeAuth::new();
        let error = dispatch(
            &fake,
            methods::AUTH_LOGIN,
            &json!({"flow": "carrier_pigeon"}),
            "BR",
        )
        .await
        .expect_err("fluxo sem capability");
        assert_eq!(error.code, error_codes::UNSUPPORTED_CAPABILITY);
        assert!(fake
            .logins
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[tokio::test]
    async fn login_external_returns_the_pkce_challenge_without_a_user_code() {
        let mut fake = FakeAuth::new();
        fake.challenge = external_challenge();
        let result = dispatch(
            &fake,
            methods::AUTH_LOGIN,
            &json!({"flow": "external"}),
            "BR",
        )
        .await
        .expect("login");
        let challenge: AuthChallenge = serde_json::from_value(result).expect("desafio");
        assert_eq!(challenge.flow, "external");
        assert_eq!(challenge.user_code, "");
        assert_eq!(challenge.interval, 0);
        assert_eq!(challenge.expires_in, 300);
        assert!(challenge
            .verification_uri
            .contains("code_challenge_method=S256"));
        assert_eq!(
            *fake
                .logins
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
            vec!["external"]
        );
    }

    #[tokio::test]
    async fn complete_routes_login_id_and_callback_to_the_manager() {
        let fake = FakeAuth::new();
        let result = dispatch(
            &fake,
            methods::AUTH_COMPLETE,
            &json!({
                "login_id": "login-1",
                "callback_url": "https://127.0.0.1:8788/callback?code=x&state=y"
            }),
            "BR",
        )
        .await
        .expect("complete");
        let state: AuthState = serde_json::from_value(result).expect("estado");
        assert!(state.logged_in);
        assert_eq!(
            *fake
                .completions
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
            vec!["login-1"]
        );
    }

    #[tokio::test]
    async fn complete_rejects_missing_or_empty_params_before_the_manager() {
        let fake = FakeAuth::new();
        for params in [
            Value::Null,
            json!({"login_id": "login-1"}),
            json!({"callback_url": "https://127.0.0.1/callback?code=x"}),
            json!({"login_id": "", "callback_url": "https://127.0.0.1/callback?code=x"}),
            json!({"login_id": "login-1", "callback_url": "   "}),
        ] {
            let error = dispatch(&fake, methods::AUTH_COMPLETE, &params, "BR")
                .await
                .expect_err("params inválido");
            assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
        }
        assert!(fake
            .completions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[tokio::test]
    async fn complete_maps_manager_failures() {
        let network = dispatch(
            &FakeAuth::complete_failing(LoginError::Network("tempo esgotado".to_owned())),
            methods::AUTH_COMPLETE,
            &json!({
                "login_id": "login-1",
                "callback_url": "https://127.0.0.1:8788/callback?code=x&state=y"
            }),
            "BR",
        )
        .await
        .expect_err("rede");
        assert_eq!(network.code, error_codes::INTERNAL);
        assert!(network.retryable);
        assert!(!network.message.contains("code="));

        let state_error = dispatch(
            &FakeAuth::complete_failing(LoginError::Internal("state inválido".to_owned())),
            methods::AUTH_COMPLETE,
            &json!({
                "login_id": "login-1",
                "callback_url": "https://127.0.0.1:8788/callback?code=secret-code&state=y"
            }),
            "BR",
        )
        .await
        .expect_err("state");
        assert_eq!(state_error.code, error_codes::INTERNAL);
        assert!(!state_error.retryable);
        assert!(!state_error.message.contains("secret-code"));
    }

    #[tokio::test]
    async fn login_rejects_malformed_params() {
        let fake = FakeAuth::new();
        let error = dispatch(&fake, methods::AUTH_LOGIN, &json!({"flow": 5}), "BR")
            .await
            .expect_err("params inválido");
        assert_eq!(error.code, error_codes::INVALID_REQUEST);
        assert!(fake
            .logins
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[tokio::test]
    async fn login_maps_network_and_internal_failures() {
        let network = dispatch(
            &FakeAuth::failing(LoginError::Network("tempo esgotado".to_owned())),
            methods::AUTH_LOGIN,
            &json!({}),
            "BR",
        )
        .await
        .expect_err("rede");
        assert_eq!(network.code, error_codes::INTERNAL);
        assert!(network.retryable);
        assert!(!network.message.contains("token"));

        let internal = dispatch(
            &FakeAuth::failing(LoginError::Internal("device 503".to_owned())),
            methods::AUTH_LOGIN,
            &json!({}),
            "BR",
        )
        .await
        .expect_err("interno");
        assert_eq!(internal.code, error_codes::INTERNAL);
        assert!(!internal.retryable);
    }

    #[tokio::test]
    async fn logout_is_idempotent_and_maps_failures() {
        let fake = FakeAuth::new();
        let first = dispatch(&fake, methods::AUTH_LOGOUT, &json!({}), "BR")
            .await
            .expect("logout");
        let second = dispatch(&fake, methods::AUTH_LOGOUT, &Value::Null, "BR")
            .await
            .expect("logout de novo");
        assert_eq!(first, json!({}));
        assert_eq!(second, json!({}));
        assert_eq!(fake.logouts.load(Ordering::SeqCst), 2);

        let error = dispatch(
            &FakeAuth::logout_failing(LoginError::Internal("sem rede".to_owned())),
            methods::AUTH_LOGOUT,
            &json!({}),
            "BR",
        )
        .await
        .expect_err("falha");
        assert_eq!(error.code, error_codes::INTERNAL);
    }

    #[tokio::test]
    async fn unknown_method_is_unsupported() {
        let fake = FakeAuth::new();
        let error = dispatch(&fake, "auth.cancel", &json!({}), "BR")
            .await
            .expect_err("desconhecido");
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
    }

    #[tokio::test]
    async fn challenge_without_user_code_is_internal() {
        let mut fake = FakeAuth::new();
        fake.challenge.user_code = None;
        let error = dispatch(&fake, methods::AUTH_LOGIN, &json!({}), "BR")
            .await
            .expect_err("sem código");
        assert_eq!(error.code, error_codes::INTERNAL);
    }

    #[test]
    fn changed_maps_every_manager_event_once() {
        let logged_out = LoginStatus {
            logged_in: false,
            pending: None,
        };
        let pending_event = changed(
            LoginEvent::Pending {
                login_id: "login-1".to_owned(),
            },
            &logged_out,
            "BR",
        )
        .expect("pending");
        let payload: AuthChanged = pending_event.payload().expect("payload");
        assert_eq!(payload.state, auth_states::PENDING);
        assert_eq!(payload.login_id.as_deref(), Some("login-1"));
        assert_eq!(payload.reason, None);
        assert_eq!(payload.auth, None);

        let logged_in = LoginStatus {
            logged_in: true,
            pending: None,
        };
        let signed = changed(LoginEvent::LoggedIn, &logged_in, "BR").expect("logged_in");
        let payload: AuthChanged = signed.payload().expect("payload");
        assert_eq!(payload.state, auth_states::LOGGED_IN);
        assert_eq!(payload.login_id, None);
        assert!(payload.auth.expect("auth").logged_in);

        let signed_out = changed(LoginEvent::LoggedOut, &logged_out, "BR").expect("logged_out");
        let payload: AuthChanged = signed_out.payload().expect("payload");
        assert_eq!(payload.state, auth_states::LOGGED_OUT);
        assert!(!payload.auth.expect("auth").logged_in);

        let failed = changed(
            LoginEvent::Failed {
                login_id: "login-2".to_owned(),
                error: LoginError::Expired,
            },
            &logged_out,
            "BR",
        )
        .expect("failed");
        let payload: AuthChanged = failed.payload().expect("payload");
        assert_eq!(payload.state, auth_states::FAILED);
        assert_eq!(payload.login_id.as_deref(), Some("login-2"));
        assert_eq!(payload.reason.as_deref(), Some(auth_failures::EXPIRED));
        assert_eq!(payload.auth, None);
    }

    #[test]
    fn changed_reports_every_failure_reason() {
        let status = LoginStatus {
            logged_in: false,
            pending: None,
        };
        let cases = [
            (LoginError::Expired, auth_failures::EXPIRED),
            (LoginError::Denied, auth_failures::DENIED),
            (LoginError::Cancelled, auth_failures::CANCELLED),
            (
                LoginError::Network("rede".to_owned()),
                auth_failures::NETWORK,
            ),
            (
                LoginError::Internal("interno".to_owned()),
                auth_failures::INTERNAL,
            ),
        ];
        for (error, reason) in cases {
            let event = changed(
                LoginEvent::Failed {
                    login_id: "login-1".to_owned(),
                    error,
                },
                &status,
                "BR",
            )
            .expect("failed");
            let payload: AuthChanged = event.payload().expect("payload");
            assert_eq!(payload.reason.as_deref(), Some(reason));
        }
    }

    #[test]
    fn current_reconciles_the_state_after_a_gap() {
        let pending_event = current(&pending(), "BR").expect("pending");
        let payload: AuthChanged = pending_event.payload().expect("payload");
        assert_eq!(payload.state, auth_states::PENDING);
        assert_eq!(payload.login_id.as_deref(), Some("login-1"));

        let signed = current(
            &LoginStatus {
                logged_in: true,
                pending: None,
            },
            "BR",
        )
        .expect("logged_in");
        let payload: AuthChanged = signed.payload().expect("payload");
        assert_eq!(payload.state, auth_states::LOGGED_IN);
        assert_eq!(
            payload.auth.and_then(|auth| auth.country).as_deref(),
            Some("BR")
        );

        let signed_out = current(
            &LoginStatus {
                logged_in: false,
                pending: None,
            },
            "BR",
        )
        .expect("logged_out");
        let payload: AuthChanged = signed_out.payload().expect("payload");
        assert_eq!(payload.state, auth_states::LOGGED_OUT);
    }
}
