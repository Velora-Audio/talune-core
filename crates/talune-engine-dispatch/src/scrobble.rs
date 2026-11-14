use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use talune_api::lastfm::{self, LastFmClient, LastFmError, LastFmSession, ScrobbleTrack};
use talune_api::{BrowserOpener, SecretStore, V1Client};
use talune_library::{Library, NewScrobble};
use talune_player::{Player, PlayerEvent};
use talune_protocol::payloads::{ScrobbleChallenge, ScrobbleCompleteParams, ScrobbleStatus};
use talune_protocol::{error_codes, methods, playback_states, scrobble_settings, ProtocolError};

const FLUSH_INTERVAL: Duration = Duration::from_secs(2);

struct PendingLogin {
    token: String,
    verification_uri: String,
    expires_at: Instant,
}

struct CurrentTrack {
    track: Option<ScrobbleTrack>,
    played_at: u64,
    duration_ms: u64,
    scrobbled: bool,
    now_playing: bool,
}

impl CurrentTrack {
    fn observe(&mut self, position_ms: u64, duration_ms: u64) -> Option<ScrobbleTrack> {
        if self.duration_ms == 0 {
            self.duration_ms = duration_ms;
        }
        if self.scrobbled || !lastfm::should_scrobble(self.duration_ms, position_ms) {
            return None;
        }
        let track = self
            .track
            .as_ref()
            .filter(|track| track.is_usable())
            .cloned()?;
        self.scrobbled = true;
        Some(track)
    }
}

pub struct ScrobbleService {
    client: LastFmClient,
    api: Option<V1Client>,
    store: Arc<dyn SecretStore>,
    library_path: PathBuf,
    player: Arc<Player>,
    opener: Arc<dyn BrowserOpener>,
    pending: Mutex<HashMap<String, PendingLogin>>,
    current: Mutex<Option<CurrentTrack>>,
    started: AtomicBool,
}

impl ScrobbleService {
    pub fn new(
        client: LastFmClient,
        api: Option<V1Client>,
        store: Arc<dyn SecretStore>,
        library_path: PathBuf,
        player: Arc<Player>,
        opener: Arc<dyn BrowserOpener>,
    ) -> Self {
        Self {
            client,
            api,
            store,
            library_path,
            player,
            opener,
            pending: Mutex::new(HashMap::new()),
            current: Mutex::new(None),
            started: AtomicBool::new(false),
        }
    }

    pub fn client(&self) -> &LastFmClient {
        &self.client
    }

    fn enabled(&self) -> bool {
        Library::open(&self.library_path)
            .ok()
            .and_then(|library| library.load_scrobble_enabled().ok())
            .unwrap_or(scrobble_settings::DEFAULT_ENABLED)
    }

    fn waiting(&self) -> u32 {
        Library::open(&self.library_path)
            .ok()
            .and_then(|library| library.scrobbles_waiting().ok())
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(0)
    }

    fn status(&self) -> Result<ScrobbleStatus, ProtocolError> {
        let session = LastFmSession::load(self.store.as_ref()).map_err(store_failure)?;
        Ok(ScrobbleStatus {
            connected: session.is_some(),
            username: session.map(|session| session.username),
            pending: Some(self.waiting()),
            enabled: Some(self.enabled()),
        })
    }

