use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use serde::de::DeserializeOwned;
use serde_json::Value;
use talune_api::{FavoriteError, V1Client};
use talune_library::{
    Library, PlayOrigin, PlayRecord, PlayedTrack, QueryError, QueryPage, SavedState,
};
use talune_player::PlayerEvent;
use talune_protocol::events;
use talune_protocol::item_types;
use talune_protocol::payloads::{
    LibraryHistoryParams, LibraryHistoryResult, LibraryQueryParams, LibraryQueryResult,
    LibraryRecentAlbumsParams, LibraryRecentAlbumsResult, LibraryRecentsParams,
    LibraryRecentsRemoveParams, LibraryRecentsRemoveResult, LibraryRecentsResult,
    LibrarySaveParams, LibrarySaveResult, QueueSource, TrackDetail, TrackEnded, TrackStarted,
};
use talune_protocol::{
    error_codes, library_kinds, library_limits, library_save_kinds, ProtocolError,
};

use crate::covers::{self, CollectionCovers};

pub type LibraryFuture<'a> =
    Pin<Box<dyn Future<Output = Result<QueryPage, QueryError>> + Send + 'a>>;

pub trait LibraryApi: Send + Sync {
    fn query<'a>(
        &'a self,
        kind: &'a str,
        limit: u32,
        offset: u32,
        sort: Option<&'a str>,
        downloaded: bool,
    ) -> LibraryFuture<'a>;
}

pub struct FileLibrary {
    path: PathBuf,
}

impl FileLibrary {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl LibraryApi for FileLibrary {
    fn query<'a>(
        &'a self,
        kind: &'a str,
        limit: u32,
        offset: u32,
        sort: Option<&'a str>,
        downloaded: bool,
    ) -> LibraryFuture<'a> {
        Box::pin(async move {
            let library = Library::open(&self.path)
                .map_err(|error| QueryError::Database(anyhow::Error::msg(error.to_string())))?;
            library.query_with_downloaded(kind, limit, offset, sort, downloaded)
        })
    }
}

pub async fn dispatch(
    api: &dyn LibraryApi,
    params: &Value,
) -> Result<LibraryQueryResult, ProtocolError> {
    let params: LibraryQueryParams = decode(params)?;
    if params.kind.trim().is_empty() {
        return Err(invalid("kind inválido"));
    }
    if library_kinds::item_type(&params.kind).is_none() {
        return Err(invalid("kind inválido"));
    }
    let limit = params.limit();
    if !(library_limits::MIN..=library_limits::MAX).contains(&limit) {
        return Err(invalid("limite inválido"));
    }
    let page = api
        .query(
            &params.kind,
            limit,
            params.offset(),
            params.sort.as_deref(),
            params.downloaded.unwrap_or(false),
        )
        .await
        .map_err(failure)?;
    Ok(LibraryQueryResult {
        items: page.items,
        total: page.total,
    })
}

pub async fn save(
    path: &Path,
    client: &V1Client,
    user: &str,
    method: &str,
    params: &Value,
) -> Result<LibrarySaveResult, ProtocolError> {
    let params: LibrarySaveParams = decode(params)?;
    let id = params.id.trim();
    if !library_save_kinds::is_known(params.kind.trim()) {
        return Err(invalid("kind inválido"));
    }
    if !is_valid_id(id) {
        return Err(invalid("id inválido"));
    }
    let saved = method == talune_protocol::methods::LIBRARY_SAVE;
    let kind = params.kind.trim().to_string();
    let result = if saved {
        client.add_favorite(user, &kind, id).await
    } else {
        client.remove_favorite(user, &kind, id).await
    };
    result.map_err(favorite_failure)?;
    let library = Library::open(path).map_err(database)?;
    library.mark_saved(&kind, id, saved).map_err(database)?;
    Ok(LibrarySaveResult {
        kind,
        id: id.to_string(),
        saved,
    })
}

pub fn recents(path: &Path, params: &Value) -> Result<LibraryRecentsResult, ProtocolError> {
    let params: LibraryRecentsParams = decode(params)?;
    if !params.is_valid() {
        return Err(invalid("limite inválido"));
    }
    let library = Library::open(path).map_err(database)?;
    let mut days = library
        .recents(params.day_limit(), params.entry_limit())
        .map_err(database)?;
    for entry in days.iter_mut().flat_map(|day| day.entries.iter_mut()) {
        entry
            .image_id
            .take_if(|image_id| !covers::is_live(image_id));
    }
    Ok(LibraryRecentsResult { days })
}

