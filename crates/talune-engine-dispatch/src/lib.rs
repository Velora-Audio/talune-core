use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use talune_api::{
    parse_quality, Catalog, ImageService, LoginManager, SecretStore, V1Client, VideoService,
};
use talune_library::{Library, QueueState as PersistedQueue};
use talune_player::dedupe::{RecordingMeta, WindowEntry};
use talune_player::recent_plays::{
    now_secs, recent_plays_path_sibling_of, RecentEntry, RecentPlays,
};
use talune_player::{OutputError, PlayRequest, Player, PlayerEvent, Repeat, TrackMetadata};
use talune_protocol::{
    capabilities, error_codes, methods,
    payloads::{
        DeviceSelectParams, ExclusiveSetParams, PlayParams, QualitySetParams, QueueSetParams,
        RepeatSetParams, SeekParams, TrackStarted, VolumeSetParams,
    },
    Event,
};

pub use talune_protocol::ProtocolError;

const EVENT_CAPACITY: usize = 64;
const QUEUE_SAVE_INTERVAL: Duration = Duration::from_secs(5);
const TRACK_METADATA_TIMEOUT: Duration = Duration::from_secs(5);

mod auth;
mod cache;
mod catalog;
mod collection_edit;
mod covers;
mod images;
mod library;
mod metadata;
mod queue;
mod scope;
mod scrobble;
mod search;
mod settings;
mod videos;
use catalog::CatalogApi;
pub use covers::CollectionCovers;
use metadata::LibraryMetadata;
use queue::{BlockArtistParams, QueueState};
pub use scrobble::ScrobbleService;

/// Métodos do wire 1.30: viram `methods::CROSSFADE_*` (e os params
/// tipados `CrossfadeSetParams`/`CrossfadeGetResult`) quando o pin do
/// protocolo subir de 1.27.
pub const CROSSFADE_SET: &str = "crossfade.set";
pub const CROSSFADE_GET: &str = "crossfade.get";

pub struct Snapshot {
    pub status: Value,
    pub queue: Value,
}

pub struct Dispatcher {
    player: Arc<Player>,
    queue: Mutex<QueueState>,
    catalog: Option<Catalog>,
    api_client: Option<V1Client>,
    api_user: Option<String>,
    library_path: Option<PathBuf>,
    login: Option<LoginManager>,
    images: Option<ImageService>,
    videos: Option<VideoService>,
    settings_path: Option<PathBuf>,
    scrobble: Option<Arc<ScrobbleService>>,
    country: String,
    covers: Arc<CollectionCovers>,
    play: Arc<Mutex<library::PlayTracker>>,
    queue_save: Mutex<Option<Instant>>,
    events: tokio::sync::broadcast::Sender<Event>,
}

impl Dispatcher {
    pub fn new(player: Arc<Player>) -> Self {
        let (events, _) = tokio::sync::broadcast::channel(EVENT_CAPACITY);
        let covers = Arc::new(CollectionCovers::default());
        Self {
            player,
            queue: Mutex::new(QueueState::default()),
            catalog: None,
            api_client: None,
            api_user: None,
            library_path: None,
            login: None,
            images: None,
            videos: None,
            settings_path: None,
            scrobble: None,
            country: "BR".to_string(),
            play: Arc::new(Mutex::new(library::PlayTracker::new(covers.clone()))),
            covers,
            queue_save: Mutex::new(None),
            events,
        }
    }

    pub fn with_images(self, cache_dir: PathBuf) -> Self {
        let videos = VideoService::new(cache_dir.join(talune_api::videos::VIDEO_CACHE_DIR));
        self.with_image_service(ImageService::new(cache_dir))
            .with_video_service(videos)
    }

    pub fn with_image_service(mut self, service: ImageService) -> Self {
        self.images = Some(service);
        self.apply_cache_budget();
        self
    }

    pub fn with_video_service(mut self, service: VideoService) -> Self {
        self.videos = Some(service);
        self.apply_cache_budget();
        self
    }

    pub fn with_settings(mut self, path: PathBuf) -> Self {
        if let Ok(lib) = talune_library::Library::open(&path) {
            if let Ok(quality) = lib.load_requested_quality() {
                self.player.set_quality_preference(quality.to_string());
            }
        }
        self.settings_path = Some(path);
        self.apply_cache_budget();
        self
    }

    fn apply_cache_budget(&self) {
        let Some(path) = self.settings_path.as_deref() else {
            return;
        };
        let budget = settings::cache_budget_bytes(path);
        if let Some(images) = &self.images {
            images.set_cache_budget(budget);
        }
        if let Some(videos) = &self.videos {
            videos.set_cache_budget(budget);
        }
    }

    pub fn with_catalog(mut self, catalog: Catalog) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub fn with_api(mut self, client: V1Client, user: impl Into<String>) -> Self {
        self.api_client = Some(client);
        self.api_user = Some(user.into());
        self
    }

    pub fn with_session_api(mut self, client: V1Client) -> Self {
        self.api_client = Some(client);
        self.api_user = None;
        self
    }

    pub fn with_library(mut self, path: PathBuf) -> Self {
        if let Ok(lib) = Library::open(&path) {
            if let Ok(quality) = lib.load_requested_quality() {
                self.player.set_quality_preference(quality.to_string());
            }
            if let Ok(Some(state)) = lib.load_queue() {
                self.restore_queue(&state);
            }
        }
        if self.settings_path.is_none() {
            self.settings_path = Some(path.clone());
            self.apply_cache_budget();
        }
        self.library_path = Some(path.clone());
        self.player
            .set_track_metadata(Arc::new(LibraryMetadata::new(&path)));
        self.sync_content_policy();
        self
    }