    async fn login(self: &Arc<Self>) -> Result<ScrobbleChallenge, ProtocolError> {
        if let Some(challenge) = self.reusable_login() {
            return Ok(challenge);
        }
        let token = self.client.token().await.map_err(login_failure)?;
        let verification_uri = self.client.authorization_url(&token);
        if !self.opener.open(&verification_uri) {
            return Err(internal("não foi possível abrir o navegador"));
        }
        let login_id = lastfm::login_id();
        let expires_at = Instant::now() + Duration::from_secs(lastfm::LOGIN_TTL_SECS);
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                login_id.clone(),
                PendingLogin {
                    token,
                    verification_uri: verification_uri.clone(),
                    expires_at,
                },
            );
        Ok(ScrobbleChallenge {
            login_id,
            verification_uri,
            expires_in: lastfm::LOGIN_TTL_SECS,
        })
    }

    fn reusable_login(&self) -> Option<ScrobbleChallenge> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pending.retain(|_, entry| entry.expires_at > Instant::now());
        let login_id = pending.keys().next()?.clone();
        let entry = pending.get(&login_id)?;
        let remaining = entry
            .expires_at
            .saturating_duration_since(Instant::now())
            .as_secs();
        Some(ScrobbleChallenge {
            login_id,
            verification_uri: entry.verification_uri.clone(),
            expires_in: remaining.min(lastfm::LOGIN_TTL_SECS),
        })
    }

    async fn complete(&self, login_id: &str) -> Result<ScrobbleStatus, ProtocolError> {
        let token = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(entry) = pending.get(login_id) else {
                return Err(ProtocolError::new(
                    error_codes::INVALID_REQUEST,
                    "login do Last.fm inválido",
                ));
            };
            if entry.expires_at <= Instant::now() {
                pending.remove(login_id);
                return Err(ProtocolError::new(
                    error_codes::INVALID_REQUEST,
                    "login do Last.fm expirado",
                ));
            }
            entry.token.clone()
        };
        match self.client.session(&token).await {
            Ok(session) => {
                session.save(self.store.as_ref()).map_err(store_failure)?;
                self.pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(login_id);
                self.status()
            }
            Err(LastFmError::TokenPending) => Err(ProtocolError::new(
                error_codes::UNAUTHORIZED,
                "aguardando autorização no navegador",
            )
            .retryable()),
            Err(LastFmError::RateLimited(_) | LastFmError::Network) => Err(ProtocolError::new(
                error_codes::INTERNAL,
                "Last.fm indisponível, tente de novo",
            )
            .retryable()),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(login_id);
                Err(ProtocolError::new(
                    error_codes::INVALID_REQUEST,
                    "login do Last.fm recusado",
                ))
            }
        }
    }

    fn logout(&self) -> Result<(), ProtocolError> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        LastFmSession::clear(self.store.as_ref()).map_err(store_failure)
    }

    pub fn ensure_started(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.started.store(false, Ordering::SeqCst);
            return;
        };
        let service = self.clone();
        handle.spawn(async move { service.run().await });
    }

    async fn run(self: Arc<Self>) {
        let mut events = self.player.subscribe();
        let mut ticker = tokio::time::interval(FLUSH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => self.on_event(event).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => self.forget_current(),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                _ = ticker.tick() => self.flush().await,
            }
        }
    }

    async fn on_event(&self, event: PlayerEvent) {
        match event {
            PlayerEvent::TrackStarted(started) => {
                let duration_ms = started.duration_ms.unwrap_or(0);
                let track = match (started.artist, started.title) {
                    (Some(artist), Some(title)) => Some(ScrobbleTrack {
                        artist,
                        title,
                        album: started.album,
                        duration_ms,
                    }),
                    _ => self.resolve(started.track_id).await,
                };
                let duration_ms = track
                    .as_ref()
                    .map(|track| track.duration_ms)
                    .filter(|duration| *duration > 0)
                    .unwrap_or(duration_ms);
                *self
                    .current
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(CurrentTrack {
                    track,
                    played_at: now_secs(),
                    duration_ms,
                    scrobbled: false,
                    now_playing: true,
                });
            }
            PlayerEvent::Position(position) => {
                self.on_position(position.position_ms, position.duration_ms)
            }
            PlayerEvent::State(state) if state.status == playback_states::STOPPED => {
                self.forget_current();
            }
            _ => {}
        }
    }

    async fn resolve(&self, track_id: i64) -> Option<ScrobbleTrack> {
        let api = self.api.as_ref()?;
        let raw = api.track(track_id).await.ok()?;
        let detail = talune_api::catalog::track_detail(&raw)?;
        Some(ScrobbleTrack {
            artist: detail.artist?,
            title: detail.title?,
            album: detail.album,
            duration_ms: detail.duration_ms.unwrap_or(0),
        })
    }

    fn on_position(&self, position_ms: u64, duration_ms: u64) {
        if !self.enabled() || !self.connected() {
            return;
        }
        let mut guard = self
            .current
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(current) = guard.as_mut() else {
            return;
        };
        let Some(track) = current.observe(position_ms, duration_ms) else {
            return;
        };
        let played_at = current.played_at;
        drop(guard);
        self.enqueue(&track, played_at);
    }

    fn enqueue(&self, track: &ScrobbleTrack, played_at: u64) {
        let Ok(library) = Library::open(&self.library_path) else {
            return;
        };
        let _ = library.enqueue_scrobble(&NewScrobble {
            artist: track.artist.clone(),
            title: track.title.clone(),
            album: track.album.clone(),
            duration_ms: track.duration_ms,
            played_at,
        });
    }

    fn connected(&self) -> bool {
        LastFmSession::load(self.store.as_ref())
            .ok()
            .flatten()
            .is_some()
    }

    fn forget_current(&self) {
        self.current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    async fn flush(&self) {
        if !self.enabled() {
            return;
        }
        let Some(session) = LastFmSession::load(self.store.as_ref()).ok().flatten() else {
            return;
        };
        self.flush_now_playing(&session).await;
        self.flush_pending(&session).await;
    }

    async fn flush_now_playing(&self, session: &LastFmSession) {
        let pending = {
            let mut guard = self
                .current
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match guard.as_mut() {
                Some(current) if current.now_playing && current.track.is_some() => {
                    current.now_playing = false;
                    current.track.clone()
                }
                Some(current) => {
                    current.now_playing = false;
                    None
                }
                None => None,
            }
        };
        if let Some(track) = pending.filter(|track| track.is_usable()) {
            let _ = self.client.now_playing(&session.key, &track).await;
        }
    }

    async fn flush_pending(&self, session: &LastFmSession) {
        let Ok(library) = Library::open(&self.library_path) else {
            return;
        };
        let Ok(pending) = library.pending_scrobbles(lastfm::BATCH_LIMIT as u32) else {
            return;
        };
        if pending.is_empty() {
            return;
        }
        let entries: Vec<(ScrobbleTrack, u64)> = pending
            .iter()
            .map(|entry| {
                (
                    ScrobbleTrack {
                        artist: entry.artist.clone(),
                        title: entry.title.clone(),
                        album: entry.album.clone(),
                        duration_ms: entry.duration_ms,
                    },
                    entry.played_at,
                )
            })
            .collect();
        match self.client.scrobble_batch(&session.key, &entries).await {
            Ok(()) => {
                for entry in &pending {
                    let _ = library.mark_scrobble_sent(entry.id);
                }
            }
            Err(LastFmError::SessionInvalid) => {
                let _ = LastFmSession::clear(self.store.as_ref());
                for entry in &pending {
                    let _ = library.mark_scrobble_failed(entry.id);
                }
            }
            Err(_) => {
                for entry in &pending {
                    let _ = library.mark_scrobble_failed(entry.id);
                }
            }
        }
    }
}

