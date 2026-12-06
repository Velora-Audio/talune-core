use super::test_support::{
    fixture, Fixture, DENIED_BODY, DEVICE_BODY, EXPIRED_BODY, PENDING_BODY, SLOW_DOWN_BODY,
    SLOW_DOWN_STEP, TOKEN_BODY,
};
use super::{Endpoints, LoginCancel, LoginError, LoginFlow};
use crate::store::{load_tokens_from, StoredTokens};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

async fn complete(fixture: &Fixture) -> Result<StoredTokens, LoginError> {
    let login = fixture.auth.start_device_login().await?;
    login.complete(&LoginCancel::new()).await
}

#[tokio::test]
async fn start_returns_challenge_without_polling() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;

    let login = fixture.auth.start_device_login().await.expect("start");

    let challenge = login.challenge();
    assert_eq!(challenge.flow, LoginFlow::Device);
    assert_eq!(challenge.user_code.as_deref(), Some("ABCDE"));
    assert_eq!(challenge.verification_uri, "https://link.example/ABCDE");
    assert_eq!(
        challenge.verification_uri_complete.as_deref(),
        Some("https://link.example/ABCDE?flow=device")
    );
    assert_eq!(challenge.expires_in, 300);
    assert_eq!(challenge.interval, 0);
    assert!(!challenge.login_id.is_empty());
    assert_eq!(fixture.server.count("/device"), 1);
    assert_eq!(fixture.server.count("/token"), 0);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
    assert!(!format!("{login:?}").contains("fixture-device-code"));
}

#[tokio::test]
async fn start_rejects_a_verification_uri_without_a_scheme() {
    let body = DEVICE_BODY.replace(
        "\"verificationUri\":\"https://link.example/ABCDE\"",
        "\"verificationUri\":\"link.example/ABCDE\"",
    );
    let fixture = fixture(&body, &[(200, TOKEN_BODY)]).await;

    let error = fixture
        .auth
        .start_device_login()
        .await
        .expect_err("sem https");

    assert_eq!(error.reason(), "internal");
    assert_eq!(fixture.server.count("/token"), 0);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn start_rejects_a_verification_uri_that_is_not_https() {
    let body = DEVICE_BODY.replace(
        "\"verificationUriComplete\":\"https://link.example/ABCDE?flow=device\"",
        "\"verificationUriComplete\":\"http://link.example/ABCDE?flow=device\"",
    );
    let fixture = fixture(&body, &[(200, TOKEN_BODY)]).await;

    let error = fixture
        .auth
        .start_device_login()
        .await
        .expect_err("não é https");

    assert_eq!(error.reason(), "internal");
    assert_eq!(fixture.server.count("/token"), 0);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn start_sends_client_and_scope_to_the_device_endpoint() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;

    fixture.auth.start_device_login().await.expect("start");

    let body = &fixture.server.requests("/device")[0].body;
    assert!(body.contains("client_id=client"));
    assert!(body.contains("scope=r_usr+w_usr"));
}

#[tokio::test]
async fn complete_returns_tokens_and_saves_once() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;

    let tokens = complete(&fixture).await.expect("complete");

    assert_eq!(tokens.access_token, "fixture-access");
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 1);
    let stored = load_tokens_from(fixture.store.as_ref(), fixture.token_path())
        .expect("load")
        .expect("stored");
    assert_eq!(stored.refresh_token.as_deref(), Some("fixture-refresh"));
    let poll = &fixture.server.requests("/token")[0].body;
    assert!(poll.contains("device_code=fixture-device-code"));
    assert!(poll.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"));
    assert!(poll.contains("scope=r_usr+w_usr"));
}

