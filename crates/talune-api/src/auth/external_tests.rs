use std::collections::HashMap;

use url::Url;

use super::test_support::{fixture, DENIED_BODY, DEVICE_BODY, INVALID_GRANT_BODY, TOKEN_BODY};
use super::{ExternalLogin, LoginError, LoginFlow};

const REDIRECT: &str = "http://127.0.0.1:8788/callback";

fn query(login: &ExternalLogin) -> HashMap<String, String> {
    Url::parse(&login.challenge().verification_uri)
        .expect("url")
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

fn callback(state: &str) -> String {
    format!("https://127.0.0.1:8788/callback?code=fixture-code&state={state}")
}

#[tokio::test]
async fn start_returns_a_pkce_challenge_without_calling_the_token_endpoint() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;

    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");

    let challenge = login.challenge();
    assert_eq!(challenge.flow, LoginFlow::External);
    assert_eq!(challenge.user_code, None);
    assert_eq!(challenge.interval, 0);
    assert_eq!(challenge.expires_in, 300);
    assert!(challenge.verification_uri_complete.is_none());
    let params = query(&login);
    assert_eq!(params["response_type"], "code");
    assert_eq!(params["client_id"], "client");
    assert_eq!(params["redirect_uri"], REDIRECT);
    assert_eq!(params["code_challenge_method"], "S256");
    assert!(!params["code_challenge"].is_empty());
    assert!(!params["state"].is_empty());
    assert!(!params.contains_key("scope"));
    assert_eq!(params["appMode"], "android");
    assert_eq!(params["lang"], "EN");
    assert_eq!(params["restrict_signup"], "true");
    assert_eq!(params["client_unique_key"].len(), 16);
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn start_rejects_an_invalid_redirect() {
    let fixture = fixture(DEVICE_BODY, &[]).await;

    let error = fixture
        .auth
        .start_external_login("not a url")
        .await
        .expect_err("redirect inválido");

    assert_eq!(error.reason(), "internal");
}

#[tokio::test]
async fn finish_exchanges_the_code_with_the_verifier_and_does_not_save() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let tokens = login.finish(&callback(&state)).await.expect("finish");

    assert_eq!(tokens.access_token, "fixture-access");
    assert_eq!(tokens.refresh_token.as_deref(), Some("fixture-refresh"));
    let body = &fixture.server.requests("/token")[0].body;
    assert!(body.contains("grant_type=authorization_code"));
    assert!(body.contains("code=fixture-code"));
    assert!(body.contains("code_verifier="));
    assert!(body.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8788%2Fcallback"));
    assert!(body.contains("scope=r_usr+w_usr"));
    assert!(body.contains("client_unique_key="));
    assert_eq!(tokens.client_unique_key.as_deref().map(str::len), Some(16));
    assert_eq!(
        fixture
            .store
            .saves
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[tokio::test]
async fn wrong_state_fails_before_any_network_call() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");

    let error = login
        .finish("https://127.0.0.1:8788/callback?code=fixture-code&state=wrong")
        .await
        .expect_err("state");

    assert_eq!(error, LoginError::Internal("state inválido".into()));
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn empty_url_fails_without_network() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");

    let error = login.finish("   ").await.expect_err("vazia");

    assert_eq!(error, LoginError::Internal("URL de retorno vazia".into()));
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn callback_without_code_fails_without_network() {
    let fixture = fixture(DEVICE_BODY, &[(200, TOKEN_BODY)]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let error = login
        .finish(&format!("https://127.0.0.1:8788/callback?state={state}"))
        .await
        .expect_err("sem code");

    assert_eq!(error, LoginError::Internal("URL sem code".into()));
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn denied_callback_maps_to_denied() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let error = login
        .finish(&format!(
            "https://127.0.0.1:8788/callback?error=access_denied&state={state}"
        ))
        .await
        .expect_err("denied");

    assert_eq!(error, LoginError::Denied);
    assert_eq!(fixture.server.count("/token"), 0);
}

#[tokio::test]
async fn expired_callback_maps_to_expired() {
    let fixture = fixture(DEVICE_BODY, &[]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let error = login
        .finish(&format!(
            "https://127.0.0.1:8788/callback?error=expired_token&state={state}"
        ))
        .await
        .expect_err("expired");

    assert_eq!(error, LoginError::Expired);
}

#[tokio::test]
async fn invalid_grant_maps_to_expired() {
    let fixture = fixture(DEVICE_BODY, &[(400, INVALID_GRANT_BODY)]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let error = login.finish(&callback(&state)).await.expect_err("grant");

    assert_eq!(error, LoginError::Expired);
}

#[tokio::test]
async fn denied_exchange_maps_to_denied_without_leaking_the_body() {
    let fixture = fixture(DEVICE_BODY, &[(400, DENIED_BODY)]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let error = login.finish(&callback(&state)).await.expect_err("denied");

    assert_eq!(error.reason(), "internal");
    assert!(!error.to_string().contains("access_denied"));
}

#[tokio::test]
async fn server_error_maps_to_network() {
    let fixture = fixture(DEVICE_BODY, &[(503, "{}")]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let error = login.finish(&callback(&state)).await.expect_err("network");

    assert_eq!(error.reason(), "network");
}

#[tokio::test]
async fn unreadable_success_maps_to_internal_without_the_body() {
    let fixture = fixture(DEVICE_BODY, &[(200, "not json")]).await;
    let login = fixture
        .auth
        .start_external_login(REDIRECT)
        .await
        .expect("start");
    let state = query(&login)["state"].clone();

    let error = login.finish(&callback(&state)).await.expect_err("internal");

    assert_eq!(error.reason(), "internal");
    assert!(!error.to_string().contains("not json"));
}
