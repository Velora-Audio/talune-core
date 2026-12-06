use super::test_support::{
    fixture, Fixture, DENIED_BODY, DEVICE_BODY, INVALID_GRANT_BODY, PENDING_BODY, TOKEN_BODY,
};
use super::{
    Endpoints, LoginChallenge, LoginError, LoginEvent, LoginFlow, LoginManager, LoginState,
};
use crate::store::{now_secs, save_tokens_to, StoredTokens};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::broadcast;
use url::Url;

fn slow_device() -> String {
    DEVICE_BODY.replace("\"interval\":0", "\"interval\":30")
}

fn session(expires_in: i64) -> StoredTokens {
    StoredTokens {
        access_token: "old-access".to_string(),
        refresh_token: Some("old-refresh".to_string()),
        expires_at: (now_secs() as i64 + expires_in) as u64,
        token_type: "Bearer".to_string(),
        scope: None,
        client_id: "client".to_string(),
        client_unique_key: None,
    }
}

fn seed_vault(fixture: &Fixture, tokens: &StoredTokens) {
    save_tokens_to(fixture.store.as_ref(), fixture.token_path(), tokens).expect("seed");
}

fn seed_active_session(fixture: &Fixture) {
    fixture
        .auth
        .accept_tokens(session(3600))
        .expect("active session");
}

fn drain(receiver: &mut broadcast::Receiver<LoginEvent>) -> Vec<LoginEvent> {
    let mut events = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    events
}

async fn next(receiver: &mut broadcast::Receiver<LoginEvent>) -> LoginEvent {
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("evento a tempo")
        .expect("canal aberto")
}

fn pending_event(challenge: &LoginChallenge) -> LoginEvent {
    LoginEvent::Pending {
        login_id: challenge.login_id.clone(),
    }
}

fn challenge_param(challenge: &LoginChallenge, key: &str) -> String {
    Url::parse(&challenge.verification_uri)
        .expect("url")
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
        .expect("param")
}

fn external_callback(challenge: &LoginChallenge) -> String {
    format!(
        "https://127.0.0.1:8788/callback?code=fixture-code&state={}",
        challenge_param(challenge, "state")
    )
}