    /// Empurra bloqueio de artista + explicit da loja para o player.
    fn sync_content_policy(&self) {
        let path = self
            .library_path
            .as_deref()
            .or(self.settings_path.as_deref());
        let Some(path) = path else {
            return;
        };
        let Ok(library) = Library::open(path) else {
            return;
        };
        if let Ok(blocked) = library.load_blocked_artists() {
            self.player.set_blocked_artists(blocked);
        }
        if let Ok(allowed) = library.load_allow_explicit() {
            self.player.set_allow_explicit(allowed);
        }
    }

    fn library_metadata(&self) -> Option<LibraryMetadata> {
        self.library_path.as_deref().map(LibraryMetadata::new)
    }

    fn set_artist_blocked(
        &self,
        parsed: &BlockArtistParams,
        blocked: bool,
    ) -> Result<(), ProtocolError> {
        let path = self
            .library_path
            .as_deref()
            .or(self.settings_path.as_deref());
        let Some(path) = path else {
            // Sem biblioteca: vale para a sessão.
            if blocked {
                self.player.block_artist(parsed.artist_id.clone());
            } else {
                self.player.unblock_artist(parsed.artist_id.clone());
            }
            return Ok(());
        };
        let library = Library::open(path)
            .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "biblioteca indisponível"))?;
        let mut artists = library
            .load_blocked_artists()
            .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "biblioteca indisponível"))?;
        if blocked {
            for key in
                std::iter::once(parsed.artist_id.as_str()).chain(parsed.artist_name.as_deref())
            {
                let key = key.trim();
                if !key.is_empty() && !artists.iter().any(|known| known == key) {
                    artists.push(key.to_string());
                }
            }
        } else {
            artists.retain(|known| {
                known != &parsed.artist_id && Some(known.as_str()) != parsed.artist_name.as_deref()
            });
        }
        library
            .save_blocked_artists(&artists)
            .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "biblioteca indisponível"))?;
        self.player.set_blocked_artists(artists);
        Ok(())
    }

    /// Janela de não-repetição a partir do `recent-plays` da conta.
    fn recent_window(&self) -> Vec<WindowEntry> {
        let Some(path) = self.library_path.as_deref() else {
            return Vec::new();
        };
        let path = recent_plays_path_sibling_of(path);
        RecentPlays::load(&path)
            .window()
            .iter()
            .map(RecentEntry::window_entry)
            .collect()
    }

    fn record_recent_play(&self, started: &TrackStarted) {
        let Some(path) = self.library_path.as_deref() else {
            return;
        };
        let path = recent_plays_path_sibling_of(path);
        let mut recent = RecentPlays::load(&path);
        recent.record(RecentEntry::new(
            started.track_id,
            RecordingMeta {
                isrc: None,
                title: started.title.clone(),
                artist: started.artist.clone(),
                duration_ms: started.duration_ms,
            },
            now_secs(),
        ));
        let _ = recent.save_atomic(&path);
    }

    pub fn with_login(mut self, login: LoginManager) -> Self {
        self.login = Some(login);
        self
    }

    pub fn with_collection_covers(mut self, covers: Arc<CollectionCovers>) -> Self {
        self.play = Arc::new(Mutex::new(library::PlayTracker::new(covers.clone())));
        self.covers = covers;
        self
    }

    pub fn with_country(mut self, country: impl Into<String>) -> Self {
        self.country = country.into();
        self
    }

    pub fn with_scrobble(mut self, store: Arc<dyn SecretStore>) -> Self {
        let Some(client) = talune_api::LastFmClient::from_env() else {
            return self;
        };
        let Some(path) = self
            .library_path
            .clone()
            .or_else(|| self.settings_path.clone())
        else {
            return self;
        };
        let service = ScrobbleService::new(
            client,
            self.api_client.clone(),
            store,
            path,
            self.player.clone(),
            Arc::new(talune_api::SystemBrowser),
        );
        self.scrobble = Some(Arc::new(service));
        self
    }

    pub fn with_scrobble_service(mut self, service: Arc<ScrobbleService>) -> Self {
        self.scrobble = Some(service);
        self
    }

    pub fn capabilities(&self) -> Vec<String> {
        let mut names = Vec::new();
        if let Some(catalog) = self.catalog.as_ref() {
            names.extend(catalog::advertised(
                <Catalog as CatalogApi>::guest_available(catalog),
            ));
        }
        if self.api_client.is_some() {
            names.push(capabilities::PLAYBACK.to_owned());
            names.push(capabilities::LYRICS.to_owned());
        }
        if self.library_path.is_some() {
            names.push(capabilities::LIBRARY.to_owned());
        }
        if self.library_path.is_some() && self.api_client.is_some() {
            names.push(capabilities::LIBRARY_WRITE.to_owned());
        }
        if self.login.is_some() {
            names.push(capabilities::AUTH.to_owned());
            names.push(capabilities::AUTH_DEVICE.to_owned());
            names.push(capabilities::AUTH_EXTERNAL.to_owned());
        }
        if self.images.is_some() {
            names.push(capabilities::IMAGES.to_owned());
        }
        if self.videos.is_some() {
            names.push(capabilities::VIDEOS.to_owned());
        }
        if self.settings_path.is_some() {
            names.push(capabilities::SETTINGS.to_owned());
        }
        if self.covers_cache_complete() {
            names.push(capabilities::CACHE_COVERS.to_owned());
        }
        if self.scrobble.is_some() {
            names.push(capabilities::SCROBBLE.to_owned());
        }
        names
    }

    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn observe_player_event(&self, event: &PlayerEvent) {
        let view = self.player.queue();
        let changed = self
            .play
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .observe(event, view.source.as_ref(), self.library_path.as_deref());
        if changed.recents {
            let _ = self.events.send(library::recents_event());
        }
        if changed.history {
            let _ = self.events.send(library::history_event());
        }
        if let PlayerEvent::TrackStarted(started) = event {
            self.record_recent_play(started);
            if started.title.is_none() && started.image_id.is_none() {
                self.fill_track_metadata(started.track_id);
            }
        }
        let force = match event {
            PlayerEvent::TrackStarted(_)
            | PlayerEvent::TrackEnded(_)
            | PlayerEvent::QueueChanged(_) => true,
            PlayerEvent::State(state) => state.status != talune_protocol::playback_states::PLAYING,
            PlayerEvent::Position(_) => false,
            _ => return,
        };
        self.persist_queue(force);
    }

    fn fill_track_metadata(&self, track_id: i64) {
        let Some(client) = self.api_client.clone() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let play = self.play.clone();
        let events = self.events.clone();
        let path = self.library_path.clone();
        runtime.spawn(async move {
            let Ok(Ok(raw)) =
                tokio::time::timeout(TRACK_METADATA_TIMEOUT, client.track(track_id)).await
            else {
                return;
            };
            let Some(detail) = talune_api::catalog::track_detail(&raw) else {
                return;
            };
            let recents = play
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .complete_metadata(&detail, path.as_deref());
            if recents {
                let _ = events.send(library::recents_event());
            }
        });
    }

    fn restore_queue(&self, state: &PersistedQueue) {
        if state.tracks.is_empty() {
            return;
        }
        let original = if state.shuffle && !state.original.is_empty() {
            Some(state.original.as_slice())
        } else {
            None
        };
        let scope = serde_json::from_str(&state.scope).ok();
        self.queue
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .restore(&state.tracks, original, state.seed, scope);
        let repeat = Repeat::parse(&state.repeat).unwrap_or(Repeat::Off);
        self.player.restore(
            state.tracks.clone(),
            state.index,
            state.source.clone(),
            state.position_ms,
            state.duration_ms,
            repeat,
        );
    }

    fn persisted_queue(&self) -> Option<PersistedQueue> {
        let view = self.player.queue();
        if view.tracks.is_empty() {
            return None;
        }
        let status = self.player.snapshot();
        let state = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        let seed = state.seed();
        let scope = state
            .scope()
            .and_then(|scope| serde_json::to_string(scope).ok())
            .unwrap_or_default();
        Some(PersistedQueue {
            tracks: view.tracks,
            index: view.index,
            position_ms: status.position_ms,
            duration_ms: status.duration_ms,
            seed,
            shuffle: seed.is_some(),
            repeat: status.repeat,
            quality: status.quality_requested.unwrap_or_default(),
            source: view.source,
            original: if seed.is_some() {
                state.original().to_vec()
            } else {
                Vec::new()
            },
            scope,
            ..Default::default()
        })
    }

    fn persist_queue(&self, force: bool) {
        let Some(path) = self.library_path.as_deref() else {
            return;
        };
        {
            let mut saved_at = self
                .queue_save
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if !force
                && saved_at
                    .as_ref()
                    .is_some_and(|saved| saved.elapsed() < QUEUE_SAVE_INTERVAL)
            {
                return;
            }
            *saved_at = Some(Instant::now());
        }
        let Ok(library) = Library::open(path) else {
            return;
        };
        match self.persisted_queue() {
            Some(state) => {
                let _ = library.save_queue(&state);
            }
            None => {
                let _ = library.clear_queue();
            }
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            status: self.status_value(),
            queue: self.queue_value(),
        }
    }

    pub async fn dispatch(&self, method: &str, params: &Value) -> Result<Value, ProtocolError> {
        if let Some(service) = self.scrobble.as_ref() {
            service.ensure_started();
        }
        match method {
            methods::STATUS => Ok(self.status_value()),
            methods::QUEUE_GET => Ok(self.queue_value()),
            methods::PAUSE => {
                self.player.pause();
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::RESUME => {
                self.player.resume();
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::STOP => {
                self.player.stop();
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::SEEK => {
                let seconds = seek_seconds(params)?;
                self.player.seek(seconds);
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::NEXT => {
                self.player.next();
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::PREVIOUS => {
                self.player.previous();
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::VOLUME_SET => {
                let parsed: VolumeSetParams = serde_json::from_value(params.clone())
                    .map_err(|_| invalid("volume ausente"))?;
                self.player
                    .set_volume(parsed.volume, parsed.force.unwrap_or(false));
                Ok(json!({}))
            }
            methods::MUTE_SET => {
                let parsed: talune_protocol::payloads::MuteSetParams =
                    serde_json::from_value(params.clone()).map_err(|_| invalid("muted ausente"))?;
                let snapshot = self.player.set_mute(parsed.muted);
                serde_json::to_value(snapshot)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "snapshot inválido"))
            }
            CROSSFADE_SET => {
                let ms = params
                    .get("ms")
                    .and_then(Value::as_u64)
                    .map(|ms| u32::try_from(ms).unwrap_or(u32::MAX))
                    .ok_or_else(|| invalid("ms ausente"))?;
                self.player.set_crossfade_ms(ms);
                Ok(json!({}))
            }
            CROSSFADE_GET => Ok(json!({ "ms": self.player.crossfade_ms() })),
            methods::REPEAT_SET => {
                let parsed: RepeatSetParams =
                    serde_json::from_value(params.clone()).map_err(|_| invalid("mode ausente"))?;
                let repeat = Repeat::parse(&parsed.mode).ok_or_else(|| invalid("mode inválido"))?;
                self.player.set_repeat(repeat);
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::EXCLUSIVE_SET => {
                let parsed: ExclusiveSetParams = serde_json::from_value(params.clone())
                    .map_err(|_| invalid("enabled ausente"))?;
                self.player.set_exclusive(parsed.enabled);
                Ok(json!({}))
            }
            methods::DEVICE_SELECT => {
                let parsed: DeviceSelectParams = serde_json::from_value(object_or_empty(params))
                    .map_err(|_| invalid("params inválidos"))?;
                self.player.set_device(parsed.device);
                Ok(json!({}))
            }
            methods::PLAY => {
                let parsed = play_params(params)?;
                if let Some(scope) = parsed.scope.clone() {
                    return self.play_scoped(parsed, scope).await;
                }
                if params.get("scope").is_some() {
                    return Err(invalid("scope inválido"));
                }
                if parsed.tracks.is_empty() {
                    return Err(ProtocolError::new(error_codes::QUEUE_EMPTY, "tracks vazio"));
                }
                let (tracks, index) = if parsed.shuffle == Some(true) {
                    let meta = self.library_metadata();
                    let lookup = |id: i64| {
                        meta.as_ref().and_then(|meta| meta.lookup(id)).map(|meta| {
                            RecordingMeta::from_track_meta(&meta)
                        })
                    };
                    let result = queue::play_shuffled_deduped(
                        &mut self.queue.lock().unwrap_or_else(|error| error.into_inner()),
                        &parsed.tracks,
                        rand::random::<u32>(),
                        &lookup,
                        &self.recent_window(),
                    );
                    (result.tracks, 0)
                } else {
                    let index = parsed.index.unwrap_or(0);
                    if index >= parsed.tracks.len() {
                        return Err(ProtocolError::new(
                            error_codes::INVALID_REQUEST,
                            "index fora da fila",
                        ));
                    }
                    self.queue
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .reset(&parsed.tracks);
                    (parsed.tracks, index)
                };
                self.player.play(PlayRequest {
                    tracks,
                    index,
                    quality: parsed.quality,
                    device: parsed.device,
                    autoplay: parsed.autoplay.unwrap_or(false),
                    exclusive: parsed.exclusive.unwrap_or(false),
                    start_seconds: sanitize_start_seconds(parsed.start_seconds),
                    max_seconds: parsed.max_seconds,
                    source: parsed.source,
                });
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::QUEUE_SET => {
                let parsed = queue_set_params(params)?;
                {
                    let mut state = self.queue.lock().unwrap_or_else(|error| error.into_inner());
                    if parsed.tracks.is_empty() {
                        let view = self.player.queue();
                        if !view.tracks.is_empty() {
                            let stash = state.snapshot_for_stash(
                                view.tracks,
                                view.index,
                                view.source,
                            );
                            state.reset(&parsed.tracks);
                            state.store_stash(stash);
                        }
                    } else {
                        state.reset(&parsed.tracks);
                    }
                }
                self.player
                    .set_queue(parsed.tracks, parsed.index, parsed.source);
                self.persist_queue(true);
                Ok(json!({}))
            }
            methods::QUEUE_SHUFFLE => {
                let scope = scope_of(params);
                if params.get("scope").is_some() && scope.is_none() {
                    return Err(invalid("scope inválido"));
                }
                if let Some(scope) = scope {
                    return self.queue_shuffle_scoped(scope, params).await;
                }
                let view = self.player.queue();
                let status = self.player.snapshot();
                let is_playing = status.track_id.is_some()
                    && status.status != talune_protocol::playback_states::STOPPED;
                let meta = self.library_metadata();
                let lookup = |id: i64| {
                    meta.as_ref()
                        .and_then(|meta| meta.lookup(id))
                        .map(|meta| RecordingMeta::from_track_meta(&meta))
                };
                let mut result = queue::shuffle_deduped(
                    &mut self.queue.lock().unwrap_or_else(|error| error.into_inner()),
                    &view.tracks,
                    view.index,
                    is_playing,
                    params,
                    &lookup,
                    &self.recent_window(),
                )?;
                result.source = view.source.clone();
                self.player
                    .set_queue(result.tracks.clone(), result.index, view.source.clone());
                self.persist_queue(true);
                serde_json::to_value(&result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "shuffle inválido"))
            }
            methods::QUEUE_UNSHUFFLE => {
                let view = self.player.queue();
                let current = view.tracks.get(view.index).copied();
                let mut result = self
                    .queue
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .unshuffle(current);
                result.source = view.source.clone();
                self.player
                    .set_queue(result.tracks.clone(), result.index, view.source.clone());
                self.persist_queue(true);
                serde_json::to_value(&result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "unshuffle inválido"))
            }
            queue::QUEUE_SKIP_OCCURRENCE => {
                self.player.skip_occurrence();
                self.persist_queue(true);
                Ok(json!({}))
            }
            queue::QUEUE_RESTORE => {
                let stash = {
                    let mut state = self.queue.lock().unwrap_or_else(|error| error.into_inner());
                    match state.take_stash() {
                        Some(stash) => {
                            state.restore_stash(&stash);
                            stash
                        }
                        None => {
                            return Err(ProtocolError::new(
                                error_codes::QUEUE_EMPTY,
                                "nada para restaurar",
                            ));
                        }
                    }
                };
                self.player
                    .set_queue(stash.order, stash.index, stash.source);
                self.persist_queue(true);
                Ok(json!({}))
            }
            queue::QUEUE_BLOCK_ARTIST => {
                let parsed = BlockArtistParams::parse(params)?;
                self.set_artist_blocked(&parsed, true)?;
                Ok(json!({}))
            }
            queue::QUEUE_UNBLOCK_ARTIST => {
                let parsed = BlockArtistParams::parse(params)?;
                self.set_artist_blocked(&parsed, false)?;
                Ok(json!({}))
            }
            methods::DEVICES_LIST => {
                let devices = self.player.devices().map_err(output_error)?;
                serde_json::to_value(devices)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "devices inválidos"))
            }
            methods::QUALITY_SET => {
                let parsed: QualitySetParams = serde_json::from_value(params.clone())
                    .map_err(|_| invalid("quality ausente"))?;
                let quality =
                    parse_quality(&parsed.quality).ok_or_else(|| invalid("quality inválida"))?;
                self.player.set_quality(quality.to_string());
                if let Some(path) = self
                    .library_path
                    .as_deref()
                    .or(self.settings_path.as_deref())
                {
                    if let Ok(lib) = talune_library::Library::open(path) {
                        let _ = lib.save_requested_quality(&quality);
                    }
                }
                Ok(json!({}))
            }
            methods::CATALOG_HOME
            | methods::CATALOG_ARTIST
            | methods::CATALOG_ALBUM
            | methods::CATALOG_PLAYLIST
            | methods::CATALOG_MORE
            | methods::CATALOG_EXPLORE
            | methods::CATALOG_VIDEO
            | methods::COLLECTION_MIXES => {
                let api = self.catalog.as_ref().ok_or_else(|| unsupported(method))?;
                let mut page =
                    catalog::dispatch_remembering(api, &self.covers, method, params).await?;
                self.apply_saved(&mut page);
                serde_json::to_value(page)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "catalog inválido"))
            }
            methods::CATALOG_ALBUM_CREDITS => {
                let api = self.catalog.as_ref().ok_or_else(|| unsupported(method))?;
                let credits = catalog::album_credits(api, params).await?;
                serde_json::to_value(credits)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "créditos inválidos"))
            }
            catalog::CATALOG_ALBUM_REVIEW => {
                let api = self.catalog.as_ref().ok_or_else(|| unsupported(method))?;
                let review = catalog::album_review(api, params).await?;
                serde_json::to_value(review)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "resenha inválida"))
            }
            catalog::CATALOG_ARTIST_BIO => {
                let api = self.catalog.as_ref().ok_or_else(|| unsupported(method))?;
                let bio = catalog::artist_bio(api, params).await?;
                serde_json::to_value(bio)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "bio inválida"))
            }
            methods::COLLECTION_FEED => {
                let api = self.catalog.as_ref().ok_or_else(|| unsupported(method))?;
                let feed = catalog::feed_remembering(api, &self.covers, params).await?;
                serde_json::to_value(feed)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "feed inválido"))
            }
            methods::IMAGE_GET => {
                let service = self.images.as_ref().ok_or_else(|| unsupported(method))?;
                images::dispatch(service, params).await
            }
            methods::VIDEO_GET => {
                let service = self.videos.as_ref().ok_or_else(|| unsupported(method))?;
                videos::dispatch(service, params).await
            }
            methods::CACHE_STATS | methods::CACHE_PRUNE | methods::CACHE_CLEAR => {
                self.cache_dispatch(method, params)
            }
            methods::SETTINGS_GET | methods::SETTINGS_SET => {
                let path = self
                    .settings_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                let result = settings::dispatch(path, method, params)?;
                if method == methods::SETTINGS_SET {
                    self.apply_cache_budget();
                    self.sync_content_policy();
                }
                Ok(result)
            }
            methods::SEARCH => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                let req = search::request(params)?;
                if req.scope == talune_protocol::search_scopes::LIBRARY
                    && self.library_path.is_none()
                {
                    return Err(unsupported(method));
                }
                let live = search::Live {
                    client,
                    library_path: self.library_path.as_deref(),
                };
                let results = search::dispatch(&live, params).await?;
                serde_json::to_value(results)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "busca inválida"))
            }
            methods::SUGGEST => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                let (query, limit) = search::suggest_params(params)?;
                let suggestions = client
                    .autocomplete(&query, limit)
                    .await
                    .map_err(internal_retryable)?;
                serde_json::to_value(suggestions)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "sugestão inválida"))
            }
            methods::TRACK => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                let id = search::track_id(params)?;
                let raw = client.track(id).await.map_err(internal_retryable)?;
                let detail = talune_api::catalog::track_detail(&raw)
                    .ok_or_else(|| invalid("faixa inválida"))?;
                serde_json::to_value(detail)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "faixa inválida"))
            }
            methods::LYRICS => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                let id = search::lyrics_id(params)?;
                // Tipado (TIDAL -> LRCLIB fica para o cliente com titulo/
                // artista); sem letra, cai no Value cru de antes (vazio).
                match client.lyrics_typed(id).await {
                    Ok(Some(lyrics)) => {
                        let text = lyrics
                            .lines
                            .iter()
                            .map(|line| line.text.as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        let mut value = serde_json::to_value(&lyrics).unwrap_or(Value::Null);
                        if let Some(object) = value.as_object_mut() {
                            object.insert("track_id".into(), json!(id));
                            object.insert("text".into(), json!(text));
                        }
                        Ok(value)
                    }
                    Ok(None) => Ok(json!({ "track_id": id, "text": "" })),
                    Err(_) => Ok(client.lyrics(id).await.map_err(internal_retryable)?),
                }
            }
            methods::LIBRARY_QUERY => {
                let path = self
                    .library_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                let api = library::FileLibrary::new(path.to_path_buf());
                let result = library::dispatch(&api, params).await?;
                serde_json::to_value(result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "biblioteca inválida"))
            }
            methods::LIBRARY_STATS => {
                let path = self
                    .library_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                library::stats_of(path)
            }
            methods::LIBRARY_SYNC => {
                let path = self
                    .library_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                let user = self.session_user(client)?;
                library::sync_with(path, client, &user).await
            }
            methods::LIBRARY_SAVE | methods::LIBRARY_REMOVE => {
                let path = self.library_path.as_deref().ok_or_else(|| {
                    unsupported_reason(method, "biblioteca local não configurada")
                })?;
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unauthorized("sessão necessária"))?;
                let user = self.session_user(client)?;
                let result = library::save(path, client, &user, method, params).await?;
                serde_json::to_value(result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "biblioteca inválida"))
            }
            methods::LIBRARY_RECENTS => {
                let path = self
                    .library_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                let result = library::recents(path, params)?;
                serde_json::to_value(result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "recentes inválidos"))
            }
            methods::LIBRARY_RECENTS_REMOVE => {
                let path = self
                    .library_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                let result = library::recents_remove(path, params)?;
                if result.removed {
                    let _ = self.events.send(library::recents_event());
                }
                serde_json::to_value(result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "recentes inválidos"))
            }
            methods::LIBRARY_HISTORY => {
                let path = self
                    .library_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                let result = library::history(path, params)?;
                serde_json::to_value(result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "histórico inválido"))
            }
            methods::LIBRARY_RECENT_ALBUMS => {
                let path = self
                    .library_path
                    .as_deref()
                    .ok_or_else(|| unsupported(method))?;
                let result = library::recent_albums(path, params)?;
                serde_json::to_value(result)
                    .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "adições inválidas"))
            }
            methods::AUTH_STATUS
            | methods::AUTH_LOGIN
            | methods::AUTH_COMPLETE
            | methods::AUTH_LOGOUT => {
                let api = self.login.as_ref().ok_or_else(|| unsupported(method))?;
                auth::dispatch(api, method, params, &self.country).await
            }
            methods::SCROBBLE_STATUS
            | methods::SCROBBLE_LOGIN
            | methods::SCROBBLE_COMPLETE
            | methods::SCROBBLE_LOGOUT => {
                let service = self.scrobble.as_ref().ok_or_else(|| {
                    unsupported_reason(
                        method,
                        "Last.fm não configurado no core: defina TALUNE_LASTFM_API_KEY e TALUNE_LASTFM_API_SECRET",
                    )
                })?;
                scrobble::dispatch(service, method, params).await
            }
            methods::PLAYLIST_CREATE
            | methods::PLAYLIST_UPDATE
            | methods::PLAYLIST_DELETE
            | methods::PLAYLIST_ADD
            | methods::PLAYLIST_REMOVE
            | methods::PLAYLIST_REORDER
            | methods::PLAYLIST_COVER => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                collection_edit::playlist(client, method, params).await
            }
            methods::FAVORITES_LIST | methods::FAVORITES_ADD | methods::FAVORITES_REMOVE => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                let user = self.session_user(client)?;
                collection_edit::favorites(client, &user, method, params).await
            }
            methods::FOLDERS_LIST
            | methods::FOLDERS_CREATE
            | methods::FOLDERS_DELETE
            | methods::FOLDERS_MOVE => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                collection_edit::folders(client, method, params).await
            }
            methods::ACCOUNT_ME => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                collection_edit::account(client).await
            }
            methods::ACTIVITY_TIMELINE | methods::ACTIVITY_TOP_ARTISTS => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                collection_edit::activity(client, method, params).await
            }
            methods::COLLECTION_SAVE_LATER
            | methods::COLLECTION_SAVE_LATER_ADD
            | methods::COLLECTION_SAVE_LATER_REMOVE => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                collection_edit::save_later(client, method, params).await
            }
            methods::UPLOADS_LIST
            | methods::UPLOADS_CREATE_RELEASE
            | methods::UPLOADS_CREATE_TRACK
            | methods::UPLOADS_DELETE_TRACK
            | methods::UPLOADS_DELETE_RELEASE => {
                let client = self
                    .api_client
                    .as_ref()
                    .ok_or_else(|| unsupported(method))?;
                collection_edit::uploads(client, method, params).await
            }
            methods::DOWNLOADS_LIST | methods::DOWNLOADS_REMOVE => {
                let Some(path) = self.library_path.as_ref() else {
                    return Err(unsupported(method));
                };
                let lib = Library::open(path).map_err(internal_retryable)?;
                match method {
                    methods::DOWNLOADS_LIST => {
                        let items = lib.download_list().map_err(internal_retryable)?;
                        let items: Vec<Value> = items
                            .into_iter()
                            .map(|entry| {
                                let item = talune_protocol::payloads::CatalogItem::new(
                                    talune_protocol::item_types::TRACK,
                                    entry.track_id.to_string(),
                                    String::new(),
                                );
                                serde_json::to_value(item).unwrap_or(Value::Null)
                            })
                            .collect();
                        let total = items.len() as u64;
                        Ok(json!({ "items": items, "total": total }))
                    }
                    _ => {
                        let track_id = params["track_id"]
                            .as_i64()
                            .ok_or_else(|| invalid("track_id ausente"))?;
                        let removed = lib.download_remove(track_id).map_err(internal_retryable)?;
                        Ok(json!({ "track_id": track_id, "removed": removed }))
                    }
                }
            }
            methods::DOWNLOADS_ADD => Err(unsupported_reason(
                method,
                "downloads offline: loja pronta (talune-library), falta baixar os segmentos do manifesto no core",
            )),
            methods::COLLECTION_PURCHASES => Err(unsupported_reason(
                method,
                "sem fonte na API do core para compras",
            )),
            other => Err(ProtocolError::new(
                error_codes::UNSUPPORTED_METHOD,
                format!("método não suportado: {other}"),
            )),
        }
    }

    fn session_user(&self, client: &V1Client) -> Result<String, ProtocolError> {
        self.api_user
            .as_deref()
            .map(str::trim)
            .filter(|user| !user.is_empty())
            .map(str::to_owned)
            .or_else(|| client.session_user_id())
            .ok_or_else(|| unauthorized("sessão necessária"))
    }

    fn status_value(&self) -> Value {
        let mut snapshot = self.player.snapshot();
        if let Some(track_id) = snapshot.track_id {
            snapshot.saved = self.track_saved(track_id);
        }
        serde_json::to_value(snapshot).unwrap_or(Value::Null)
    }

    pub fn track_saved(&self, track_id: i64) -> Option<bool> {
        let path = self.library_path.as_deref()?;
        library::track_saved(path, track_id)
    }

    pub fn wire_event(&self, event: &PlayerEvent) -> Result<Event, ProtocolError> {
        match event {
            PlayerEvent::TrackStarted(started) => {
                let mut enriched = started.clone();
                enriched.saved = self.track_saved(started.track_id);
                Event::with_payload(talune_protocol::events::TRACK_STARTED, &enriched)
            }
            _ => event.to_event(),
        }
    }

    fn apply_saved(&self, page: &mut talune_protocol::payloads::CatalogPage) {
        if self.api_client.is_none() {
            return;
        }
        let Some(path) = self.library_path.as_deref() else {
            return;
        };
        let Some(state) = library::saved_state(path) else {
            return;
        };
        library::apply_saved(page, &state);
    }

    fn cache_dispatch(&self, method: &str, params: &Value) -> Result<Value, ProtocolError> {
        if cache::scope(params)? != talune_protocol::cache_scopes::COVERS {
            return Err(unsupported(method));
        }
        let images = self.images.as_ref().ok_or_else(|| unsupported(method))?;
        let videos = self.videos.as_ref().ok_or_else(|| unsupported(method))?;
        let path = self
            .settings_path
            .as_deref()
            .ok_or_else(|| unsupported(method))?;
        cache::dispatch(
            method,
            images.cache(),
            videos.cache(),
            settings::cache_budget_bytes(path),
        )
    }

    fn covers_cache_complete(&self) -> bool {
        self.images.is_some() && self.videos.is_some() && self.settings_path.is_some()
    }

    fn queue_value(&self) -> Value {
        let view = self.player.queue();
        let state = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        serde_json::to_value(state.snapshot(view.tracks, view.index, view.source))
            .unwrap_or(Value::Null)
    }

    async fn play_scoped(
        &self,
        parsed: PlayParams,
        scope: talune_protocol::payloads::QueueShuffleScope,
    ) -> Result<Value, ProtocolError> {
        if !scope.is_valid() {
            return Err(invalid("scope inválido"));
        }
        let order_seed = scope.seed.unwrap_or_else(rand::random::<u32>);
        let resolved = scope::resolve(
            self.catalog.as_ref(),
            self.library_path.as_deref(),
            &scope,
            order_seed,
        )
        .await?;
        let (tracks, index) = if parsed.shuffle == Some(true) {
            let pivot = parsed
                .index
                .and_then(|index| resolved.tracks.get(index).copied());
            let meta = self.library_metadata();
            let lookup = |id: i64| {
                meta.as_ref()
                    .and_then(|meta| meta.lookup(id))
                    .map(|meta| RecordingMeta::from_track_meta(&meta))
            };
            let result = self
                .queue
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .shuffle_scoped_deduped(
                    &resolved.tracks,
                    order_seed,
                    pivot,
                    resolved.scope.clone(),
                    &lookup,
                    &self.recent_window(),
                );
            (result.tracks, 0)
        } else {
            let index = parsed.index.unwrap_or(0);
            if index >= resolved.tracks.len() {
                return Err(ProtocolError::new(
                    error_codes::INVALID_REQUEST,
                    "index fora da fila",
                ));
            }
            self.queue
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .mount(&resolved.tracks, resolved.scope.clone());
            (resolved.tracks, index)
        };
        self.player.play(PlayRequest {
            tracks,
            index,
            quality: parsed.quality,
            device: parsed.device,
            autoplay: parsed.autoplay.unwrap_or(false),
            exclusive: parsed.exclusive.unwrap_or(false),
            start_seconds: sanitize_start_seconds(parsed.start_seconds),
            max_seconds: parsed.max_seconds,
            source: Some(resolved.source),
        });
        self.persist_queue(true);
        Ok(json!({}))
    }

    async fn queue_shuffle_scoped(
        &self,
        scope: talune_protocol::payloads::QueueShuffleScope,
        params: &Value,
    ) -> Result<Value, ProtocolError> {
        let parsed: talune_protocol::payloads::QueueShuffleParams =
            serde_json::from_value(params.clone()).map_err(|_| invalid("params inválidos"))?;
        let order_seed = parsed
            .seed
            .or(scope.seed)
            .unwrap_or_else(rand::random::<u32>);
        let resolved = scope::resolve(
            self.catalog.as_ref(),
            self.library_path.as_deref(),
            &scope,
            order_seed,
        )
        .await?;
        let view = self.player.queue();
        let status = self.player.snapshot();
        let is_playing =
            status.track_id.is_some() && status.status != talune_protocol::playback_states::STOPPED;
        let pivot = match parsed.pivot {
            Some(explicit) => explicit,
            None if is_playing => view.tracks.get(view.index).copied(),
            None => None,
        };
        let meta = self.library_metadata();
        let lookup = |id: i64| {
            meta.as_ref()
                .and_then(|meta| meta.lookup(id))
                .map(|meta| RecordingMeta::from_track_meta(&meta))
        };
        let mut result = self
            .queue
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .shuffle_scoped_deduped(
                &resolved.tracks,
                order_seed,
                pivot,
                resolved.scope.clone(),
                &lookup,
                &self.recent_window(),
            );
        result.source = Some(resolved.source.clone());
        self.player
            .set_queue(result.tracks.clone(), result.index, Some(resolved.source));
        self.persist_queue(true);
        serde_json::to_value(&result)
            .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "shuffle inválido"))
    }
}