pub fn recents_remove(
    path: &Path,
    params: &Value,
) -> Result<LibraryRecentsRemoveResult, ProtocolError> {
    let params: LibraryRecentsRemoveParams = decode(params)?;
    let kind = params.kind.trim();
    let item_id = params.item_id.trim();
    if kind.is_empty() || item_id.is_empty() {
        return Err(invalid("kind ou item_id inválido"));
    }
    let library = Library::open(path).map_err(database)?;
    let removed = library
        .remove_recent_origin(kind, item_id)
        .map_err(database)?;
    Ok(LibraryRecentsRemoveResult { removed })
}

pub fn history(path: &Path, params: &Value) -> Result<LibraryHistoryResult, ProtocolError> {
    let params: LibraryHistoryParams = decode_or_default(params)?;
    if !params.is_valid() {
        return Err(invalid("params inválido"));
    }
    let library = Library::open(path).map_err(database)?;
    library
        .history(params.limit(), params.cursor.as_deref())
        .map_err(failure)
}

pub fn recent_albums(
    path: &Path,
    params: &Value,
) -> Result<LibraryRecentAlbumsResult, ProtocolError> {
    let params: LibraryRecentAlbumsParams = decode_or_default(params)?;
    if !params.is_valid() {
        return Err(invalid("limite inválido"));
    }
    let library = Library::open(path).map_err(database)?;
    library
        .recent_albums(params.limit(), params.offset())
        .map_err(failure)
}

pub fn saved_state(path: &Path) -> Option<talune_library::SavedState> {
    Library::open(path).ok()?.saved_state().ok()
}

pub fn track_saved(path: &Path, track_id: i64) -> Option<bool> {
    let state = saved_state(path)?;
    state.saved(library_save_kinds::TRACK, &track_id.to_string())
}

pub fn apply_saved(page: &mut talune_protocol::payloads::CatalogPage, state: &SavedState) {
    if let Some(item) = page.item.as_mut() {
        item.saved = state.saved(&item.item_type, &item.id);
    }
    for section in &mut page.sections {
        for item in &mut section.items {
            item.saved = state.saved(&item.item_type, &item.id);
        }
    }
}

#[derive(Default)]
pub struct PlayTracker {
    started: Option<StartedPlay>,
    covers: Arc<CollectionCovers>,
}

struct StartedPlay {
    track_id: i64,
    started_at: Instant,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    image_id: Option<String>,
    duration_ms: Option<u64>,
    source: Option<QueueSource>,
}

impl PlayTracker {
    pub fn new(covers: Arc<CollectionCovers>) -> Self {
        Self {
            started: None,
            covers,
        }
    }

    pub fn observe(
        &mut self,
        event: &PlayerEvent,
        source: Option<&QueueSource>,
        path: Option<&Path>,
    ) -> PlayRecord {
        match event {
            PlayerEvent::TrackStarted(started) => self.on_started(started, source, path),
            PlayerEvent::TrackEnded(ended) => self.on_ended(ended, source, path),
            _ => PlayRecord::default(),
        }
    }

    fn on_started(
        &mut self,
        started: &TrackStarted,
        source: Option<&QueueSource>,
        path: Option<&Path>,
    ) -> PlayRecord {
        let mut changed = PlayRecord::default();
        if let Some(previous) = self.started.take() {
            let seconds = previous.started_at.elapsed().as_secs_f64();
            changed = record(
                path,
                &self.covers,
                previous.track_id,
                false,
                seconds,
                previous.source.as_ref(),
                Some(&previous),
            );
        }
        let play = StartedPlay {
            track_id: started.track_id,
            started_at: Instant::now(),
            title: started.title.clone(),
            artist: started.artist.clone(),
            album: started.album.clone(),
            image_id: started.image_id.clone(),
            duration_ms: started.duration_ms,
            source: source.cloned(),
        };
        changed.recents |= touch(path, &self.covers, &play);
        self.started = Some(play);
        changed
    }

    pub fn complete_metadata(&mut self, detail: &TrackDetail, path: Option<&Path>) -> bool {
        let Some(play) = self
            .started
            .as_mut()
            .filter(|play| play.track_id == detail.id)
        else {
            return false;
        };
        play.title = play.title.take().or_else(|| detail.title.clone());
        play.artist = play.artist.take().or_else(|| detail.artist.clone());
        play.album = play.album.take().or_else(|| detail.album.clone());
        play.image_id = play.image_id.take().or_else(|| detail.image_id.clone());
        play.duration_ms = play.duration_ms.or(detail.duration_ms);
        touch(path, &self.covers, play)
    }

    fn on_ended(
        &mut self,
        ended: &TrackEnded,
        source: Option<&QueueSource>,
        path: Option<&Path>,
    ) -> PlayRecord {
        let started = self
            .started
            .take()
            .filter(|play| play.track_id == ended.track_id);
        let origin = started
            .as_ref()
            .and_then(|play| play.source.as_ref())
            .or(source);
        record(
            path,
            &self.covers,
            ended.track_id,
            ended.completed,
            ended.seconds,
            origin,
            started.as_ref(),
        )
    }
}