#[tokio::test]
async fn pending_then_success() {
    let fixture = fixture(
        DEVICE_BODY,
        &[(400, PENDING_BODY), (400, PENDING_BODY), (200, TOKEN_BODY)],
    )
    .await;

    complete(&fixture).await.expect("complete");

    assert_eq!(fixture.server.count("/token"), 3);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn slow_down_increases_the_interval() {
    let fixture = fixture(
        DEVICE_BODY,
        &[
            (400, PENDING_BODY),
            (400, SLOW_DOWN_BODY),
            (200, TOKEN_BODY),
        ],
    )
    .await;

    complete(&fixture).await.expect("complete");

    let polls = fixture.server.requests("/token");
    assert_eq!(polls.len(), 3);
    assert!(polls[2].at.duration_since(polls[1].at) >= SLOW_DOWN_STEP);
    assert!(polls[1].at.duration_since(polls[0].at) < SLOW_DOWN_STEP);
}

#[tokio::test]
async fn local_deadline_expires_without_polling() {
    let body = DEVICE_BODY.replace("\"expiresIn\":300", "\"expiresIn\":0");
    let fixture = fixture(&body, &[(200, TOKEN_BODY)]).await;

    let error = complete(&fixture).await.expect_err("expired");

    assert_eq!(error, LoginError::Expired);
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn expired_token_maps_to_expired() {
    let fixture = fixture(DEVICE_BODY, &[(400, EXPIRED_BODY)]).await;

    let error = complete(&fixture).await.expect_err("expired");

    assert_eq!(error, LoginError::Expired);
    assert_eq!(error.reason(), "expired");
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn access_denied_maps_to_denied() {
    let fixture = fixture(DEVICE_BODY, &[(400, PENDING_BODY), (400, DENIED_BODY)]).await;

    let error = complete(&fixture).await.expect_err("denied");

    assert_eq!(error, LoginError::Denied);
    assert_eq!(error.reason(), "denied");
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancel_stops_polling() {
    let body = DEVICE_BODY.replace("\"interval\":0", "\"interval\":30");
    let fixture = fixture(&body, &[(200, TOKEN_BODY)]).await;
    let login = fixture.auth.start_device_login().await.expect("start");
    let cancel = LoginCancel::new();
    let canceller = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        canceller.cancel();
    });

    let started = Instant::now();
    let error = login.complete(&cancel).await.expect_err("cancelled");

    assert_eq!(error, LoginError::Cancelled);
    assert_eq!(error.reason(), "cancelled");
    assert!(cancel.is_cancelled());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(fixture.server.count("/token"), 0);
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn already_cancelled_never_polls() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let login = fixture.auth.start_device_login().await.expect("start");
    let cancel = LoginCancel::new();
    cancel.cancel();

    let error = login.complete(&cancel).await.expect_err("cancelled");

    assert_eq!(error, LoginError::Cancelled);
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn start_network_failure_maps_to_network() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    let auth = fixture.auth.clone().with_endpoints(Endpoints {
        auth: String::new(),
        token: String::new(),
        api: String::new(),
        device: "http://127.0.0.1:1/device".to_string(),
    });

    let error = auth.start_device_login().await.expect_err("network");

    assert_eq!(error.reason(), "network");
}

#[tokio::test]
async fn unreadable_success_maps_to_internal() {
    let fixture = fixture(DEVICE_BODY, &[(200, "not json")]).await;

    let error = complete(&fixture).await.expect_err("internal");

    assert_eq!(error.reason(), "internal");
    assert!(!error.to_string().contains("not json"));
    assert_eq!(fixture.store.saves.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unexpected_client_error_maps_to_internal_without_the_body() {
    let fixture = fixture(
        DEVICE_BODY,
        &[(401, r#"{"error":"invalid_client","detail":"leak"}"#)],
    )
    .await;

    let error = complete(&fixture).await.expect_err("internal");

    assert_eq!(error.reason(), "internal");
    assert!(!error.to_string().contains("leak"));
}

#[tokio::test]
async fn server_error_maps_to_network() {
    let fixture = fixture(DEVICE_BODY, &[(503, "{}")]).await;

    let error = complete(&fixture).await.expect_err("network");

    assert_eq!(error.reason(), "network");
}

#[tokio::test]
async fn login_device_wraps_both_steps() {
    let fixture = fixture(DEVICE_BODY, &[(400, PENDING_BODY), (200, TOKEN_BODY)]).await;

    let tokens = fixture.auth.login_device().await.expect("login");

    assert_eq!(tokens.access_token, "fixture-access");
    assert_eq!(fixture.server.count("/device"), 1);
}

#[test]
fn flow_round_trips_and_rejects_unknown_values() {
    assert_eq!(LoginFlow::parse("device"), Some(LoginFlow::Device));
    assert_eq!(LoginFlow::Device.as_str(), "device");
    assert_eq!(LoginFlow::parse("external"), Some(LoginFlow::External));
    assert_eq!(LoginFlow::External.as_str(), "external");
    assert_eq!(LoginFlow::parse("carrier_pigeon"), None);
}