#[tokio::test]
async fn external_login_emits_pending_and_returns_the_pkce_url() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    let challenge = manager.login(LoginFlow::External).await.expect("login");

    assert_eq!(challenge.flow, LoginFlow::External);
    assert_eq!(challenge.user_code, None);
    assert_eq!(challenge.interval, 0);
    assert_eq!(challenge.expires_in, 300);
    assert!(challenge
        .verification_uri
        .contains("code_challenge_method=S256"));
    assert_eq!(manager.state(), LoginState::Pending);
    assert_eq!(drain(&mut events), vec![pending_event(&challenge)]);
    assert_eq!(fixture.server.count("/token"), 0);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn complete_external_saves_once_and_emits_logged_in_once() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    let challenge = manager.login(LoginFlow::External).await.expect("login");

    manager
        .complete_external(&challenge.login_id, &external_callback(&challenge))
        .await
        .expect("complete");

    assert_eq!(
        drain(&mut events),
        vec![pending_event(&challenge), LoginEvent::LoggedIn]
    );
    assert_eq!(manager.state(), LoginState::LoggedIn);
    assert!(manager.status().pending.is_none());
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.auth.snapshot().expect("session").access_token,
        "fixture-access"
    );

    let error = manager
        .complete_external(&challenge.login_id, &external_callback(&challenge))
        .await
        .expect_err("repetido");
    assert_eq!(error.reason(), "internal");
    assert!(drain(&mut events).is_empty());
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn complete_external_with_a_wrong_state_emits_failed() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    let challenge = manager.login(LoginFlow::External).await.expect("login");
    let callback = format!(
        "https://127.0.0.1:8788/callback?code=fixture-code&state={}",
        "wrong"
    );

    let error = manager
        .complete_external(&challenge.login_id, &callback)
        .await
        .expect_err("state");

    assert_eq!(error.reason(), "internal");
    assert_eq!(
        drain(&mut events),
        vec![
            pending_event(&challenge),
            LoginEvent::Failed {
                login_id: challenge.login_id,
                error: LoginError::Internal("state inválido".into()),
            },
        ]
    );
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert_eq!(fixture.server.count("/token"), 0);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn complete_external_with_an_unknown_login_id_keeps_the_pending() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    let challenge = manager.login(LoginFlow::External).await.expect("login");
    drain(&mut events);

    let error = manager
        .complete_external("outro-login", &external_callback(&challenge))
        .await
        .expect_err("desconhecido");

    assert_eq!(error.reason(), "internal");
    assert!(drain(&mut events).is_empty());
    assert_eq!(manager.state(), LoginState::Pending);
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn cancel_login_abandons_an_external_pending() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    let challenge = manager.login(LoginFlow::External).await.expect("login");
    let login_id = challenge.login_id.clone();

    manager.cancel_login().await;

    assert_eq!(
        drain(&mut events),
        vec![
            pending_event(&challenge),
            LoginEvent::Failed {
                login_id: challenge.login_id,
                error: LoginError::Cancelled,
            },
        ]
    );
    assert_eq!(manager.state(), LoginState::LoggedOut);
    let callback = "https://127.0.0.1:8788/callback?code=fixture-code&state=x";
    let error = manager
        .complete_external(&login_id, callback)
        .await
        .expect_err("cancelado");
    assert_eq!(error.reason(), "internal");
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn logout_cancels_an_external_pending() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    manager.login(LoginFlow::External).await.expect("login");
    drain(&mut events);

    manager.logout().await.expect("logout");

    assert_eq!(drain(&mut events), vec![LoginEvent::LoggedOut]);
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(manager.status().pending.is_none());
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn manager_starts_logged_out_with_an_empty_store() {
    let fixture = fixture(DEVICE_BODY, &[]).await;

    let manager = LoginManager::new(fixture.auth.clone());

    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(!manager.status().logged_in);
    assert!(manager.status().pending.is_none());
    manager.logout().await.expect("logout without session");
}

#[tokio::test]
async fn manager_survives_a_corrupt_vault() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    fixture.store.put("tokens", "not json");

    let manager = LoginManager::new(fixture.auth.clone());

    assert_eq!(manager.state(), LoginState::LoggedOut);
    manager.logout().await.expect("logout clears the vault");
    assert!(fixture.store.raw("tokens").is_none());
}

#[tokio::test]
async fn manager_starts_logged_in_with_a_stored_session() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    seed_vault(&fixture, &session(3600));

    let manager = LoginManager::new(fixture.auth.clone());

    assert_eq!(manager.state(), LoginState::LoggedIn);
    assert!(manager.status().logged_in);
}