fn record(
    path: Option<&Path>,
    covers: &CollectionCovers,
    track_id: i64,
    completed: bool,
    seconds: f64,
    source: Option<&QueueSource>,
    started: Option<&StartedPlay>,
) -> PlayRecord {
    let Some(path) = path else {
        return PlayRecord::default();
    };
    let Ok(library) = Library::open(path) else {
        return PlayRecord::default();
    };
    let origin = play_origin(source, started, covers);
    let track = started.map(|play| PlayedTrack {
        title: play.title.clone(),
        artist: play.artist.clone(),
        album: play.album.clone(),
        image_id: play.image_id.clone(),
        duration_ms: play.duration_ms,
    });
    library
        .record_play_entry(
            track_id,
            completed,
            seconds,
            source
                .map(|source| source.kind.as_str())
                .unwrap_or("unknown"),
            origin.as_ref(),
            track.as_ref(),
        )
        .unwrap_or_default()
}

fn touch(path: Option<&Path>, covers: &CollectionCovers, started: &StartedPlay) -> bool {
    let Some(path) = path else {
        return false;
    };
    let Some(origin) = play_origin(started.source.as_ref(), Some(started), covers) else {
        return false;
    };
    let Ok(library) = Library::open(path) else {
        return false;
    };
    library.touch_recent_origin(&origin).unwrap_or_default()
}

fn play_origin(
    source: Option<&QueueSource>,
    started: Option<&StartedPlay>,
    covers: &CollectionCovers,
) -> Option<PlayOrigin> {
    let source = source?;
    let track_image = started.and_then(|play| play.image_id.clone());
    let is_playlist = source.kind == item_types::PLAYLIST;
    let track_artist = if is_playlist {
        None
    } else {
        started.and_then(|play| play.artist.clone())
    };
    let (image_id, fallback_image_id) = if is_playlist {
        let collection_image = source
            .item_id
            .as_deref()
            .and_then(|id| covers.cover_of(item_types::PLAYLIST, id));
        (collection_image, track_image)
    } else {
        (track_image, None)
    };
    let origin = PlayOrigin {
        kind: source.kind.clone(),
        title: source.title.clone(),
        subtitle: track_artist.clone(),
        item_type: source.item_type.clone(),
        item_id: source.item_id.clone(),
        image_id,
        fallback_image_id,
        owner: track_artist,
    };
    Some(with_title(
        &origin,
        started.and_then(|play| play.title.clone()),
    ))
}

fn with_title(origin: &PlayOrigin, title: Option<String>) -> PlayOrigin {
    let mut origin = origin.clone();
    if origin.title.trim().is_empty() {
        if let Some(title) = title {
            origin.title = title;
        }
    }
    origin
}

pub fn recents_event() -> talune_protocol::Event {
    talune_protocol::Event::new(events::LIBRARY_RECENTS_CHANGED, serde_json::json!({}))
}

pub fn history_event() -> talune_protocol::Event {
    talune_protocol::Event::new(events::LIBRARY_HISTORY_CHANGED, serde_json::json!({}))
}

pub fn stats_of(path: &Path) -> Result<Value, ProtocolError> {
    let library = Library::open(path).map_err(|error| {
        ProtocolError::new(error_codes::INTERNAL, error.to_string()).retryable()
    })?;
    let stats = library.stats().map_err(|error| {
        ProtocolError::new(error_codes::INTERNAL, error.to_string()).retryable()
    })?;
    Ok(serde_json::json!({
        "tracks": stats.tracks,
        "albums": stats.albums,
        "artists": stats.artists,
        "playlists": stats.playlists,
        "downloads": stats.downloads,
        "history": stats.history
    }))
}

pub async fn sync_with(path: &Path, client: &V1Client, user: &str) -> Result<Value, ProtocolError> {
    let mut library = Library::open(path).map_err(|error| {
        ProtocolError::new(error_codes::INTERNAL, error.to_string()).retryable()
    })?;
    let stats = library
        .sync_favorites(client, user)
        .await
        .map_err(|error| {
            ProtocolError::new(error_codes::INTERNAL, error.to_string()).retryable()
        })?;
    Ok(serde_json::json!({
        "tracks": stats.tracks,
        "albums": stats.albums,
        "artists": stats.artists,
        "playlists": stats.playlists
    }))
}

fn failure(error: QueryError) -> ProtocolError {
    match error {
        QueryError::UnknownKind(_) | QueryError::InvalidLimit(_) => invalid("params inválido"),
        QueryError::InvalidCursor => invalid("cursor inválido"),
        QueryError::Database(error) => ProtocolError::new(error_codes::INTERNAL, error.to_string()),
    }
}