pub async fn dispatch(
    service: &Arc<ScrobbleService>,
    method: &str,
    params: &Value,
) -> Result<Value, ProtocolError> {
    match method {
        methods::SCROBBLE_STATUS => to_json(service.status()?),
        methods::SCROBBLE_LOGIN => to_json(service.login().await?),
        methods::SCROBBLE_COMPLETE => {
            let parsed: ScrobbleCompleteParams =
                serde_json::from_value(params.clone()).map_err(|_| {
                    ProtocolError::new(error_codes::INVALID_REQUEST, "login_id ausente")
                })?;
            if parsed.login_id.trim().is_empty() {
                return Err(ProtocolError::new(
                    error_codes::INVALID_REQUEST,
                    "login_id ausente",
                ));
            }
            to_json(service.complete(&parsed.login_id).await?)
        }
        methods::SCROBBLE_LOGOUT => {
            service.logout()?;
            Ok(json!({}))
        }
        other => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {other}"),
        )),
    }
}

fn login_failure(error: LastFmError) -> ProtocolError {
    match error {
        LastFmError::RateLimited(_) | LastFmError::Network => {
            ProtocolError::new(error_codes::INTERNAL, "Last.fm indisponível, tente de novo")
                .retryable()
        }
        LastFmError::Rejected(message) => ProtocolError::new(error_codes::INTERNAL, message),
        LastFmError::TokenPending => {
            ProtocolError::new(error_codes::INTERNAL, "token do Last.fm inválido")
        }
        LastFmError::SessionInvalid | LastFmError::Decode => {
            ProtocolError::new(error_codes::INTERNAL, "resposta inválida do Last.fm")
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn internal(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, message)
}

fn store_failure(_: anyhow::Error) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, "cofre do Last.fm indisponível")
}