#[tokio::test]
async fn login_is_idempotent_while_pending() {
    let fixture = fixture(&slow_device(), &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    let first = manager.login(LoginFlow::Device).await.expect("first");
    let second = manager.login(LoginFlow::Device).await.expect("second");

    assert_eq!(first, second);
    assert_eq!(fixture.server.count("/device"), 1);
    assert_eq!(manager.state(), LoginState::Pending);
    assert_eq!(manager.status().pending, Some(first.clone()));
    assert_eq!(drain(&mut events), vec![pending_event(&first)]);
}

#[tokio::test]
async fn concurrent_logins_share_one_request() {
    let fixture = fixture(&slow_device(), &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());

    let (first, second) = tokio::join!(
        manager.login(LoginFlow::Device),
        manager.login(LoginFlow::Device)
    );

    assert_eq!(first.expect("first"), second.expect("second"));
    assert_eq!(fixture.server.count("/device"), 1);
}

#[tokio::test]
async fn expired_pending_login_is_replaced_and_reported() {
    let expiring = DEVICE_BODY
        .replace("\"expiresIn\":300", "\"expiresIn\":0")
        .replace("\"interval\":0", "\"interval\":30");
    let fixture = fixture(&expiring, &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    let first = manager.login(LoginFlow::Device).await.expect("first");
    let second = manager.login(LoginFlow::Device).await.expect("second");

    assert_ne!(first.login_id, second.login_id);
    assert_eq!(fixture.server.count("/device"), 2);
    assert_eq!(
        drain(&mut events),
        vec![
            pending_event(&first),
            LoginEvent::Failed {
                login_id: first.login_id.clone(),
                error: LoginError::Expired,
            },
            pending_event(&second),
        ]
    );
}

#[tokio::test]
async fn completion_emits_logged_in() {
    let fixture = fixture(DEVICE_BODY, &[(400, PENDING_BODY), (200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    let challenge = manager.login(LoginFlow::Device).await.expect("login");

    assert_eq!(next(&mut events).await, pending_event(&challenge));
    assert_eq!(next(&mut events).await, LoginEvent::LoggedIn);
    assert_eq!(manager.state(), LoginState::LoggedIn);
    assert!(manager.status().pending.is_none());
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.auth.snapshot().expect("session").access_token,
        "fixture-access"
    );
}

#[tokio::test]
async fn failure_emits_failed_and_returns_to_logged_out() {
    let fixture = fixture(DEVICE_BODY, &[(400, DENIED_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    let challenge = manager.login(LoginFlow::Device).await.expect("login");

    assert_eq!(next(&mut events).await, pending_event(&challenge));
    assert_eq!(
        next(&mut events).await,
        LoginEvent::Failed {
            login_id: challenge.login_id,
            error: LoginError::Denied,
        }
    );
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(fixture.store.raw("tokens").is_none());
}

#[tokio::test]
async fn login_keeps_the_active_session_until_it_completes() {
    let fixture = fixture(DEVICE_BODY, &[(400, DENIED_BODY)]).await;
    seed_active_session(&fixture);
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    assert_eq!(manager.state(), LoginState::LoggedIn);

    manager.login(LoginFlow::Device).await.expect("login");
    next(&mut events).await;
    let failed = next(&mut events).await;

    assert!(matches!(failed, LoginEvent::Failed { .. }));
    assert_eq!(manager.state(), LoginState::LoggedIn);
    assert_eq!(
        fixture.auth.snapshot().expect("session").access_token,
        "old-access"
    );
    assert!(fixture.store.raw("tokens").is_some());
}

#[tokio::test]
async fn completion_replaces_the_active_session() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    seed_active_session(&fixture);
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    manager.login(LoginFlow::Device).await.expect("login");
    next(&mut events).await;

    assert_eq!(next(&mut events).await, LoginEvent::LoggedIn);
    assert_eq!(
        fixture.auth.snapshot().expect("session").access_token,
        "fixture-access"
    );
}

#[tokio::test]
async fn start_failure_emits_nothing() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    let auth = fixture.auth.clone().with_endpoints(Endpoints {
        auth: String::new(),
        token: String::new(),
        api: String::new(),
        device: "http://127.0.0.1:1/device".to_string(),
    });
    let manager = LoginManager::new(auth);
    let mut events = manager.subscribe();

    let error = manager.login(LoginFlow::Device).await.expect_err("network");

    assert_eq!(error.reason(), "network");
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(drain(&mut events).is_empty());
}

#[tokio::test]
async fn logout_is_idempotent() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    seed_active_session(&fixture);
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    manager.logout().await.expect("first logout");
    manager.logout().await.expect("second logout");

    assert_eq!(drain(&mut events), vec![LoginEvent::LoggedOut]);
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(fixture.store.raw("tokens").is_none());
    assert!(fixture.auth.snapshot().is_none());
    assert_eq!(fixture.server.count("/v1/logout"), 1);
}

#[tokio::test]
async fn logout_cancels_pending_and_discards_tokens() {
    let fixture = fixture(&slow_device(), &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    let challenge = manager.login(LoginFlow::Device).await.expect("login");

    manager.logout().await.expect("logout");
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(
        drain(&mut events),
        vec![pending_event(&challenge), LoginEvent::LoggedOut]
    );
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(manager.status().pending.is_none());
    assert_eq!(fixture.server.count("/token"), 0);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
    assert!(fixture.store.raw("tokens").is_none());
}

#[tokio::test]
async fn cancel_login_emits_failed_cancelled() {
    let fixture = fixture(&slow_device(), &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    let challenge = manager.login(LoginFlow::Device).await.expect("login");

    manager.cancel_login().await;

    assert_eq!(
        drain(&mut events),
        vec![
            pending_event(&challenge),
            LoginEvent::Failed {
                login_id: challenge.login_id,
                error: LoginError::Cancelled,
            },
        ]
    );
    assert_eq!(manager.state(), LoginState::LoggedOut);
}

#[tokio::test]
async fn events_only_on_state_change() {
    let fixture = fixture(&slow_device(), &[(200, TOKEN_BODY)]).await;
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    manager.logout().await.expect("logout without session");
    manager.cancel_login().await;
    let challenge = manager.login(LoginFlow::Device).await.expect("login");
    manager.login(LoginFlow::Device).await.expect("again");
    manager.cancel_login().await;
    manager.cancel_login().await;

    assert_eq!(
        drain(&mut events),
        vec![
            pending_event(&challenge),
            LoginEvent::Failed {
                login_id: challenge.login_id,
                error: LoginError::Cancelled,
            },
        ]
    );
}

#[tokio::test]
async fn an_unrecoverable_session_without_refresh_drops_to_logged_out() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    let mut expired = session(-10);
    expired.refresh_token = None;
    seed_vault(&fixture, &expired);
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    assert_eq!(manager.state(), LoginState::LoggedIn);

    let error = fixture.auth.valid_tokens().await.expect_err("sem refresh");

    assert!(error.to_string().contains("expirado"), "{error}");
    assert_eq!(drain(&mut events), vec![LoginEvent::LoggedOut]);
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(fixture.store.raw("tokens").is_none());
}

#[tokio::test]
async fn invalid_refresh_emits_logged_out() {
    let fixture = fixture(DEVICE_BODY, &[(400, INVALID_GRANT_BODY)]).await;
    seed_vault(&fixture, &session(-10));
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();
    assert_eq!(manager.state(), LoginState::LoggedIn);

    let error = fixture.auth.valid_tokens().await.expect_err("rejected");

    assert!(error.to_string().contains("refresh token"));
    assert_eq!(drain(&mut events), vec![LoginEvent::LoggedOut]);
    assert_eq!(manager.state(), LoginState::LoggedOut);
    assert!(fixture.store.raw("tokens").is_none());
}

#[tokio::test]
async fn transient_refresh_failure_keeps_the_session() {
    let fixture = fixture(DEVICE_BODY, &[(503, "{}")]).await;
    seed_vault(&fixture, &session(-10));
    let manager = LoginManager::new(fixture.auth.clone());
    let mut events = manager.subscribe();

    fixture.auth.valid_tokens().await.expect_err("unavailable");

    assert!(drain(&mut events).is_empty());
    assert_eq!(manager.state(), LoginState::LoggedIn);
    assert!(fixture.store.raw("tokens").is_some());
}

#[tokio::test]
async fn refresh_writes_only_through_the_injected_store() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let old = session(3600);
    seed_vault(&fixture, &old);
    let before = fixture.store.saves.load(Ordering::SeqCst);

    let refreshed = fixture.auth.refresh(&old).await.expect("refresh");

    assert_eq!(refreshed.access_token, "fixture-access");
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst) - before, 1);
    let raw = fixture.store.raw("tokens").expect("vault");
    assert!(raw.contains("fixture-refresh"));
    assert!(!fixture.token_path().exists());
}