fn invalid(message: impl Into<String>) -> ProtocolError {
    ProtocolError::new(error_codes::INVALID_REQUEST, message)
}

fn unsupported(method: &str) -> ProtocolError {
    ProtocolError::new(
        error_codes::UNSUPPORTED_METHOD,
        format!("método não suportado: {method}"),
    )
}

fn unsupported_reason(method: &str, reason: &str) -> ProtocolError {
    ProtocolError::new(
        error_codes::UNSUPPORTED_METHOD,
        format!("método não suportado: {method} ({reason})"),
    )
}

fn unauthorized(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::UNAUTHORIZED, message)
}

fn internal_retryable(error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, error.to_string()).retryable()
}

fn output_error(error: OutputError) -> ProtocolError {
    let retryable = matches!(error, OutputError::Busy(_) | OutputError::Disconnected(_));
    let protocol = ProtocolError::new(error.code(), error.message());
    if retryable {
        protocol.retryable()
    } else {
        protocol
    }
}

fn object_or_empty(params: &Value) -> Value {
    match params {
        Value::Object(_) => params.clone(),
        _ => Value::Object(Default::default()),
    }
}

fn tracks_param(params: &Value) -> Vec<i64> {
    params
        .get("tracks")
        .and_then(Value::as_array)
        .map(|tracks| tracks.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

fn play_params(params: &Value) -> Result<PlayParams, ProtocolError> {
    let mut map = params.as_object().cloned().unwrap_or_default();
    map.insert("tracks".to_string(), Value::from(tracks_param(params)));
    serde_json::from_value(Value::Object(map)).map_err(|_| invalid("params inválidos"))
}

fn queue_set_params(params: &Value) -> Result<QueueSetParams, ProtocolError> {
    let mut map = params.as_object().cloned().unwrap_or_default();
    map.insert("tracks".to_string(), Value::from(tracks_param(params)));
    map.entry("index".to_string()).or_insert(Value::from(0));
    serde_json::from_value(Value::Object(map)).map_err(|_| invalid("params inválidos"))
}

fn scope_of(params: &Value) -> Option<talune_protocol::payloads::QueueShuffleScope> {
    params
        .get("scope")
        .and_then(|scope| serde_json::from_value(scope.clone()).ok())
}

fn sanitize_start_seconds(start: Option<f64>) -> f64 {
    match start {
        Some(value) if value.is_finite() && value > 0.0 => value,
        _ => 0.0,
    }
}

fn seek_seconds(params: &Value) -> Result<f64, ProtocolError> {
    let parsed: SeekParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid("seconds ausente"))?;
    if !parsed.seconds.is_finite() {
        return Err(invalid("seconds inválido"));
    }
    Ok(parsed.seconds.max(0.0))
}