fn to_json(value: impl serde::Serialize) -> Result<Value, ProtocolError> {
    serde_json::to_value(value)
        .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "estado de scrobble inválido"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;
    use talune_api::lastfm::{LastFmFuture, LastFmResponse, LastFmTransport};

    fn current(duration_ms: u64) -> CurrentTrack {
        CurrentTrack {
            track: Some(ScrobbleTrack {
                artist: "Artista".to_owned(),
                title: "Faixa".to_owned(),
                album: None,
                duration_ms,
            }),
            played_at: 10,
            duration_ms,
            scrobbled: false,
            now_playing: true,
        }
    }

    #[test]
    fn a_track_shorter_than_thirty_seconds_is_never_scrobbled() {
        let mut track = current(29_000);
        assert_eq!(track.observe(28_999, 29_000), None);
        assert!(!track.scrobbled);
    }

    #[test]
    fn half_of_the_track_scrobbles_once() {
        let mut track = current(200_000);
        assert_eq!(track.observe(99_999, 200_000), None);
        let scrobbled = track.observe(100_000, 200_000).expect("scrobble");
        assert_eq!(scrobbled.title, "Faixa");
        assert!(track.scrobbled);
        assert_eq!(track.observe(150_000, 200_000), None);
    }

    #[test]
    fn long_tracks_scrobble_at_four_minutes() {
        let mut track = current(600_000);
        assert_eq!(track.observe(239_999, 600_000), None);
        assert!(track.observe(240_000, 600_000).is_some());
    }

    #[test]
    fn duration_from_the_position_fills_a_missing_started_duration() {
        let mut track = current(0);
        track.track = Some(ScrobbleTrack {
            artist: "Artista".to_owned(),
            title: "Faixa".to_owned(),
            album: None,
            duration_ms: 0,
        });
        assert_eq!(track.observe(1_000, 60_000), None);
        assert!(track.observe(30_000, 60_000).is_some());
    }

    #[test]
    fn missing_metadata_never_scrobbles() {
        let mut track = current(60_000);
        track.track = Some(ScrobbleTrack {
            artist: " ".to_owned(),
            title: String::new(),
            album: None,
            duration_ms: 60_000,
        });
        assert_eq!(track.observe(60_000, 60_000), None);
        assert!(!track.scrobbled);
    }

    struct MapStore {
        values: StdMutex<HashMap<String, String>>,
    }

    impl MapStore {
        fn named() -> Arc<Self> {
            Arc::new(Self {
                values: StdMutex::new(HashMap::new()),
            })
        }
    }

    impl SecretStore for MapStore {
        fn load(&self, account: &str) -> anyhow::Result<Option<String>> {
            Ok(self
                .values
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(account)
                .cloned())
        }

        fn save(&self, account: &str, value: &str) -> anyhow::Result<()> {
            self.values
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(account.to_owned(), value.to_owned());
            Ok(())
        }

        fn clear(&self, account: &str) -> anyhow::Result<()> {
            self.values
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(account);
            Ok(())
        }
    }

    struct ScriptTransport {
        bodies: StdMutex<Vec<String>>,
        seen: StdMutex<Vec<Vec<(String, String)>>>,
    }

    impl ScriptTransport {
        fn named(bodies: Vec<&str>) -> Arc<Self> {
            Arc::new(Self {
                bodies: StdMutex::new(bodies.into_iter().map(str::to_owned).collect()),
                seen: StdMutex::new(Vec::new()),
            })
        }

        fn methods(&self) -> Vec<Option<String>> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .iter()
                .map(|params| {
                    params
                        .iter()
                        .find(|(name, _)| name == "method")
                        .map(|(_, value)| value.clone())
                })
                .collect()
        }
    }

    impl LastFmTransport for ScriptTransport {
        fn call<'a>(&'a self, params: &'a [(String, String)]) -> LastFmFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(params.to_vec());
            let body = self
                .bodies
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(0);
            Box::pin(async move {
                Ok(LastFmResponse {
                    status: 200,
                    retry_after: None,
                    body,
                })
            })
        }
    }

    struct OpenBrowser {
        seen: StdMutex<Vec<String>>,
    }

    impl OpenBrowser {
        fn named() -> Arc<Self> {
            Arc::new(Self {
                seen: StdMutex::new(Vec::new()),
            })
        }
    }

    impl BrowserOpener for OpenBrowser {
        fn open(&self, url: &str) -> bool {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(url.to_owned());
            true
        }
    }

    struct StubFactory;

    impl talune_player::OutputFactory for StubFactory {
        fn open(
            &mut self,
            _format: talune_player::AudioFormat,
            _device: Option<&str>,
            _mode: talune_player::OutputMode,
        ) -> Result<Box<dyn talune_player::Output>, talune_player::OutputError> {
            Err(talune_player::OutputError::Other("sem saída".to_string()))
        }

        fn devices(
            &self,
        ) -> Result<Vec<talune_protocol::payloads::DeviceInfo>, talune_player::OutputError>
        {
            Ok(Vec::new())
        }
    }

    struct StubResolver;

    impl talune_player::Resolver for StubResolver {
        fn load(&self, _track_id: i64, _quality: &str) -> talune_player::LoadFuture {
            Box::pin(async { Err(anyhow::anyhow!("sem faixa")) })
        }
    }

    fn test_player() -> Arc<Player> {
        Arc::new(
            Player::new(
                Box::new(StubFactory),
                Arc::new(StubResolver),
                tokio::runtime::Handle::current(),
            )
            .expect("player"),
        )
    }

    fn service(
        transport: Arc<ScriptTransport>,
        store: Arc<MapStore>,
        path: PathBuf,
    ) -> (Arc<ScrobbleService>, Arc<OpenBrowser>) {
        let browser = OpenBrowser::named();
        let client =
            LastFmClient::new("chave-publica", "segredo").with_transport(transport.clone());
        let player = test_player();
        let service = Arc::new(ScrobbleService::new(
            client,
            None,
            store,
            path,
            player,
            browser.clone(),
        ));
        (service, browser)
    }

    fn temp_library(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "talune-scrobble-test-{}-{}.sqlite",
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[tokio::test]
    async fn login_opens_the_desktop_authorization_url() {
        let path = temp_library("login");
        let transport = ScriptTransport::named(vec![r#"{"token":"pedido-abc"}"#]);
        let store = MapStore::named();
        let (service, browser) = service(transport, store, path.clone());
        let challenge = service.login().await.expect("login");
        assert!(!challenge.login_id.is_empty());
        assert_eq!(challenge.expires_in, lastfm::LOGIN_TTL_SECS);
        assert!(challenge.verification_uri.contains("api_key=chave-publica"));
        assert!(challenge.verification_uri.contains("token=pedido-abc"));
        assert_eq!(browser.seen.lock().unwrap().len(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn login_reuses_a_pending_challenge_without_new_network() {
        let path = temp_library("reuse");
        let transport = ScriptTransport::named(vec![r#"{"token":"pedido-abc"}"#]);
        let store = MapStore::named();
        let (service, _) = service(transport.clone(), store, path.clone());
        let first = service.login().await.expect("login");
        let second = service.login().await.expect("reuso");
        assert_eq!(first.login_id, second.login_id);
        assert_eq!(transport.methods().len(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn complete_before_authorization_is_retryable() {
        let path = temp_library("pending");
        let transport = ScriptTransport::named(vec![
            r#"{"token":"pedido-abc"}"#,
            r#"{"error":14,"message":"Unauthorized Token"}"#,
        ]);
        let store = MapStore::named();
        let (service, _) = service(transport, store, path.clone());
        let challenge = service.login().await.expect("login");
        let error = service
            .complete(&challenge.login_id)
            .await
            .expect_err("pendente");
        assert_eq!(error.code, error_codes::UNAUTHORIZED);
        assert!(error.retryable);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn complete_with_an_unknown_login_is_invalid() {
        let path = temp_library("unknown");
        let transport = ScriptTransport::named(vec![]);
        let store = MapStore::named();
        let (service, _) = service(transport, store, path.clone());
        let error = service
            .complete("desconhecido")
            .await
            .expect_err("inválido");
        assert_eq!(error.code, error_codes::INVALID_REQUEST);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn complete_stores_the_session_and_reports_status() {
        let path = temp_library("complete");
        let transport = ScriptTransport::named(vec![
            r#"{"token":"pedido-abc"}"#,
            r#"{"session":{"name":"ouvinte","key":"sessao"}}"#,
        ]);
        let store = MapStore::named();
        let (service, _) = service(transport, store.clone(), path.clone());
        let challenge = service.login().await.expect("login");
        let status = service.complete(&challenge.login_id).await.expect("sessão");
        assert!(status.connected);
        assert_eq!(status.username.as_deref(), Some("ouvinte"));
        assert!(LastFmSession::load(store.as_ref()).expect("lê").is_some());
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn status_reports_queue_depth_and_opt_in() {
        let path = temp_library("status");
        let library = Library::open(&path).expect("abre");
        library.save_scrobble_enabled(true).expect("liga");
        library
            .enqueue_scrobble(&NewScrobble {
                artist: "Artista".into(),
                title: "Faixa".into(),
                album: None,
                duration_ms: 200_000,
                played_at: 1,
            })
            .expect("enfileira");
        drop(library);
        let transport = ScriptTransport::named(vec![]);
        let store = MapStore::named();
        let (service, _) = service(transport, store, path.clone());
        let status = service.status().expect("status");
        assert!(!status.connected);
        assert_eq!(status.pending, Some(1));
        assert_eq!(status.enabled, Some(true));
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn session_error_nine_clears_the_session() {
        let path = temp_library("nine");
        let library = Library::open(&path).expect("abre");
        library.save_scrobble_enabled(true).expect("liga");
        library
            .enqueue_scrobble(&NewScrobble {
                artist: "Artista".into(),
                title: "Faixa".into(),
                album: None,
                duration_ms: 200_000,
                played_at: 1,
            })
            .expect("enfileira");
        drop(library);
        let transport =
            ScriptTransport::named(vec![r#"{"error":9,"message":"Invalid session key"}"#]);
        let store = MapStore::named();
        LastFmSession {
            key: "sessao".into(),
            username: "ouvinte".into(),
        }
        .save(store.as_ref())
        .expect("sessão");
        let (service, _) = service(transport, store.clone(), path.clone());
        service.flush().await;
        assert!(LastFmSession::load(store.as_ref()).expect("lê").is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn opt_out_skips_network_and_queue() {
        let path = temp_library("optout");
        let transport = ScriptTransport::named(vec![]);
        let store = MapStore::named();
        let (service, _) = service(transport.clone(), store, path.clone());
        service.on_position(200_000, 200_000);
        assert!(transport.methods().is_empty());
        assert_eq!(
            Library::open(&path)
                .expect("abre")
                .scrobbles_waiting()
                .expect("conta"),
            0
        );
        let _ = std::fs::remove_file(&path);
    }
}