fn favorite_failure(error: FavoriteError) -> ProtocolError {
    let mut protocol = ProtocolError::new(error.code(), error.message());
    if error.retryable() {
        protocol = protocol.retryable();
    }
    if let Some(seconds) = error.retry_after_seconds() {
        protocol.details = serde_json::json!({ "retry_after_seconds": seconds });
    }
    protocol
}

fn database(error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, error.to_string())
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn decode<T: DeserializeOwned>(params: &Value) -> Result<T, ProtocolError> {
    serde_json::from_value(params.clone()).map_err(|_| invalid("params inválido"))
}

fn decode_or_default<T: DeserializeOwned + Default>(params: &Value) -> Result<T, ProtocolError> {
    if params.is_null() {
        return Ok(T::default());
    }
    decode(params)
}

fn invalid(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::INVALID_REQUEST, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;
    use talune_protocol::item_types;
    use talune_protocol::payloads::CatalogItem;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Seen {
        kind: String,
        limit: u32,
        offset: u32,
        sort: Option<String>,
        downloaded: bool,
    }

    struct Fake {
        seen: Mutex<Vec<Seen>>,
        page: QueryPage,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                page: QueryPage {
                    items: vec![CatalogItem::new(item_types::ALBUM, "1", "Álbum")],
                    total: 1,
                },
            }
        }
    }

    impl LibraryApi for Fake {
        fn query<'a>(
            &'a self,
            kind: &'a str,
            limit: u32,
            offset: u32,
            sort: Option<&'a str>,
            downloaded: bool,
        ) -> LibraryFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(Seen {
                    kind: kind.to_owned(),
                    limit,
                    offset,
                    sort: sort.map(str::to_owned),
                    downloaded,
                });
            Box::pin(async move { Ok(self.page.clone()) })
        }
    }

    #[tokio::test]
    async fn dispatch_routes_the_query_and_applies_defaults() {
        let fake = Fake::new();
        let result = dispatch(&fake, &json!({"kind": "albums"}))
            .await
            .expect("query");
        assert_eq!(result.total, 1);
        assert_eq!(result.items.len(), 1);
        assert_eq!(
            *fake.seen.lock().unwrap_or_else(|error| error.into_inner()),
            vec![Seen {
                kind: "albums".into(),
                limit: library_limits::DEFAULT,
                offset: 0,
                sort: None,
                downloaded: false,
            }]
        );
    }

    #[tokio::test]
    async fn dispatch_keeps_explicit_offset_and_sort() {
        let fake = Fake::new();
        dispatch(
            &fake,
            &json!({"kind": "tracks", "limit": 10, "offset": 20, "sort": "release"}),
        )
        .await
        .expect("query");
        assert_eq!(
            *fake.seen.lock().unwrap_or_else(|error| error.into_inner()),
            vec![Seen {
                kind: "tracks".into(),
                limit: 10,
                offset: 20,
                sort: Some("release".into()),
                downloaded: false,
            }]
        );
    }

    #[tokio::test]
    async fn invalid_params_never_reach_the_library() {
        let fake = Fake::new();
        for params in [
            json!({}),
            json!({"kind": ""}),
            json!({"kind": "future"}),
            json!({"kind": "albums", "limit": 0}),
            json!({"kind": "albums", "limit": 101}),
            json!({"kind": "albums", "offset": -1}),
        ] {
            let error = dispatch(&fake, &params)
                .await
                .expect_err("params inválidos");
            assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
        }
        assert!(fake
            .seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[test]
    fn saved_state_marks_the_page_item_and_every_section_item() {
        use talune_protocol::item_types;
        use talune_protocol::payloads::{CatalogItem, CatalogPage, CatalogSection};

        let mut saved = SavedState {
            keys: std::collections::HashSet::new(),
            synced: true,
        };
        saved.keys.insert(format!("{}\u{1f}5", item_types::ARTIST));
        saved
            .keys
            .insert(format!("{}\u{1f}p-1", item_types::PLAYLIST));

        let mut page = CatalogPage::new(vec![CatalogSection::new(
            "albums",
            "albums",
            "Álbuns",
            vec![
                CatalogItem::new(item_types::ALBUM, "9", "Álbum"),
                CatalogItem::new(item_types::PLAYLIST, "p-1", "Mix"),
                CatalogItem::new(item_types::VIDEO, "7", "Clipe"),
            ],
        )]);
        page.item = Some(CatalogItem::new(item_types::ARTIST, "5", "Artista"));
        apply_saved(&mut page, &saved);

        assert_eq!(page.item.as_ref().unwrap().saved, Some(true));
        assert_eq!(page.sections[0].items[0].saved, Some(false));
        assert_eq!(page.sections[0].items[1].saved, Some(true));
        assert_eq!(page.sections[0].items[2].saved, Some(false));

        saved.synced = false;
        apply_saved(&mut page, &saved);
        assert_eq!(page.sections[0].items[0].saved, None);
    }
}
