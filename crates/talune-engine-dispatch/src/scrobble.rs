use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use talune_api::lastfm::{self, LastFmClient, LastFmSession, ScrobbleTrack, LOGIN_TTL_SECS};
use talune_api::{BrowserOpener, SecretStore, V1Client};
use talune_library::{Library, NewScrobble};
use talune_player::{Player, PlayerEvent};
use talune_protocol::payloads::{ScrobbleChallenge, ScrobbleCompleteParams, ScrobbleStatus};
use talune_protocol::{error_codes, methods, playback_states, ProtocolError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const FLUSH_INTERVAL: Duration = Duration::from_secs(2);
const CALLBACK_PATH: &str = "/lastfm/";
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(5);

struct PendingLogin {
    verification_uri: String,
    expires_at: Instant,
    authorized: bool,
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
    epoch: AtomicU64,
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
            epoch: AtomicU64::new(0),
        }
    }

    pub fn client(&self) -> &LastFmClient {
        &self.client
    }

    fn status(&self) -> Result<ScrobbleStatus, ProtocolError> {
        let session = LastFmSession::load(self.store.as_ref()).map_err(store_failure)?;
        Ok(ScrobbleStatus {
            connected: session.is_some(),
            username: session.map(|session| session.username),
        })
    }

    async fn login(self: &Arc<Self>) -> Result<ScrobbleChallenge, ProtocolError> {
        if let Some(challenge) = self.reusable_login() {
            return Ok(challenge);
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| internal("callback local do Last.fm indisponível"))?;
        let port = listener
            .local_addr()
            .map_err(|_| internal("callback local do Last.fm indisponível"))?
            .port();
        let login_id = lastfm::login_id();
        let callback = format!("http://127.0.0.1:{port}{CALLBACK_PATH}{login_id}");
        let verification_uri = self.client.authorization_url(&callback);
        if !self.opener.open(&verification_uri) {
            return Err(internal("não foi possível abrir o navegador"));
        }
        let expires_at = Instant::now() + Duration::from_secs(LOGIN_TTL_SECS);
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                login_id.clone(),
                PendingLogin {
                    verification_uri: verification_uri.clone(),
                    expires_at,
                    authorized: false,
                },
            );
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let service = self.clone();
        let pending_id = login_id.clone();
        tokio::spawn(async move {
            service
                .accept_callback(listener, pending_id, expires_at, epoch)
                .await;
        });
        Ok(ScrobbleChallenge {
            login_id,
            verification_uri,
            expires_in: LOGIN_TTL_SECS,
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
            expires_in: remaining.min(LOGIN_TTL_SECS),
        })
    }

    async fn accept_callback(
        self: Arc<Self>,
        listener: TcpListener,
        login_id: String,
        expires_at: Instant,
        epoch: u64,
    ) {
        loop {
            let remaining = expires_at.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.expire_login(&login_id);
                return;
            }
            let Ok(accepted) = tokio::time::timeout(remaining, listener.accept()).await else {
                self.expire_login(&login_id);
                return;
            };
            let Ok((mut socket, _)) = accepted else {
                return;
            };
            let mut buffer = vec![0u8; 8192];
            let Ok(Ok(read)) =
                tokio::time::timeout(CALLBACK_READ_TIMEOUT, socket.read(&mut buffer)).await
            else {
                continue;
            };
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let target = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or_default()
                .to_owned();
            let Some(token) = callback_token(&target) else {
                let _ = respond(&mut socket, "400 Bad Request", "Callback inválido").await;
                continue;
            };
            if self.epoch.load(Ordering::SeqCst) != epoch {
                let _ = respond(&mut socket, "409 Conflict", "Login cancelado").await;
                return;
            }
            match self.client.session(&token).await {
                Ok(session) => {
                    if self.epoch.load(Ordering::SeqCst) != epoch {
                        let _ = respond(&mut socket, "409 Conflict", "Login cancelado").await;
                        return;
                    }
                    if session.save(self.store.as_ref()).is_err() {
                        let _ = respond(
                            &mut socket,
                            "500 Internal Server Error",
                            "Cofre indisponível",
                        )
                        .await;
                    } else if self.authorize(&login_id) {
                        let _ = respond(
                            &mut socket,
                            "200 OK",
                            "Talune conectado ao Last.fm. Pode fechar esta aba.",
                        )
                        .await;
                    }
                    return;
                }
                Err(error) if error.retryable() => {
                    let _ = respond(&mut socket, "503 Service Unavailable", "Tente de novo").await;
                    continue;
                }
                Err(_) => {
                    let _ = respond(&mut socket, "400 Bad Request", "Token recusado").await;
                    return;
                }
            }
        }
    }

    fn authorize(&self, login_id: &str) -> bool {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match pending.get_mut(login_id) {
            Some(entry) if entry.expires_at > Instant::now() => {
                entry.authorized = true;
                true
            }
            _ => false,
        }
    }

    fn expire_login(&self, login_id: &str) {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(login_id);
    }

    async fn complete(&self, login_id: &str) -> Result<ScrobbleStatus, ProtocolError> {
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
        if !entry.authorized {
            return Err(ProtocolError::new(
                error_codes::UNAUTHORIZED,
                "aguardando autorização no navegador",
            )
            .retryable());
        }
        pending.remove(login_id);
        drop(pending);
        self.status()
    }

    fn logout(&self) -> Result<(), ProtocolError> {
        self.epoch.fetch_add(1, Ordering::SeqCst);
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
        if self.connected() {
            self.enqueue(&track, played_at);
        }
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
        for entry in pending {
            let track = ScrobbleTrack {
                artist: entry.artist,
                title: entry.title,
                album: entry.album,
                duration_ms: entry.duration_ms,
            };
            match self
                .client
                .scrobble(&session.key, &track, entry.played_at)
                .await
            {
                Ok(()) => {
                    let _ = library.mark_scrobble_sent(entry.id);
                }
                Err(_) => {
                    let _ = library.mark_scrobble_failed(entry.id);
                    break;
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

fn callback_token(target: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "token")
        .map(|(_, value)| value.into_owned())
        .filter(|token| !token.is_empty())
}

async fn respond(
    socket: &mut tokio::net::TcpStream,
    status: &str,
    message: &str,
) -> std::io::Result<()> {
    let body = format!(
        "<html><body style='background:#0b0b0f;color:#fff;font-family:sans-serif'><h2>{message}</h2></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await?;
    socket.shutdown().await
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
}
