mod history;
mod recent_albums;
mod search;

pub use search::{SearchFilter, SearchRequest, SearchSort};

use anyhow::{anyhow, Result};
use chrono::{DateTime, Local, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use talune_api::{V1Client, V2Client};
use talune_protocol::payloads::{CatalogItem, Quality, QueueSource, RecentsDay, RecentsEntry};
use talune_protocol::{
    cover_settings, image_limits, item_types, library_kinds, library_limits, library_sorts,
    repeat_modes, scrobble_settings,
};

/// Chaves de conteúdo do wire 1.30 (viram `content_settings::*` quando o pin
/// do protocolo subir de 1.27).
pub mod content_keys {
    pub const KEY_ALLOW_EXPLICIT: &str = "content.allow_explicit";
    pub const KEY_BLOCKED_ARTISTS: &str = "content.blocked_artists";

    pub const DEFAULT_ALLOW_EXPLICIT: bool = true;

    pub fn is_key(key: &str) -> bool {
        key == KEY_ALLOW_EXPLICIT || key == KEY_BLOCKED_ARTISTS
    }
}

/// Metadados de faixa favoritada para o motor (dedupe, bloqueio, explicit).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FavoriteTrackMeta {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artist_id: Option<String>,
    pub duration_ms: Option<u64>,
    pub explicit: Option<bool>,
    pub isrc: Option<String>,
}

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS favorites (
  entity_type   TEXT NOT NULL,
  entity_id     TEXT NOT NULL,
  title         TEXT NOT NULL,
  subtitle      TEXT,
  album_id      TEXT,
  artist_id     TEXT,
  created_ms    INTEGER NOT NULL,
  audio_quality TEXT,
  label         TEXT,
  cover_path    TEXT,
  release_date  TEXT,
  duration_ms   INTEGER,
  explicit      INTEGER,
  description   TEXT,
  item_count    INTEGER,
  synced_at     INTEGER NOT NULL,
  album_title   TEXT,
  track_number  INTEGER,
  volume_number INTEGER,
  isrc          TEXT,
  PRIMARY KEY (entity_type, entity_id)
);

CREATE TABLE IF NOT EXISTS downloads (
  track_id      TEXT PRIMARY KEY,
  path          TEXT NOT NULL,
  quality       TEXT,
  size_bytes    INTEGER NOT NULL,
  downloaded_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS play_history (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  track_id        TEXT NOT NULL,
  played_at       INTEGER NOT NULL,
  completed       INTEGER NOT NULL DEFAULT 0,
  source          TEXT,
  seconds         REAL NOT NULL DEFAULT 0,
  title           TEXT,
  artist          TEXT,
  album           TEXT,
  image_id        TEXT,
  duration_ms     INTEGER,
  origin_title    TEXT,
  origin_item_type TEXT,
  origin_item_id  TEXT
);

CREATE TABLE IF NOT EXISTS queue_state (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  payload    TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_meta (
  key   TEXT PRIMARY KEY,
  value TEXT
);

CREATE TABLE IF NOT EXISTS settings (
  key   TEXT PRIMARY KEY,
  value TEXT
);

CREATE TABLE IF NOT EXISTS scrobbles (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  artist          TEXT NOT NULL,
  title           TEXT NOT NULL,
  album           TEXT,
  duration_ms     INTEGER NOT NULL,
  played_at       INTEGER NOT NULL,
  attempts        INTEGER NOT NULL DEFAULT 0,
  sent            INTEGER NOT NULL DEFAULT 0,
  next_attempt_ms INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS recent_origins (
  origin_key     TEXT PRIMARY KEY,
  kind           TEXT NOT NULL,
  title          TEXT NOT NULL DEFAULT '',
  subtitle       TEXT,
  item_type      TEXT,
  item_id        TEXT,
  image_id       TEXT,
  owner          TEXT,
  play_count     INTEGER NOT NULL DEFAULT 0,
  last_played_at INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_fav_type_created ON favorites (entity_type, created_ms DESC);
CREATE INDEX IF NOT EXISTS idx_fav_label ON favorites (entity_type, label);
CREATE INDEX IF NOT EXISTS idx_fav_quality ON favorites (entity_type, audio_quality);
CREATE INDEX IF NOT EXISTS idx_hist_track ON play_history (track_id);
CREATE INDEX IF NOT EXISTS idx_hist_played ON play_history (played_at DESC);
CREATE INDEX IF NOT EXISTS idx_scrobble_pending ON scrobbles (sent, next_attempt_ms);
CREATE INDEX IF NOT EXISTS idx_recent_origins_recency ON recent_origins (last_played_at DESC);
"#;

const HISTORY_LIMIT: i64 = 5000;
const RECENT_ORIGINS_LIMIT: i64 = 100;
const SCHEMA_VERSION: i64 = 8;
const QUEUE_STATE_VERSION: u32 = 1;
const SCROBBLE_BACKOFF_BASE_MS: i64 = 60_000;
const SCROBBLE_BACKOFF_MAX_MS: i64 = 3_600_000;
pub const PLAY_SECONDS_THRESHOLD: f64 = 30.0;

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("diretório de dados indisponível")]
    DataDirectory,
    #[error("criar diretório da biblioteca: {0}")]
    CreateDirectory(#[source] std::io::Error),
    #[error("abrir SQLite: {0}")]
    Open(#[source] rusqlite::Error),
    #[error("aplicar schema da biblioteca: {0}")]
    Migrate(#[source] rusqlite::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    #[error("tipo de biblioteca desconhecido: {0}")]
    UnknownKind(String),
    #[error("limite inválido: {0}")]
    InvalidLimit(u32),
    #[error("cursor inválido")]
    InvalidCursor,
    #[error(transparent)]
    Database(#[from] anyhow::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    Albums,
    Artists,
    Tracks,
    Playlists,
    Favorites,
}

impl LibraryKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            library_kinds::ALBUMS => Some(Self::Albums),
            library_kinds::ARTISTS => Some(Self::Artists),
            library_kinds::TRACKS => Some(Self::Tracks),
            library_kinds::PLAYLISTS => Some(Self::Playlists),
            library_kinds::FAVORITES => Some(Self::Favorites),
            _ => None,
        }
    }

    fn entity_type(self) -> &'static str {
        match self {
            Self::Albums => "album",
            Self::Artists => "artist",
            Self::Tracks | Self::Favorites => "track",
            Self::Playlists => "playlist",
        }
    }

    fn item_type(self) -> &'static str {
        match self {
            Self::Albums => item_types::ALBUM,
            Self::Artists => item_types::ARTIST,
            Self::Tracks | Self::Favorites => item_types::TRACK,
            Self::Playlists => item_types::PLAYLIST,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibrarySort {
    Added,
    Alphabetical,
    Release,
    Artist,
}

impl LibrarySort {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some(library_sorts::ALPHABETICAL) => Self::Alphabetical,
            Some(library_sorts::RELEASE) => Self::Release,
            Some(library_sorts::ARTIST) => Self::Artist,
            _ => Self::Added,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPage {
    pub items: Vec<CatalogItem>,
    pub total: u64,
}

/// Um download registrado na biblioteca local.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadEntry {
    pub track_id: i64,
    pub path: String,
    pub quality: Option<String>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayOrigin {
    pub kind: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub item_type: Option<String>,
    pub item_id: Option<String>,
    pub image_id: Option<String>,
    pub fallback_image_id: Option<String>,
    pub owner: Option<String>,
}

impl PlayOrigin {
    fn eligible(&self) -> bool {
        matches!(
            self.kind.as_str(),
            item_types::ALBUM | item_types::ARTIST | item_types::PLAYLIST
        ) && self
            .item_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
    }

    fn origin_key(&self) -> String {
        match self.item_id.as_deref().filter(|id| !id.trim().is_empty()) {
            Some(id) => format!("{}\u{1f}{id}", self.kind),
            None => format!("{}\u{1f}{}", self.kind, self.title),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SavedState {
    pub keys: HashSet<String>,
    pub synced: bool,
}

impl SavedState {
    pub fn saved(&self, item_type: &str, id: &str) -> Option<bool> {
        let key = format!("{item_type}\u{1f}{id}");
        if self.keys.contains(&key) {
            Some(true)
        } else if self.synced {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub downloaded: bool,
    pub quality: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub tracks: u64,
    pub albums: u64,
    pub artists: u64,
    pub playlists: u64,
    pub downloads: u64,
    pub labels_pending: u64,
    pub history: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SyncStats {
    pub tracks: u64,
    pub albums: u64,
    pub artists: u64,
    pub playlists: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewScrobble {
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub duration_ms: u64,
    pub played_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingScrobble {
    pub id: i64,
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub duration_ms: u64,
    pub played_at: u64,
    pub attempts: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueueState {
    #[serde(default)]
    pub v: u32,
    #[serde(default)]
    pub tracks: Vec<i64>,
    #[serde(default, deserialize_with = "clamped_usize")]
    pub index: usize,
    #[serde(default, deserialize_with = "clamped_u64")]
    pub position_ms: u64,
    #[serde(default, deserialize_with = "clamped_u64")]
    pub duration_ms: u64,
    #[serde(default)]
    pub seed: Option<u32>,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub quality: String,
    #[serde(default)]
    pub source: Option<QueueSource>,
    #[serde(default)]
    pub original: Vec<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayRecord {
    pub history: bool,
    pub recents: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayedTrack {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub image_id: Option<String>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayedTrackRecord {
    pub track_id: i64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub image_id: Option<String>,
    pub duration_ms: Option<u64>,
    pub played_at: u64,
    pub completed: bool,
    pub seconds: f64,
    pub source: Option<String>,
    pub origin_title: Option<String>,
    pub origin_item_type: Option<String>,
    pub origin_item_id: Option<String>,
}

fn clamped_u64<'de, D>(deserializer: D) -> std::result::Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    let value = i64::deserialize(deserializer).unwrap_or(0);
    Ok(value.max(0) as u64)
}

fn clamped_usize<'de, D>(deserializer: D) -> std::result::Result<usize, D::Error>
where
    D: Deserializer<'de>,
{
    let value = i64::deserialize(deserializer).unwrap_or(0);
    Ok(value.max(0) as usize)
}

impl QueueState {
    fn normalize(&mut self) {
        self.v = QUEUE_STATE_VERSION;
        if self.tracks.is_empty() {
            self.index = 0;
            self.position_ms = 0;
            self.duration_ms = 0;
        } else {
            self.index = self.index.min(self.tracks.len() - 1);
        }
        if self.duration_ms > 0 && self.position_ms > self.duration_ms {
            self.position_ms = 0;
        }
        if !matches!(
            self.repeat.as_str(),
            repeat_modes::OFF | repeat_modes::ALL | repeat_modes::ONE
        ) {
            self.repeat = repeat_modes::OFF.to_string();
        }
        if self.shuffle {
            if self.original.is_empty() {
                self.original.clone_from(&self.tracks);
            }
        } else {
            self.seed = None;
            self.original.clear();
        }
    }
}

pub struct Library {
    conn: Connection,
}

impl Library {
    pub fn open(path: &Path) -> std::result::Result<Self, LibraryError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(LibraryError::CreateDirectory)?;
        }
        let conn = Connection::open(path).map_err(LibraryError::Open)?;
        let library = Self { conn };
        library.migrate().map_err(LibraryError::Migrate)?;
        Ok(library)
    }

    pub fn open_for_user(uid: &str) -> std::result::Result<Self, LibraryError> {
        let dir = dirs::data_dir()
            .ok_or(LibraryError::DataDirectory)?
            .join("Talune");
        Self::open(&dir.join(format!("library-{uid}.sqlite")))
    }

    fn migrate(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(SCHEMA)?;
        for (name, definition) in [
            ("album_id", "TEXT"),
            ("artist_id", "TEXT"),
            ("release_date", "TEXT"),
            ("duration_ms", "INTEGER"),
            ("explicit", "INTEGER"),
            ("description", "TEXT"),
            ("item_count", "INTEGER"),
            ("album_title", "TEXT"),
            ("track_number", "INTEGER"),
            ("volume_number", "INTEGER"),
            ("isrc", "TEXT"),
        ] {
            self.ensure_column("favorites", name, definition)?;
        }
        for (name, definition) in [
            ("seconds", "REAL NOT NULL DEFAULT 0"),
            ("title", "TEXT"),
            ("artist", "TEXT"),
            ("album", "TEXT"),
            ("image_id", "TEXT"),
            ("duration_ms", "INTEGER"),
            ("origin_title", "TEXT"),
            ("origin_item_type", "TEXT"),
            ("origin_item_id", "TEXT"),
        ] {
            self.ensure_column("play_history", name, definition)?;
        }
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_fav_album ON favorites (album_id);
             CREATE INDEX IF NOT EXISTS idx_fav_artist ON favorites (artist_id);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT);",
        )?;
        self.clear_playlist_attribution()?;
        self.conn
            .pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    }

    fn clear_playlist_attribution(&self) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE recent_origins SET subtitle = NULL, owner = NULL
             WHERE kind = ?1 AND (subtitle IS NOT NULL OR owner IS NOT NULL)",
            params![item_types::PLAYLIST],
        )?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, name: &str, definition: &str) -> rusqlite::Result<()> {
        let mut statement = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            if row.get::<_, String>(1)? == name {
                return Ok(());
            }
        }
        self.conn.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {name} {definition};"
        ))
    }

    pub async fn sync_favorites(&mut self, client: &V1Client, user: &str) -> Result<SyncStats> {
        let started = now_ms();
        let mut stats = SyncStats::default();
        for kind in ["track", "album", "artist", "playlist"] {
            let count = sync_kind(&mut self.conn, client, user, kind, started).await?;
            match kind {
                "track" => stats.tracks = count,
                "album" => stats.albums = count,
                "artist" => stats.artists = count,
                "playlist" => stats.playlists = count,
                _ => {}
            }
            self.conn.execute(
                "DELETE FROM favorites WHERE entity_type = ?1 AND synced_at <> ?2",
                params![kind, started],
            )?;
        }
        self.set_meta("last_sync_ms", &started.to_string())?;
        Ok(stats)
    }

    pub fn track_ids(&self, filter: &Filter) -> Result<Vec<i64>> {
        let mut statement = self.conn.prepare(
            "SELECT f.entity_id FROM favorites f
             LEFT JOIN downloads d ON d.track_id = f.entity_id
             WHERE f.entity_type = 'track'
               AND (?1 = 0 OR d.track_id IS NOT NULL)
               AND (?2 IS NULL OR COALESCE(d.quality, f.audio_quality) = ?2)
               AND (?3 IS NULL OR f.label = ?3)
             ORDER BY f.created_ms DESC",
        )?;
        let rows = statement.query_map(
            params![
                i64::from(filter.downloaded),
                filter.quality.as_deref(),
                filter.label.as_deref()
            ],
            |row| row.get::<_, String>(0),
        )?;
        let mut ids = Vec::new();
        for row in rows {
            if let Ok(id) = row?.parse() {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    pub fn albums(&self, filter: &Filter) -> Result<Vec<(i64, String)>> {
        self.entities("album", filter)
    }

    pub fn artists(&self, filter: &Filter) -> Result<Vec<(i64, String)>> {
        self.entities("artist", filter)
    }

    pub fn playlists(&self) -> Result<Vec<(String, String)>> {
        let mut statement = self.conn.prepare(
            "SELECT entity_id, title FROM favorites
             WHERE entity_type = 'playlist'
             ORDER BY created_ms DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut playlists = Vec::new();
        for row in rows {
            playlists.push(row?);
        }
        Ok(playlists)
    }

    pub fn query(
        &self,
        kind: &str,
        limit: u32,
        offset: u32,
        sort: Option<&str>,
    ) -> std::result::Result<QueryPage, QueryError> {
        self.query_with_downloaded(kind, limit, offset, sort, false)
    }

    pub fn query_with_downloaded(
        &self,
        kind: &str,
        limit: u32,
        offset: u32,
        sort: Option<&str>,
        downloaded: bool,
    ) -> std::result::Result<QueryPage, QueryError> {
        let kind = LibraryKind::parse(kind).ok_or_else(|| QueryError::UnknownKind(kind.into()))?;
        if !(library_limits::MIN..=library_limits::MAX).contains(&limit) {
            return Err(QueryError::InvalidLimit(limit));
        }
        self.query_page(kind, limit, offset, LibrarySort::parse(sort), downloaded)
            .map_err(QueryError::Database)
    }

    fn query_page(
        &self,
        kind: LibraryKind,
        limit: u32,
        offset: u32,
        sort: LibrarySort,
        downloaded: bool,
    ) -> Result<QueryPage> {
        let entity_type = kind.entity_type();
        let total: i64 = self.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM favorites f WHERE f.entity_type = ?1 AND ({})",
                downloaded_clause()
            ),
            params![entity_type, i64::from(downloaded)],
            |row| row.get(0),
        )?;
        let order = order_clause(sort);
        let sql = format!(
            "SELECT entity_id, title, subtitle, album_id, artist_id, audio_quality,
                    cover_path, release_date, duration_ms, explicit, description, item_count
             FROM favorites f
             WHERE f.entity_type = ?1
               AND ({})
             ORDER BY {order}
             LIMIT ?3 OFFSET ?4",
            downloaded_clause()
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                entity_type,
                i64::from(downloaded),
                i64::from(limit),
                i64::from(offset)
            ],
            |row| item_from_row(kind, row),
        )?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(QueryPage {
            items,
            total: total as u64,
        })
    }

    pub fn artists_with_tracks(&self) -> Result<Vec<(i64, String)>> {
        let mut statement = self.conn.prepare(
            "SELECT f.entity_id, f.title FROM favorites f
             WHERE f.entity_type = 'artist'
               AND EXISTS (
                 SELECT 1 FROM favorites t
                 WHERE t.entity_type = 'track' AND t.artist_id = f.entity_id)
             ORDER BY f.created_ms DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut artists = Vec::new();
        for row in rows {
            let (id, title) = row?;
            if let Ok(id) = id.parse() {
                artists.push((id, title));
            }
        }
        Ok(artists)
    }

    pub fn album_track_ids(&self, album_id: i64, filter: &Filter) -> Result<Vec<i64>> {
        let mut statement = self.conn.prepare(
            "SELECT f.entity_id FROM favorites f
             LEFT JOIN downloads d ON d.track_id = f.entity_id
             WHERE f.entity_type = 'track'
               AND f.album_id = ?1
               AND (?2 = 0 OR d.track_id IS NOT NULL)
               AND (?3 IS NULL OR COALESCE(d.quality, f.audio_quality) = ?3)
               AND (?4 IS NULL OR f.label = ?4)
             ORDER BY f.created_ms DESC",
        )?;
        let rows = statement.query_map(
            params![
                album_id.to_string(),
                i64::from(filter.downloaded),
                filter.quality.as_deref(),
                filter.label.as_deref()
            ],
            |row| row.get::<_, String>(0),
        )?;
        let mut ids = Vec::new();
        for row in rows {
            if let Ok(id) = row?.parse() {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    pub fn artist_track_ids(&self, artist_id: i64, filter: &Filter) -> Result<Vec<i64>> {
        let mut statement = self.conn.prepare(
            "SELECT f.entity_id FROM favorites f
             LEFT JOIN downloads d ON d.track_id = f.entity_id
             WHERE f.entity_type = 'track'
               AND f.artist_id = ?1
               AND (?2 = 0 OR d.track_id IS NOT NULL)
               AND (?3 IS NULL OR COALESCE(d.quality, f.audio_quality) = ?3)
               AND (?4 IS NULL OR f.label = ?4)
             ORDER BY f.created_ms DESC",
        )?;
        let rows = statement.query_map(
            params![
                artist_id.to_string(),
                i64::from(filter.downloaded),
                filter.quality.as_deref(),
                filter.label.as_deref()
            ],
            |row| row.get::<_, String>(0),
        )?;
        let mut ids = Vec::new();
        for row in rows {
            if let Ok(id) = row?.parse() {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    fn entities(&self, kind: &str, filter: &Filter) -> Result<Vec<(i64, String)>> {
        let mut statement = self.conn.prepare(
            "SELECT f.entity_id, f.title FROM favorites f
             WHERE f.entity_type = ?1
               AND (?2 = 0 OR EXISTS (
                     SELECT 1 FROM favorites t
                     JOIN downloads d ON d.track_id = t.entity_id
                     WHERE t.entity_type = 'track'
                       AND ((?1 = 'album' AND t.album_id = f.entity_id)
                         OR (?1 = 'artist' AND t.artist_id = f.entity_id))))
               AND (?3 IS NULL OR f.label = ?3)
             ORDER BY f.created_ms DESC",
        )?;
        let rows = statement.query_map(
            params![kind, i64::from(filter.downloaded), filter.label.as_deref()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        let mut entities = Vec::new();
        for row in rows {
            let (id, title) = row?;
            if let Ok(id) = id.parse() {
                entities.push((id, title));
            }
        }
        Ok(entities)
    }

    pub fn stats(&self) -> Result<Stats> {
        Ok(Stats {
            tracks: self.count("track")?,
            albums: self.count("album")?,
            artists: self.count("artist")?,
            playlists: self.count("playlist")?,
            downloads: self.scalar("SELECT COUNT(*) FROM downloads")?,
            labels_pending: self.scalar(
                "SELECT COUNT(*) FROM favorites WHERE entity_type = 'album' AND label IS NULL",
            )?,
            history: self.scalar("SELECT COUNT(*) FROM play_history")?,
        })
    }

    fn count(&self, kind: &str) -> Result<u64> {
        let mut statement = self
            .conn
            .prepare("SELECT COUNT(*) FROM favorites WHERE entity_type = ?1")?;
        Ok(statement.query_row(params![kind], |row| row.get::<_, i64>(0))? as u64)
    }

    fn scalar(&self, sql: &str) -> Result<u64> {
        Ok(self.conn.query_row(sql, [], |row| row.get::<_, i64>(0))? as u64)
    }

    pub async fn enrich_labels(&mut self, client: &V2Client, limit: u32) -> Result<u64> {
        self.propagate_labels()?;
        let ids: Vec<i64> = {
            let mut statement = self.conn.prepare(
                "SELECT entity_id FROM favorites
                 WHERE entity_type = 'album' AND label IS NULL LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| row.get::<_, String>(0))?;
            rows.filter_map(|row| row.ok().and_then(|id| id.parse().ok()))
                .collect()
        };
        let mut updated = 0;
        for id in ids {
            if let Some(label) = client.album_provider(id).await? {
                self.conn.execute(
                    "UPDATE favorites SET label = ?1 WHERE entity_type = 'album' AND entity_id = ?2",
                    params![label, id.to_string()],
                )?;
                updated += 1;
            }
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        }
        self.propagate_labels()?;
        Ok(updated)
    }

    fn propagate_labels(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE favorites SET label = (
               SELECT a.label FROM favorites a
               WHERE a.entity_type = 'album' AND a.entity_id = favorites.album_id
             ) WHERE entity_type = 'track' AND label IS NULL",
            [],
        )?;
        self.conn.execute(
            "UPDATE favorites SET label = (
               SELECT a.label FROM favorites a
               WHERE a.entity_type = 'album' AND a.artist_id = favorites.entity_id
                 AND a.label IS NOT NULL LIMIT 1
             ) WHERE entity_type = 'artist' AND label IS NULL",
            [],
        )?;
        Ok(())
    }

    pub fn index_downloads(&mut self, dir: &Path) -> Result<u64> {
        let mut seen = Vec::new();
        if dir.is_dir() {
            for entry in std::fs::read_dir(dir)? {
                let path = entry?.path();
                let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
                    continue;
                };
                if extension != "flac" && extension != "m4a" {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
                    continue;
                };
                let Some(track_id) = stem.split('-').next() else {
                    continue;
                };
                if track_id.parse::<i64>().is_err() {
                    continue;
                }
                let size = std::fs::metadata(&path)?.len() as i64;
                let quality = if extension == "flac" {
                    "LOSSLESS"
                } else {
                    "HIGH"
                };
                self.conn.execute(
                    "INSERT INTO downloads (track_id, path, quality, size_bytes, downloaded_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(track_id) DO UPDATE SET
                       path = excluded.path,
                       quality = excluded.quality,
                       size_bytes = excluded.size_bytes,
                       downloaded_at = excluded.downloaded_at",
                    params![track_id, path.to_string_lossy(), quality, size, now_ms()],
                )?;
                seen.push(track_id.to_string());
            }
        }
        let mut statement = self.conn.prepare("SELECT track_id, path FROM downloads")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut stale = Vec::new();
        for row in rows {
            let (id, path) = row?;
            if !Path::new(&path).exists() {
                stale.push(id);
            }
        }
        for id in stale {
            self.conn
                .execute("DELETE FROM downloads WHERE track_id = ?1", params![id])?;
        }
        Ok(seen.len() as u64)
    }

    /// Registra um download concluído (arquivo já em disco).
    pub fn download_register(
        &self,
        track_id: i64,
        path: &Path,
        quality: &str,
        size_bytes: u64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO downloads (track_id, path, quality, size_bytes, downloaded_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(track_id) DO UPDATE SET
               path = excluded.path,
               quality = excluded.quality,
               size_bytes = excluded.size_bytes,
               downloaded_at = excluded.downloaded_at",
            params![
                track_id.to_string(),
                path.to_string_lossy(),
                quality,
                size_bytes as i64,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// Os downloads registrados (track_id, caminho, qualidade, bytes).
    pub fn download_list(&self) -> Result<Vec<DownloadEntry>> {
        let mut statement = self.conn.prepare(
            "SELECT track_id, path, quality, size_bytes FROM downloads ORDER BY downloaded_at DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, path, quality, size) = row?;
            if let Ok(track_id) = id.parse::<i64>() {
                out.push(DownloadEntry {
                    track_id,
                    path,
                    quality,
                    size_bytes: size.max(0) as u64,
                });
            }
        }
        Ok(out)
    }

    /// Remove um download (registro + arquivo). Devolve se existia.
    pub fn download_remove(&self, track_id: i64) -> Result<bool> {
        let path: Option<String> = self
            .conn
            .query_row(
                "SELECT path FROM downloads WHERE track_id = ?1",
                params![track_id.to_string()],
                |row| row.get(0),
            )
            .ok();
        let Some(path) = path else {
            return Ok(false);
        };
        self.conn.execute(
            "DELETE FROM downloads WHERE track_id = ?1",
            params![track_id.to_string()],
        )?;
        let _ = std::fs::remove_file(path);
        Ok(true)
    }

    pub fn record_play(&self, track_id: i64, completed: bool, source: &str) -> Result<()> {
        self.record_play_with(track_id, completed, 0.0, source, None)
            .map(|_| ())
    }

    pub fn record_play_with(
        &self,
        track_id: i64,
        completed: bool,
        seconds: f64,
        source: &str,
        origin: Option<&PlayOrigin>,
    ) -> Result<bool> {
        self.record_play_with_metadata(track_id, completed, seconds, source, origin, None)
    }

    pub fn record_play_with_metadata(
        &self,
        track_id: i64,
        completed: bool,
        seconds: f64,
        source: &str,
        origin: Option<&PlayOrigin>,
        track: Option<&PlayedTrack>,
    ) -> Result<bool> {
        self.record_play_entry(track_id, completed, seconds, source, origin, track)
            .map(|record| record.recents)
    }

    pub fn record_play_entry(
        &self,
        track_id: i64,
        completed: bool,
        seconds: f64,
        source: &str,
        origin: Option<&PlayOrigin>,
        track: Option<&PlayedTrack>,
    ) -> Result<PlayRecord> {
        let played_at = now_ms();
        self.conn.execute(
            "INSERT INTO play_history
               (track_id, played_at, completed, source, seconds, title, artist, album,
                image_id, duration_ms, origin_title, origin_item_type, origin_item_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                track_id.to_string(),
                played_at,
                i64::from(completed),
                source,
                seconds,
                track.and_then(|track| track.title.as_deref()),
                track.and_then(|track| track.artist.as_deref()),
                track.and_then(|track| track.album.as_deref()),
                track.and_then(|track| track.image_id.as_deref()),
                track
                    .and_then(|track| track.duration_ms)
                    .map(|value| value as i64),
                origin.map(|origin| origin.title.as_str()),
                origin.and_then(|origin| origin.item_type.as_deref()),
                origin.and_then(|origin| origin.item_id.as_deref()),
            ],
        )?;
        self.conn.execute(
            "DELETE FROM play_history WHERE id NOT IN
             (SELECT id FROM play_history ORDER BY played_at DESC LIMIT ?1)",
            params![HISTORY_LIMIT],
        )?;
        let eligible = completed || seconds >= PLAY_SECONDS_THRESHOLD;
        let mut record = PlayRecord {
            history: eligible
                && track
                    .and_then(|track| track.title.as_deref())
                    .is_some_and(|title| !title.is_empty()),
            recents: false,
        };
        let Some(origin) = origin.filter(|origin| origin.eligible()) else {
            return Ok(record);
        };
        if !eligible {
            return Ok(record);
        }
        self.upsert_recent_origin(origin, played_at, 1)?;
        record.recents = true;
        Ok(record)
    }

    pub fn touch_recent_origin(&self, origin: &PlayOrigin) -> Result<bool> {
        if !origin.eligible() {
            return Ok(false);
        }
        self.upsert_recent_origin(origin, now_ms(), 0)?;
        Ok(true)
    }

    fn upsert_recent_origin(&self, origin: &PlayOrigin, played_at: i64, plays: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO recent_origins
               (origin_key, kind, title, subtitle, item_type, item_id, image_id, owner,
                play_count, last_played_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, COALESCE(NULLIF(?7, ''), NULLIF(?11, '')), ?8, ?10, ?9)
             ON CONFLICT(origin_key) DO UPDATE SET
               play_count = recent_origins.play_count + excluded.play_count,
               last_played_at = MAX(recent_origins.last_played_at, excluded.last_played_at),
               title = CASE WHEN excluded.title <> '' THEN excluded.title
                            ELSE recent_origins.title END,
               subtitle = COALESCE(NULLIF(excluded.subtitle, ''), recent_origins.subtitle),
               item_type = COALESCE(NULLIF(excluded.item_type, ''), recent_origins.item_type),
               image_id = COALESCE(NULLIF(?7, ''), NULLIF(recent_origins.image_id, ''),
                                   NULLIF(?11, '')),
               owner = COALESCE(NULLIF(excluded.owner, ''), recent_origins.owner)",
            params![
                origin.origin_key(),
                origin.kind,
                origin.title,
                origin.subtitle,
                origin.item_type,
                origin.item_id,
                origin.image_id,
                origin.owner,
                played_at,
                plays,
                origin.fallback_image_id
            ],
        )?;
        self.conn.execute(
            "DELETE FROM recent_origins WHERE origin_key NOT IN
             (SELECT origin_key FROM recent_origins ORDER BY last_played_at DESC LIMIT ?1)",
            params![RECENT_ORIGINS_LIMIT],
        )?;
        Ok(())
    }

    pub fn played_tracks(&self, limit: u32) -> Result<Vec<PlayedTrackRecord>> {
        let mut statement = self.conn.prepare(
            "SELECT track_id, title, artist, album, image_id, duration_ms, played_at,
                    completed, seconds, source, origin_title, origin_item_type, origin_item_id
             FROM play_history
             ORDER BY played_at DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![i64::from(limit)], |row| {
            Ok(PlayedTrackRecord {
                track_id: row.get::<_, String>(0)?.parse().unwrap_or_default(),
                title: row.get(1)?,
                artist: row.get(2)?,
                album: row.get(3)?,
                image_id: row.get(4)?,
                duration_ms: row
                    .get::<_, Option<i64>>(5)?
                    .map(|value| value.max(0) as u64),
                played_at: row.get::<_, i64>(6)?.max(0) as u64,
                completed: row.get::<_, i64>(7)? != 0,
                seconds: row.get(8)?,
                source: row.get(9)?,
                origin_title: row.get(10)?,
                origin_item_type: row.get(11)?,
                origin_item_id: row.get(12)?,
            })
        })?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row?);
        }
        Ok(tracks)
    }

    pub fn recents(&self, day_limit: u32, entry_limit: u32) -> Result<Vec<RecentsDay>> {
        let mut statement = self.conn.prepare(
            "SELECT kind, title, subtitle, item_type, item_id, image_id, owner,
                    play_count, last_played_at
             FROM recent_origins
             ORDER BY last_played_at DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![i64::from(entry_limit)], |row| {
            Ok(RecentsEntry {
                kind: row.get(0)?,
                title: row.get(1)?,
                subtitle: row.get(2)?,
                item_type: row.get(3)?,
                item_id: row.get(4)?,
                image_id: row.get(5)?,
                owner: row.get(6)?,
                play_count: row.get::<_, i64>(7)?.max(0) as u32,
                last_played_at: row.get::<_, i64>(8)?.max(0) as u64,
            })
        })?;
        let mut days: Vec<RecentsDay> = Vec::new();
        for row in rows {
            let entry = row?;
            let date = local_date(entry.last_played_at);
            match days.last_mut() {
                Some(day) if day.date == date => day.entries.push(entry),
                _ => {
                    if days.len() as u32 >= day_limit {
                        break;
                    }
                    days.push(RecentsDay {
                        date,
                        entries: vec![entry],
                    });
                }
            }
        }
        Ok(days)
    }

    pub fn remove_recent_origin(&self, kind: &str, item_id: &str) -> Result<bool> {
        let key = format!("{}\u{1f}{item_id}", kind.trim());
        let removed = self.conn.execute(
            "DELETE FROM recent_origins WHERE origin_key = ?1",
            params![key],
        )?;
        Ok(removed > 0)
    }

    pub fn saved_state(&self) -> Result<SavedState> {
        let mut statement = self
            .conn
            .prepare("SELECT entity_type, entity_id FROM favorites")?;
        let rows = statement.query_map([], |row| {
            Ok(format!(
                "{}\u{1f}{}",
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?
            ))
        })?;
        let mut keys = HashSet::new();
        for row in rows {
            keys.insert(row?);
        }
        let synced_at: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM sync_meta WHERE key = 'last_sync_ms'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(SavedState {
            keys,
            synced: synced_at.is_some(),
        })
    }

    pub fn mark_saved(&self, item_type: &str, id: &str, saved: bool) -> Result<()> {
        if !saved {
            self.conn.execute(
                "DELETE FROM favorites WHERE entity_type = ?1 AND entity_id = ?2",
                params![item_type, id],
            )?;
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO favorites (entity_type, entity_id, title, created_ms, synced_at)
             VALUES (?1, ?2, ?2, ?3, ?3)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET synced_at = excluded.synced_at",
            params![item_type, id, now_ms()],
        )?;
        Ok(())
    }

    pub fn save_queue(&self, state: &QueueState) -> Result<()> {
        let mut state = state.clone();
        state.normalize();
        let payload = serde_json::to_string(&state)?;
        self.conn.execute(
            "INSERT INTO queue_state (id, payload, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload,
                                          updated_at = excluded.updated_at",
            params![payload, now_ms()],
        )?;
        Ok(())
    }

    pub fn load_queue(&self) -> Result<Option<QueueState>> {
        let payload = self
            .conn
            .query_row("SELECT payload FROM queue_state WHERE id = 1", [], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        let version = serde_json::from_str::<Value>(&payload)
            .ok()
            .and_then(|value| value.get("v").and_then(Value::as_u64))
            .unwrap_or(0);
        if version > u64::from(QUEUE_STATE_VERSION) {
            self.clear_queue()?;
            return Ok(None);
        }
        let Ok(mut state) = serde_json::from_str::<QueueState>(&payload) else {
            self.clear_queue()?;
            return Ok(None);
        };
        state.normalize();
        Ok(Some(state))
    }

    pub fn clear_queue(&self) -> Result<()> {
        self.conn.execute("DELETE FROM queue_state", [])?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let value = self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(value)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn load_requested_quality(&self) -> Result<Quality> {
        let raw = self.get_setting("quality.requested")?;
        let quality = raw
            .as_deref()
            .and_then(Quality::parse)
            .unwrap_or(Quality::Lossless);
        Ok(quality)
    }

    pub fn save_requested_quality(&self, quality: &Quality) -> Result<()> {
        self.set_setting("quality.requested", quality.as_str())
    }

    pub fn load_cover_quality(&self) -> Result<String> {
        let raw = self.get_setting(cover_settings::KEY_QUALITY)?;
        let quality = raw
            .filter(|value| cover_settings::is_quality(value))
            .unwrap_or_else(|| cover_settings::DEFAULT_QUALITY.to_owned());
        Ok(quality)
    }

    pub fn save_cover_quality(&self, quality: &str) -> Result<()> {
        self.set_setting(cover_settings::KEY_QUALITY, quality)
    }

    pub fn load_animated_covers(&self) -> Result<bool> {
        let raw = self.get_setting(cover_settings::KEY_ANIMATED)?;
        let enabled = match raw.as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => cover_settings::DEFAULT_ANIMATED,
        };
        Ok(enabled)
    }

    pub fn save_animated_covers(&self, enabled: bool) -> Result<()> {
        self.set_setting(
            cover_settings::KEY_ANIMATED,
            if enabled { "true" } else { "false" },
        )
    }

    pub fn load_cover_cache_budget_mb(&self) -> Result<u32> {
        let raw = self.get_setting(cover_settings::KEY_CACHE_BUDGET_MB)?;
        let value = raw
            .as_deref()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| cover_settings::is_cache_budget_mb(*value))
            .unwrap_or(cover_settings::DEFAULT_CACHE_BUDGET_MB);
        Ok(value)
    }

    pub fn save_cover_cache_budget_mb(&self, value: u32) -> Result<()> {
        self.set_setting(cover_settings::KEY_CACHE_BUDGET_MB, &value.to_string())
    }

    pub fn load_scrobble_enabled(&self) -> Result<bool> {
        let raw = self.get_setting(scrobble_settings::KEY_ENABLED)?;
        let enabled = match raw.as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => scrobble_settings::DEFAULT_ENABLED,
        };
        Ok(enabled)
    }

    pub fn save_scrobble_enabled(&self, enabled: bool) -> Result<()> {
        self.set_setting(
            scrobble_settings::KEY_ENABLED,
            if enabled { "true" } else { "false" },
        )
    }

    pub fn load_allow_explicit(&self) -> Result<bool> {
        let raw = self.get_setting(content_keys::KEY_ALLOW_EXPLICIT)?;
        let allowed = match raw.as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => content_keys::DEFAULT_ALLOW_EXPLICIT,
        };
        Ok(allowed)
    }

    pub fn save_allow_explicit(&self, allowed: bool) -> Result<()> {
        self.set_setting(
            content_keys::KEY_ALLOW_EXPLICIT,
            if allowed { "true" } else { "false" },
        )
    }

    pub fn load_blocked_artists(&self) -> Result<Vec<String>> {
        let raw = self.get_setting(content_keys::KEY_BLOCKED_ARTISTS)?;
        let Some(raw) = raw else {
            return Ok(Vec::new());
        };
        let parsed: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
        Ok(parsed
            .into_iter()
            .map(|entry| entry.trim().to_string())
            .filter(|entry| !entry.is_empty())
            .collect())
    }

    pub fn save_blocked_artists(&self, artists: &[String]) -> Result<()> {
        let cleaned: Vec<String> = artists
            .iter()
            .map(|entry| entry.trim().to_string())
            .filter(|entry| !entry.is_empty())
            .collect();
        self.set_setting(
            content_keys::KEY_BLOCKED_ARTISTS,
            &serde_json::to_string(&cleaned).unwrap_or_else(|_| "[]".to_string()),
        )
    }

    /// Metadados de uma faixa favoritada para o motor (dedupe/regra 13–14).
    pub fn track_meta(&self, track_id: i64) -> Result<Option<FavoriteTrackMeta>> {
        let mut statement = self.conn.prepare(
            "SELECT title, subtitle, artist_id, duration_ms, explicit, isrc
             FROM favorites
             WHERE entity_type = 'track' AND entity_id = ?1",
        )?;
        let row = statement
            .query_row([track_id.to_string()], |row| {
                let explicit: Option<i64> = row.get(4)?;
                let duration_ms: Option<i64> = row.get(3)?;
                Ok(FavoriteTrackMeta {
                    title: row.get(0)?,
                    artist: row.get(1)?,
                    artist_id: row.get(2)?,
                    duration_ms: duration_ms.map(|value| value.max(0) as u64),
                    explicit: explicit.map(|value| value != 0),
                    isrc: row.get(5)?,
                })
            })
            .optional()?;
        Ok(row)
    }

    pub fn enqueue_scrobble(&self, entry: &NewScrobble) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO scrobbles (artist, title, album, duration_ms, played_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                entry.artist,
                entry.title,
                entry.album,
                entry.duration_ms as i64,
                entry.played_at as i64
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn pending_scrobbles(&self, limit: u32) -> Result<Vec<PendingScrobble>> {
        let mut statement = self.conn.prepare(
            "SELECT id, artist, title, album, duration_ms, played_at, attempts
             FROM scrobbles
             WHERE sent = 0 AND next_attempt_ms <= ?1
             ORDER BY played_at ASC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![now_ms(), i64::from(limit)], |row| {
            Ok(PendingScrobble {
                id: row.get(0)?,
                artist: row.get(1)?,
                title: row.get(2)?,
                album: row.get(3)?,
                duration_ms: row.get::<_, i64>(4)?.max(0) as u64,
                played_at: row.get::<_, i64>(5)?.max(0) as u64,
                attempts: row.get::<_, i64>(6)?.max(0) as u32,
            })
        })?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    pub fn mark_scrobble_sent(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE scrobbles SET sent = 1, attempts = attempts + 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn mark_scrobble_failed(&self, id: i64) -> Result<u32> {
        self.conn.execute(
            "UPDATE scrobbles SET attempts = attempts + 1 WHERE id = ?1",
            params![id],
        )?;
        let attempts: i64 = self.conn.query_row(
            "SELECT attempts FROM scrobbles WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        let backoff = SCROBBLE_BACKOFF_BASE_MS
            .saturating_mul(1i64 << attempts.saturating_sub(1).min(16) as u32)
            .min(SCROBBLE_BACKOFF_MAX_MS);
        self.conn.execute(
            "UPDATE scrobbles SET next_attempt_ms = ?2 WHERE id = ?1",
            params![id, now_ms() + backoff],
        )?;
        Ok(attempts.max(0) as u32)
    }

    pub fn scrobbles_waiting(&self) -> Result<u64> {
        let count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM scrobbles WHERE sent = 0", [], |row| {
                    row.get(0)
                })?;
        Ok(count.max(0) as u64)
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sync_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn reset(&mut self) -> Result<()> {
        self.conn.execute_batch(
            "DELETE FROM favorites; DELETE FROM downloads; DELETE FROM play_history;
             DELETE FROM recent_origins; DELETE FROM queue_state; DELETE FROM sync_meta;
             DELETE FROM settings; DELETE FROM scrobbles; VACUUM;",
        )?;
        Ok(())
    }
}

fn order_clause(sort: LibrarySort) -> &'static str {
    match sort {
        LibrarySort::Added => "created_ms DESC, entity_id ASC",
        LibrarySort::Alphabetical => "title COLLATE NOCASE ASC, entity_id ASC",
        LibrarySort::Release => {
            "CASE WHEN release_date IS NULL OR release_date = '' THEN 1 ELSE 0 END,
             release_date DESC,
             title COLLATE NOCASE ASC,
             entity_id ASC"
        }
        LibrarySort::Artist => {
            "COALESCE(NULLIF(subtitle, ''), title) COLLATE NOCASE ASC,
             title COLLATE NOCASE ASC,
             entity_id ASC"
        }
    }
}

fn downloaded_clause() -> &'static str {
    "?2 = 0 OR EXISTS (
       SELECT 1 FROM favorites t
       JOIN downloads d ON d.track_id = t.entity_id
       WHERE t.entity_type = 'track'
         AND ((f.entity_type = 'track' AND t.entity_id = f.entity_id)
           OR (f.entity_type = 'album' AND t.album_id = f.entity_id)
           OR (f.entity_type = 'artist' AND t.artist_id = f.entity_id)))"
}

fn local_date(millis: u64) -> String {
    let millis = i64::try_from(millis).unwrap_or(i64::MAX);
    match Local.timestamp_millis_opt(millis).single() {
        Some(date) => date.format("%Y-%m-%d").to_string(),
        None => String::new(),
    }
}

fn item_from_row(kind: LibraryKind, row: &rusqlite::Row<'_>) -> rusqlite::Result<CatalogItem> {
    let id: String = row.get(0)?;
    let title: String = row.get(1)?;
    let subtitle: Option<String> = row.get(2)?;
    let album_id: Option<String> = row.get(3)?;
    let artist_id: Option<String> = row.get(4)?;
    let quality: Option<String> = row.get(5)?;
    let image_id: Option<String> = row.get(6)?;
    let release_date: Option<String> = row.get(7)?;
    let duration_ms: Option<i64> = row.get(8)?;
    let explicit: Option<i64> = row.get(9)?;
    let description: Option<String> = row.get(10)?;
    let item_count: Option<i64> = row.get(11)?;
    let mut item = CatalogItem::new(kind.item_type(), id, title);
    item.subtitle = non_empty(subtitle);
    item.album_id = non_empty(album_id);
    item.artist_id = non_empty(artist_id);
    item.quality = quality.map(Quality::from);
    item.quality_tier = item
        .quality
        .as_ref()
        .and_then(talune_api::catalog::catalog_quality_tier);
    item.image_id = cover_image_id(image_id);
    item.release_date = non_empty(release_date);
    item.duration_ms = duration_ms.map(|value| value.max(0) as u64);
    item.explicit = explicit.map(|value| value != 0);
    item.description = non_empty(description);
    item.item_count = item_count.map(|value| value.max(0) as u32);
    item.saved = Some(true);
    Ok(item)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

pub(crate) fn cover_image_id(raw: Option<String>) -> Option<String> {
    let trimmed = raw.map(|value| value.trim().to_owned())?;
    if trimmed.is_empty() || trimmed.contains("://") {
        return None;
    }
    if image_limits::is_ticket(&trimmed) {
        return Some(trimmed);
    }
    let normalized = trimmed.replace('-', "/");
    image_limits::is_template_id(&normalized).then_some(normalized)
}

async fn sync_kind(
    conn: &mut Connection,
    client: &V1Client,
    user: &str,
    kind: &str,
    started: i64,
) -> Result<u64> {
    let mut offset = 0u32;
    let mut stored = 0u64;
    loop {
        let page = match kind {
            "track" => client.favorite_tracks(user, 100, offset).await?,
            "album" => client.favorite_albums(user, 100, offset).await?,
            "artist" => client.favorite_artists(user, 100, offset).await?,
            "playlist" => client.favorite_playlists(user, 100, offset).await?,
            _ => return Err(anyhow!("tipo desconhecido: {kind}")),
        };
        let items = page
            .get("items")
            .and_then(|items| items.as_array())
            .cloned()
            .unwrap_or_default();
        let total = page
            .get("totalNumberOfItems")
            .and_then(|total| total.as_u64())
            .unwrap_or(0);
        let transaction = conn.transaction()?;
        for wrapper in &items {
            let created = wrapper
                .get("created")
                .and_then(|created| created.as_str())
                .and_then(parse_created)
                .unwrap_or(started);
            let item = wrapper.get("item").unwrap_or(wrapper);
            let Some(id) = entity_id(kind, item) else {
                continue;
            };
            let title = item
                .get("title")
                .or_else(|| item.get("name"))
                .and_then(|title| title.as_str())
                .unwrap_or("?");
            let subtitle = subtitle(kind, item);
            let album_id = item
                .get("album")
                .and_then(|album| album.get("id"))
                .map(id_text);
            let artist_id = item
                .get("artist")
                .and_then(|artist| artist.get("id"))
                .map(id_text);
            let quality = item
                .get("audioQuality")
                .and_then(|quality| quality.as_str());
            let cover = cover_id(kind, item);
            let release_date = item.get("releaseDate").and_then(Value::as_str);
            let duration_ms = item
                .get("duration")
                .and_then(Value::as_u64)
                .and_then(|seconds| seconds.checked_mul(1000))
                .map(|millis| millis as i64);
            let explicit = item.get("explicit").and_then(Value::as_bool);
            let isrc = item
                .get("isrc")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|isrc| !isrc.is_empty());
            let description = item.get("description").and_then(Value::as_str);
            let item_count = item
                .get("numberOfTracks")
                .and_then(Value::as_u64)
                .map(|count| count as i64);
            let album_title = item
                .get("album")
                .and_then(|album| album.get("title"))
                .and_then(Value::as_str)
                .filter(|title| !title.trim().is_empty());
            let track_number = item.get("trackNumber").and_then(Value::as_i64);
            let volume_number = item.get("volumeNumber").and_then(Value::as_i64);
            transaction.execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, album_id, artist_id,
                    created_ms, audio_quality, cover_path, release_date, duration_ms,
                    explicit, description, item_count, synced_at, album_title,
                    track_number, volume_number, isrc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                         ?16, ?17, ?18, ?19)
                 ON CONFLICT(entity_type, entity_id) DO UPDATE SET
                   title = excluded.title,
                   subtitle = excluded.subtitle,
                   album_id = COALESCE(excluded.album_id, favorites.album_id),
                   artist_id = COALESCE(excluded.artist_id, favorites.artist_id),
                   created_ms = excluded.created_ms,
                   audio_quality = COALESCE(excluded.audio_quality, favorites.audio_quality),
                   cover_path = COALESCE(excluded.cover_path, favorites.cover_path),
                   release_date = COALESCE(excluded.release_date, favorites.release_date),
                   duration_ms = COALESCE(excluded.duration_ms, favorites.duration_ms),
                   explicit = COALESCE(excluded.explicit, favorites.explicit),
                   description = COALESCE(excluded.description, favorites.description),
                   item_count = COALESCE(excluded.item_count, favorites.item_count),
                   synced_at = excluded.synced_at,
                   album_title = COALESCE(excluded.album_title, favorites.album_title),
                   track_number = COALESCE(excluded.track_number, favorites.track_number),
                   volume_number = COALESCE(excluded.volume_number, favorites.volume_number),
                   isrc = COALESCE(excluded.isrc, favorites.isrc)",
                params![
                    kind,
                    id,
                    title,
                    subtitle,
                    album_id,
                    artist_id,
                    created,
                    quality,
                    cover,
                    release_date,
                    duration_ms,
                    explicit.map(i64::from),
                    description,
                    item_count,
                    started,
                    album_title,
                    track_number,
                    volume_number,
                    isrc
                ],
            )?;
            stored += 1;
        }
        transaction.commit()?;
        offset += items.len() as u32;
        if items.is_empty() || offset as u64 >= total {
            break;
        }
    }
    Ok(stored)
}

fn entity_id(kind: &str, item: &Value) -> Option<String> {
    if kind == "playlist" {
        return item
            .get("uuid")
            .and_then(|uuid| uuid.as_str())
            .map(str::to_string);
    }
    item.get("id").map(|id| match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    })
}

fn id_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn subtitle(kind: &str, item: &Value) -> String {
    match kind {
        "track" | "album" => item
            .get("artist")
            .and_then(|artist| artist.get("name"))
            .and_then(|name| name.as_str())
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

fn cover_id(kind: &str, item: &Value) -> Option<String> {
    let keys: &[&str] = match kind {
        "artist" => &["picture", "selectedAlbumCoverFallback"],
        "playlist" => &["squareImage", "image"],
        _ => &["cover"],
    };
    for key in keys {
        if let Some(value) = item.get(*key).and_then(Value::as_str) {
            if !value.trim().is_empty() && !value.contains("://") {
                return Some(value.to_string());
            }
        }
    }
    if kind == "track" {
        return item
            .get("album")
            .and_then(|album| album.get("cover"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty() && !value.contains("://"))
            .map(str::to_string);
    }
    None
}

fn parse_created(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|date| date.timestamp_millis())
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::{
        Filter, Library, LibraryError, LibraryKind, LibrarySort, NewScrobble, QueryError, QueryPage,
    };
    use rusqlite::{params, Connection};
    use std::sync::atomic::{AtomicU64, Ordering};
    use talune_protocol::cover_settings;

    fn memory() -> Library {
        let conn = Connection::open_in_memory().unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        library
    }

    fn temp() -> Library {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let name = format!(
            "talune-library-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        Library::open(&path).unwrap()
    }

    type TestItem<'a> = (
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        i64,
        &'a str,
        i64,
        i64,
        &'a str,
        i64,
    );

    fn insert(library: &Library, item: TestItem<'_>) {
        let (
            kind,
            id,
            title,
            subtitle,
            artist_id,
            created_ms,
            release_date,
            duration_ms,
            explicit,
            description,
            item_count,
        ) = item;
        library
            .conn
            .execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, artist_id, created_ms,
                    release_date, duration_ms, explicit, description, item_count, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1)",
                params![
                    kind,
                    id,
                    title,
                    subtitle,
                    artist_id,
                    created_ms,
                    release_date,
                    duration_ms,
                    explicit,
                    description,
                    item_count
                ],
            )
            .unwrap();
    }

    fn page(library: &Library, kind: &str, limit: u32, offset: u32, sort: &str) -> QueryPage {
        library.query(kind, limit, offset, Some(sort)).unwrap()
    }

    #[test]
    fn filters_tracks_by_download_and_quality() {
        let library = memory();
        for (id, quality) in [("1", "LOSSLESS"), ("2", "HIGH")] {
            library
                .conn
                .execute(
                    "INSERT INTO favorites (entity_type, entity_id, title, created_ms, audio_quality, synced_at)
                     VALUES ('track', ?1, 't', 1, ?2, 1)",
                    params![id, quality],
                )
                .unwrap();
        }
        library
            .conn
            .execute(
                "INSERT INTO downloads (track_id, path, quality, size_bytes, downloaded_at)
                 VALUES ('2', 'x.m4a', 'HIGH', 1, 1)",
                [],
            )
            .unwrap();

        let all = library.track_ids(&Filter::default()).unwrap();
        assert_eq!(all.len(), 2);

        let downloaded = library
            .track_ids(&Filter {
                downloaded: true,
                ..Filter::default()
            })
            .unwrap();
        assert_eq!(downloaded, vec![2]);

        let high = library
            .track_ids(&Filter {
                quality: Some("HIGH".into()),
                ..Filter::default()
            })
            .unwrap();
        assert_eq!(high, vec![2]);
    }

    #[test]
    fn queue_round_trip() {
        let library = memory();
        assert!(library.load_queue().unwrap().is_none());
        let state = super::QueueState {
            tracks: vec![1, 2, 3],
            index: 1,
            position_ms: 41_200,
            duration_ms: 200_000,
            seed: Some(7),
            shuffle: true,
            repeat: "All".into(),
            scope: "test".into(),
            quality: "LOSSLESS".into(),
            source: Some(talune_protocol::payloads::QueueSource {
                kind: "playlist".into(),
                title: "Mix".into(),
                item_type: Some("playlist".into()),
                item_id: Some("p-1".into()),
            }),
            original: vec![1, 2, 3],
            ..Default::default()
        };
        library.save_queue(&state).unwrap();
        let loaded = library.load_queue().unwrap().unwrap();
        assert_eq!(loaded.v, super::QUEUE_STATE_VERSION);
        assert_eq!(loaded.tracks, vec![1, 2, 3]);
        assert_eq!(loaded.index, 1);
        assert_eq!(loaded.position_ms, 41_200);
        assert_eq!(loaded.duration_ms, 200_000);
        assert_eq!(loaded.seed, Some(7));
        assert_eq!(loaded.repeat, "All");
        assert_eq!(
            loaded.source.as_ref().unwrap().item_id.as_deref(),
            Some("p-1")
        );
        assert_eq!(loaded.original, vec![1, 2, 3]);
        library.clear_queue().unwrap();
        assert!(library.load_queue().unwrap().is_none());
    }

    #[test]
    fn queue_load_accepts_the_legacy_payload() {
        let library = memory();
        library
            .conn
            .execute(
                "INSERT INTO queue_state (id, payload, updated_at) VALUES (1, ?1, 1)",
                params![
                    r#"{"tracks":[4,5],"index":1,"seed":null,"shuffle":false,"scope":"","quality":"LOW"}"#
                ],
            )
            .unwrap();
        let loaded = library.load_queue().unwrap().unwrap();
        assert_eq!(loaded.v, super::QUEUE_STATE_VERSION);
        assert_eq!(loaded.tracks, vec![4, 5]);
        assert_eq!(loaded.index, 1);
        assert_eq!(loaded.position_ms, 0);
        assert_eq!(loaded.repeat, "Off");
    }

    #[test]
    fn queue_load_clamps_invalid_values_and_clears_unknown_payloads() {
        let library = memory();
        library
            .conn
            .execute(
                "INSERT INTO queue_state (id, payload, updated_at) VALUES (1, ?1, 1)",
                params![
                    r#"{"v":1,"tracks":[4,5],"index":9,"position_ms":-3,"duration_ms":1000,"repeat":"?"}"#
                ],
            )
            .unwrap();
        let loaded = library.load_queue().unwrap().unwrap();
        assert_eq!(loaded.index, 1);
        assert_eq!(loaded.position_ms, 0);
        assert_eq!(loaded.repeat, "Off");

        library
            .conn
            .execute(
                "UPDATE queue_state SET payload = ?1 WHERE id = 1",
                params![r#"{"v":99,"tracks":[1]}"#],
            )
            .unwrap();
        assert!(library.load_queue().unwrap().is_none());
        assert!(library.load_queue().unwrap().is_none());

        library
            .conn
            .execute(
                "INSERT INTO queue_state (id, payload, updated_at) VALUES (1, 'not json', 1)",
                [],
            )
            .unwrap();
        assert!(library.load_queue().unwrap().is_none());
    }

    #[test]
    fn queue_load_resets_a_position_beyond_the_duration() {
        let library = memory();
        library
            .conn
            .execute(
                "INSERT INTO queue_state (id, payload, updated_at) VALUES (1, ?1, 1)",
                params![r#"{"v":1,"tracks":[1],"index":0,"position_ms":5000,"duration_ms":4000}"#],
            )
            .unwrap();
        assert_eq!(library.load_queue().unwrap().unwrap().position_ms, 0);
    }

    #[test]
    fn play_history_keeps_track_metadata() {
        let library = memory();
        let track = super::PlayedTrack {
            title: Some("Faixa".into()),
            artist: Some("Artista".into()),
            album: Some("Álbum".into()),
            image_id: Some("alb/1".into()),
            duration_ms: Some(200_000),
        };
        let origin = super::PlayOrigin {
            kind: "album".into(),
            title: "Álbum".into(),
            subtitle: None,
            item_type: Some("album".into()),
            item_id: Some("10".into()),
            image_id: Some("alb/1".into()),
            fallback_image_id: None,
            owner: None,
        };
        assert!(library
            .record_play_with_metadata(1, true, 45.0, "album", Some(&origin), Some(&track))
            .unwrap());
        let rows = library.played_tracks(10).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.track_id, 1);
        assert_eq!(row.seconds, 45.0);
        assert_eq!(row.title.as_deref(), Some("Faixa"));
        assert_eq!(row.artist.as_deref(), Some("Artista"));
        assert_eq!(row.album.as_deref(), Some("Álbum"));
        assert_eq!(row.image_id.as_deref(), Some("alb/1"));
        assert_eq!(row.duration_ms, Some(200_000));
        assert!(row.completed);
        assert_eq!(row.source.as_deref(), Some("album"));
        assert_eq!(row.origin_item_type.as_deref(), Some("album"));
        assert_eq!(row.origin_item_id.as_deref(), Some("10"));
    }

    #[test]
    fn keeps_album_and_artist_lists() {
        let library = memory();
        for (kind, id, title) in [("album", "10", "A"), ("artist", "20", "B")] {
            library
                .conn
                .execute(
                    "INSERT INTO favorites (entity_type, entity_id, title, created_ms, synced_at)
                     VALUES (?1, ?2, ?3, 1, 1)",
                    params![kind, id, title],
                )
                .unwrap();
        }
        assert_eq!(library.albums(&Filter::default()).unwrap()[0].0, 10);
        assert_eq!(library.artists(&Filter::default()).unwrap()[0].0, 20);
    }

    #[test]
    fn queries_every_library_kind() {
        let library = temp();
        insert(
            &library,
            (
                "album",
                "10",
                "Álbum",
                "Artista",
                "20",
                2,
                "2024-03-01",
                0,
                0,
                "",
                3,
            ),
        );
        insert(
            &library,
            ("artist", "20", "Artista", "", "", 3, "", 0, 0, "", 0),
        );
        insert(
            &library,
            (
                "track", "30", "Faixa", "Artista", "20", 4, "", 215_000, 1, "", 0,
            ),
        );
        library
            .conn
            .execute(
                "UPDATE favorites SET album_id = '10' WHERE entity_type = 'track' AND entity_id = '30'",
                [],
            )
            .unwrap();
        insert(
            &library,
            (
                "playlist",
                "p-1",
                "Lista",
                "",
                "",
                5,
                "",
                0,
                0,
                "Descrição",
                7,
            ),
        );

        let albums = page(&library, "albums", 50, 0, "added");
        assert_eq!(albums.total, 1);
        assert_eq!(albums.items[0].item_type, "album");
        assert_eq!(albums.items[0].subtitle.as_deref(), Some("Artista"));
        assert_eq!(albums.items[0].release_date.as_deref(), Some("2024-03-01"));
        assert_eq!(albums.items[0].item_count, Some(3));
        assert_eq!(albums.items[0].saved, Some(true));

        let artists = page(&library, "artists", 50, 0, "added");
        assert_eq!(artists.items[0].item_type, "artist");
        assert_eq!(artists.items[0].title, "Artista");

        let tracks = page(&library, "tracks", 50, 0, "added");
        assert_eq!(tracks.items[0].item_type, "track");
        assert_eq!(tracks.items[0].album_id.as_deref(), Some("10"));
        assert_eq!(tracks.items[0].artist_id.as_deref(), Some("20"));
        assert_eq!(tracks.items[0].duration_ms, Some(215_000));
        assert_eq!(tracks.items[0].explicit, Some(true));

        let favorites = page(&library, "favorites", 50, 0, "added");
        assert_eq!(favorites.items.len(), 1);
        assert_eq!(favorites.items[0].id, "30");

        let playlists = page(&library, "playlists", 50, 0, "added");
        assert_eq!(playlists.items[0].item_type, "playlist");
        assert_eq!(playlists.items[0].description.as_deref(), Some("Descrição"));
        assert_eq!(playlists.items[0].item_count, Some(7));
    }

    #[test]
    fn paginates_and_keeps_the_total_before_the_window() {
        let library = temp();
        for index in 1..=5 {
            insert(
                &library,
                (
                    "track",
                    &index.to_string(),
                    &format!("Faixa {index}"),
                    "",
                    "",
                    index,
                    "",
                    0,
                    0,
                    "",
                    0,
                ),
            );
        }
        let first = page(&library, "tracks", 2, 0, "added");
        assert_eq!(first.total, 5);
        assert_eq!(first.items.len(), 2);
        assert_eq!(first.items[0].id, "5");
        assert_eq!(first.items[1].id, "4");
        let second = page(&library, "tracks", 2, 2, "added");
        assert_eq!(second.total, 5);
        assert_eq!(second.items[0].id, "3");
        let beyond = page(&library, "tracks", 2, 10, "added");
        assert_eq!(beyond.total, 5);
        assert!(beyond.items.is_empty());
    }

    #[test]
    fn sorts_by_title_release_and_artist() {
        let library = temp();
        for (id, title, artist, created, release) in [
            ("1", "C", "Zeta", 1, "2021-01-01"),
            ("2", "A", "Beta", 2, "2023-01-01"),
            ("3", "B", "Alfa", 3, "2022-01-01"),
        ] {
            insert(
                &library,
                (
                    "album", id, title, artist, "", created, release, 0, 0, "", 0,
                ),
            );
        }
        let alphabetical = page(&library, "albums", 50, 0, "alphabetical");
        assert_eq!(
            alphabetical
                .items
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            ["A", "B", "C"]
        );
        let release = page(&library, "albums", 50, 0, "release");
        assert_eq!(
            release
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["2", "3", "1"]
        );
        let artist = page(&library, "albums", 50, 0, "artist");
        assert_eq!(
            artist
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["3", "2", "1"]
        );
        let added = page(&library, "albums", 50, 0, "unknown");
        assert_eq!(
            added
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["3", "2", "1"]
        );
    }

    #[test]
    fn query_never_exposes_a_url_as_image_id() {
        let library = temp();
        insert(
            &library,
            ("track", "1", "Faixa", "", "", 1, "", 0, 0, "", 0),
        );
        library
            .conn
            .execute(
                "UPDATE favorites SET cover_path = 'https://evil.example/x.jpg' WHERE entity_id = '1'",
                [],
            )
            .unwrap();
        let first = page(&library, "tracks", 50, 0, "added");
        assert_eq!(first.items[0].image_id, None);
        library
            .conn
            .execute(
                "UPDATE favorites SET cover_path = 'alb/1' WHERE entity_id = '1'",
                [],
            )
            .unwrap();
        let second = page(&library, "tracks", 50, 0, "added");
        assert_eq!(second.items[0].image_id.as_deref(), Some("alb/1"));
    }

    #[test]
    fn query_normalizes_raw_cover_id_to_the_contract_shape() {
        let library = temp();
        insert(
            &library,
            ("track", "1", "Faixa", "", "", 1, "", 0, 0, "", 0),
        );
        for (raw, expected) in [
            ("aa-bb-cc", Some("aa/bb/cc")),
            ("  aa-bb  ", Some("aa/bb")),
            ("abc", Some("abc")),
            ("alb/1", Some("alb/1")),
            ("", None),
            ("   ", None),
            ("https://evil.example/x.jpg", None),
            (
                "t:00112233445566778899aabbccddeeff",
                Some("t:00112233445566778899aabbccddeeff"),
            ),
            (
                "  t:00112233445566778899aabbccddeeff  ",
                Some("t:00112233445566778899aabbccddeeff"),
            ),
            ("t:00112233445566778899aabbccddeef", None),
            ("t:00112233445566778899AABBCCDDEEFF", None),
            ("t:", None),
            ("t:00112233445566778899aabbccddeeffx", None),
            ("/aa", None),
            ("aa/", None),
            ("aa//bb", None),
            ("aa bb", None),
        ] {
            library
                .conn
                .execute(
                    "UPDATE favorites SET cover_path = ?1 WHERE entity_id = '1'",
                    params![raw],
                )
                .unwrap();
            let first = page(&library, "tracks", 50, 0, "added");
            assert_eq!(
                first.items[0].image_id.as_deref(),
                expected,
                "capa crua {raw:?}"
            );
        }
    }

    #[test]
    fn empty_library_returns_no_items_for_every_kind() {
        let library = temp();
        for kind in ["albums", "artists", "tracks", "playlists", "favorites"] {
            let page = page(&library, kind, 50, 0, "added");
            assert_eq!(page.total, 0, "{kind}");
            assert!(page.items.is_empty(), "{kind}");
        }
    }

    #[test]
    fn invalid_kind_and_limit_are_typed() {
        let library = temp();
        assert!(matches!(
            library.query("future", 50, 0, None),
            Err(QueryError::UnknownKind(value)) if value == "future"
        ));
        assert!(matches!(
            library.query("albums", 0, 0, None),
            Err(QueryError::InvalidLimit(0))
        ));
        assert!(matches!(
            library.query("albums", 101, 0, None),
            Err(QueryError::InvalidLimit(101))
        ));
        assert!(LibraryKind::parse("tracks").is_some());
        assert_eq!(LibrarySort::parse(None), LibrarySort::Added);
    }

    #[test]
    fn opening_a_directory_reports_a_typed_error() {
        let error = match Library::open(&std::env::temp_dir()) {
            Ok(_) => panic!("diretório aceito como banco"),
            Err(error) => error,
        };
        assert!(matches!(error, LibraryError::Open(_)), "{error}");
    }

    #[test]
    fn requested_quality_persistence_and_fallback() {
        let mut library = temp();
        assert_eq!(
            library.load_requested_quality().unwrap(),
            super::Quality::Lossless
        );

        library
            .save_requested_quality(&super::Quality::HiResLossless)
            .unwrap();
        assert_eq!(
            library.load_requested_quality().unwrap(),
            super::Quality::HiResLossless
        );

        library.set_setting("quality.requested", "MQA").unwrap();
        assert_eq!(
            library.load_requested_quality().unwrap(),
            super::Quality::Lossless
        );

        library.set_setting("quality.requested", "invalid").unwrap();
        assert_eq!(
            library.load_requested_quality().unwrap(),
            super::Quality::Lossless
        );

        library
            .save_requested_quality(&super::Quality::High)
            .unwrap();
        assert_eq!(
            library.load_requested_quality().unwrap(),
            super::Quality::High
        );
        library.reset().unwrap();
        assert_eq!(
            library.load_requested_quality().unwrap(),
            super::Quality::Lossless
        );
    }

    #[test]
    fn cover_preferences_default_persist_and_fall_back() {
        let library = temp();
        assert_eq!(library.load_cover_quality().unwrap(), "maximum");
        assert!(library.load_animated_covers().unwrap());

        library.save_cover_quality("maximum").unwrap();
        library.save_animated_covers(false).unwrap();
        assert_eq!(library.load_cover_quality().unwrap(), "maximum");
        assert!(!library.load_animated_covers().unwrap());

        library.set_setting("cover.quality", "ultra").unwrap();
        library.set_setting("cover.animated", "maybe").unwrap();
        assert_eq!(library.load_cover_quality().unwrap(), "maximum");
        assert!(library.load_animated_covers().unwrap());

        library.save_animated_covers(true).unwrap();
        assert!(library.load_animated_covers().unwrap());
    }

    #[test]
    fn scrobble_opt_in_defaults_off_and_persists() {
        let library = temp();
        assert!(!library.load_scrobble_enabled().unwrap());
        library.save_scrobble_enabled(true).unwrap();
        assert!(library.load_scrobble_enabled().unwrap());
        library.set_setting("scrobble.enabled", "maybe").unwrap();
        assert!(!library.load_scrobble_enabled().unwrap());
    }

    #[test]
    fn explicit_is_allowed_by_default_and_persists() {
        let library = temp();
        assert!(library.load_allow_explicit().unwrap());
        library.save_allow_explicit(false).unwrap();
        assert!(!library.load_allow_explicit().unwrap());
        library
            .set_setting("content.allow_explicit", "maybe")
            .unwrap();
        assert!(library.load_allow_explicit().unwrap());
    }

    #[test]
    fn blocked_artists_round_trip_and_tolerate_garbage() {
        let library = temp();
        assert!(library.load_blocked_artists().unwrap().is_empty());
        library
            .save_blocked_artists(&[" 42 ".to_string(), String::new(), "7".to_string()])
            .unwrap();
        assert_eq!(
            library.load_blocked_artists().unwrap(),
            vec!["42".to_string(), "7".to_string()]
        );
        library
            .set_setting("content.blocked_artists", "not json")
            .unwrap();
        assert!(library.load_blocked_artists().unwrap().is_empty());
    }

    #[test]
    fn track_meta_reads_the_favorite_row() {
        let library = memory();
        library
            .conn
            .execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, artist_id, created_ms,
                    duration_ms, explicit, isrc, synced_at)
                 VALUES ('track', '77', 'Song', 'Band', '9', 1, 200000, 1, 'USQX1', 1)",
                [],
            )
            .unwrap();
        let meta = library.track_meta(77).unwrap().expect("meta");
        assert_eq!(meta.title.as_deref(), Some("Song"));
        assert_eq!(meta.artist.as_deref(), Some("Band"));
        assert_eq!(meta.artist_id.as_deref(), Some("9"));
        assert_eq!(meta.duration_ms, Some(200_000));
        assert_eq!(meta.explicit, Some(true));
        assert_eq!(meta.isrc.as_deref(), Some("USQX1"));
        assert_eq!(library.track_meta(78).unwrap(), None);
    }

    #[test]
    fn migrate_adds_the_isrc_column_to_old_databases() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE favorites (entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, title TEXT NOT NULL, subtitle TEXT, album_id TEXT, artist_id TEXT, created_ms INTEGER NOT NULL, audio_quality TEXT, label TEXT, cover_path TEXT, release_date TEXT, duration_ms INTEGER, explicit INTEGER, description TEXT, item_count INTEGER, synced_at INTEGER NOT NULL, PRIMARY KEY (entity_type, entity_id));",
        )
        .unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        library
            .conn
            .execute(
                "INSERT INTO favorites (entity_type, entity_id, title, created_ms, synced_at, isrc)
                 VALUES ('track', '1', 't', 1, 1, 'USQX1')",
                [],
            )
            .unwrap();
        let isrc: String = library
            .conn
            .query_row(
                "SELECT isrc FROM favorites WHERE entity_id = '1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(isrc, "USQX1");
    }

    #[test]
    fn cover_cache_budget_defaults_persists_and_falls_back() {
        let library = temp();
        assert_eq!(
            library.load_cover_cache_budget_mb().unwrap(),
            cover_settings::DEFAULT_CACHE_BUDGET_MB
        );

        for value in cover_settings::CACHE_BUDGETS_MB {
            library.save_cover_cache_budget_mb(*value).unwrap();
            assert_eq!(library.load_cover_cache_budget_mb().unwrap(), *value);
        }

        for raw in ["512", "0", "-1024", "many", "2048"] {
            library
                .set_setting(cover_settings::KEY_CACHE_BUDGET_MB, raw)
                .unwrap();
            assert_eq!(
                library.load_cover_cache_budget_mb().unwrap(),
                cover_settings::DEFAULT_CACHE_BUDGET_MB,
                "{raw}"
            );
        }
    }

    #[test]
    fn migration_v3_to_current_creates_settings_and_scrobbles_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 3;
             CREATE TABLE favorites (
               entity_type TEXT NOT NULL,
               entity_id TEXT NOT NULL,
               title TEXT NOT NULL,
               subtitle TEXT,
               album_id TEXT,
               artist_id TEXT,
               created_ms INTEGER NOT NULL,
               audio_quality TEXT,
               label TEXT,
               cover_path TEXT,
               release_date TEXT,
               duration_ms INTEGER,
               explicit INTEGER,
               description TEXT,
               item_count INTEGER,
               synced_at INTEGER NOT NULL,
               PRIMARY KEY (entity_type, entity_id)
             );
             CREATE TABLE downloads (track_id TEXT PRIMARY KEY, path TEXT NOT NULL, quality TEXT, size_bytes INTEGER NOT NULL, downloaded_at INTEGER NOT NULL);
             CREATE TABLE play_history (id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL, played_at INTEGER NOT NULL, completed INTEGER NOT NULL DEFAULT 0, source TEXT);
             CREATE TABLE queue_state (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE sync_meta (key TEXT PRIMARY KEY, value TEXT);",
        )
        .unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        let version: i64 = library
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 8);
        library.set_setting("test.key", "test.val").unwrap();
        assert_eq!(
            library.get_setting("test.key").unwrap().as_deref(),
            Some("test.val")
        );
        library
            .enqueue_scrobble(&NewScrobble {
                artist: "Artista".into(),
                title: "Faixa".into(),
                album: None,
                duration_ms: 200_000,
                played_at: 1,
            })
            .unwrap();
        assert_eq!(library.scrobbles_waiting().unwrap(), 1);
    }

    #[test]
    fn scrobble_queue_keeps_order_and_marks_sent() {
        let library = memory();
        for (title, played_at) in [("Primeira", 10u64), ("Segunda", 20u64)] {
            library
                .enqueue_scrobble(&NewScrobble {
                    artist: "Artista".into(),
                    title: title.into(),
                    album: Some("Álbum".into()),
                    duration_ms: 200_000,
                    played_at,
                })
                .unwrap();
        }
        let pending = library.pending_scrobbles(10).unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].title, "Primeira");
        assert_eq!(pending[1].played_at, 20);
        assert_eq!(pending[0].album.as_deref(), Some("Álbum"));

        library.mark_scrobble_sent(pending[0].id).unwrap();
        let pending = library.pending_scrobbles(10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].title, "Segunda");
        assert_eq!(library.scrobbles_waiting().unwrap(), 1);
    }

    #[test]
    fn scrobble_failure_backs_off_before_retrying() {
        let library = memory();
        let id = library
            .enqueue_scrobble(&NewScrobble {
                artist: "Artista".into(),
                title: "Faixa".into(),
                album: None,
                duration_ms: 200_000,
                played_at: 10,
            })
            .unwrap();
        assert_eq!(library.mark_scrobble_failed(id).unwrap(), 1);
        assert!(library.pending_scrobbles(10).unwrap().is_empty());
        assert_eq!(library.scrobbles_waiting().unwrap(), 1);
        assert_eq!(library.mark_scrobble_failed(id).unwrap(), 2);
        assert!(library.pending_scrobbles(10).unwrap().is_empty());
    }

    fn play_origin(kind: &str, item_id: &str) -> super::PlayOrigin {
        super::PlayOrigin {
            kind: kind.to_string(),
            title: "Origem".to_string(),
            subtitle: Some("Dono".to_string()),
            item_type: Some(kind.to_string()),
            item_id: Some(item_id.to_string()),
            image_id: Some("alb/1".to_string()),
            fallback_image_id: None,
            owner: Some("Dono".to_string()),
        }
    }

    #[test]
    fn play_threshold_requires_completion_or_thirty_seconds() {
        let library = memory();
        let origin = play_origin("album", "10");
        assert!(!library
            .record_play_with(1, false, 29.0, "album", Some(&origin))
            .unwrap());
        assert!(library.recents(7, 50).unwrap().is_empty());
        assert!(library
            .record_play_with(1, false, 30.0, "album", Some(&origin))
            .unwrap());
        assert!(library
            .record_play_with(2, true, 12.0, "album", Some(&origin))
            .unwrap());
        let days = library.recents(7, 50).unwrap();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].entries[0].play_count, 2);
    }

    #[test]
    fn ineligible_origins_stay_in_the_raw_history() {
        let library = memory();
        for kind in ["search", "library", "section", "unknown"] {
            library
                .record_play_with(1, true, 120.0, kind, Some(&play_origin(kind, "1")))
                .unwrap();
        }
        library
            .record_play_with(2, true, 120.0, "album", Some(&play_origin("album", "")))
            .unwrap();
        assert!(library.recents(7, 50).unwrap().is_empty());
        assert_eq!(library.stats().unwrap().history, 5);
    }

    #[test]
    fn touch_hydrates_the_origin_without_counting_a_play() {
        let library = memory();
        let origin = play_origin("album", "10");
        assert!(library.touch_recent_origin(&origin).unwrap());
        let entry = library.recents(7, 50).unwrap().remove(0).entries.remove(0);
        assert_eq!(entry.play_count, 0);
        assert_eq!(entry.title, "Origem");
        assert_eq!(entry.subtitle.as_deref(), Some("Dono"));
        assert_eq!(entry.image_id.as_deref(), Some("alb/1"));
        assert!(entry.last_played_at > 0);
        assert_eq!(library.stats().unwrap().history, 0);
    }

    #[test]
    fn touch_refreshes_recency_and_keeps_the_count() {
        let library = memory();
        let origin = play_origin("album", "10");
        library
            .record_play_with(1, true, 100.0, "album", Some(&origin))
            .unwrap();
        library
            .conn
            .execute("UPDATE recent_origins SET last_played_at = 1", [])
            .unwrap();
        assert!(library.touch_recent_origin(&origin).unwrap());
        let entry = library.recents(7, 50).unwrap().remove(0).entries.remove(0);
        assert_eq!(entry.play_count, 1);
        assert!(entry.last_played_at > 1);
    }

    #[test]
    fn touch_moves_the_origin_to_the_top_of_the_recents() {
        let library = memory();
        library
            .touch_recent_origin(&play_origin("album", "1"))
            .unwrap();
        library
            .touch_recent_origin(&play_origin("playlist", "2"))
            .unwrap();
        library
            .conn
            .execute(
                "UPDATE recent_origins SET last_played_at = 1 WHERE item_id = '2'",
                [],
            )
            .unwrap();
        let entries = library.recents(7, 50).unwrap().remove(0).entries;
        assert_eq!(entries[0].item_id.as_deref(), Some("1"));
        library
            .conn
            .execute(
                "UPDATE recent_origins SET last_played_at = 1 WHERE item_id = '1'",
                [],
            )
            .unwrap();
        library
            .touch_recent_origin(&play_origin("playlist", "2"))
            .unwrap();
        let entries = library.recents(7, 50).unwrap().remove(0).entries;
        assert_eq!(entries[0].item_id.as_deref(), Some("2"));
        assert!(entries.iter().all(|entry| entry.play_count == 0));
    }

    #[test]
    fn touch_ignores_ineligible_origins() {
        let library = memory();
        for kind in ["search", "library", "section", "unknown"] {
            assert!(!library
                .touch_recent_origin(&play_origin(kind, "1"))
                .unwrap());
        }
        assert!(!library
            .touch_recent_origin(&play_origin("album", ""))
            .unwrap());
        assert!(library.recents(7, 50).unwrap().is_empty());
    }

    #[test]
    fn touch_never_clears_filled_fields() {
        let library = memory();
        let mut origin = play_origin("playlist", "p-1");
        library.touch_recent_origin(&origin).unwrap();
        origin.title = String::new();
        origin.subtitle = Some(String::new());
        origin.image_id = None;
        origin.owner = None;
        library.touch_recent_origin(&origin).unwrap();
        let entry = library.recents(7, 50).unwrap().remove(0).entries.remove(0);
        assert_eq!(entry.title, "Origem");
        assert_eq!(entry.subtitle.as_deref(), Some("Dono"));
        assert_eq!(entry.image_id.as_deref(), Some("alb/1"));
        assert_eq!(entry.owner.as_deref(), Some("Dono"));
    }

    fn playlist_origin(image_id: Option<&str>, fallback: Option<&str>) -> super::PlayOrigin {
        super::PlayOrigin {
            image_id: image_id.map(str::to_string),
            fallback_image_id: fallback.map(str::to_string),
            ..play_origin("playlist", "mix-1")
        }
    }

    fn recent_image(library: &Library) -> Option<String> {
        library
            .recents(7, 50)
            .unwrap()
            .remove(0)
            .entries
            .remove(0)
            .image_id
    }

    #[test]
    fn collection_cover_wins_over_the_track_cover_fallback() {
        let library = memory();
        library
            .touch_recent_origin(&playlist_origin(Some("mix/capa"), Some("alb/1")))
            .unwrap();
        assert_eq!(recent_image(&library).as_deref(), Some("mix/capa"));
    }

    #[test]
    fn track_cover_fills_only_an_unknown_collection_cover() {
        let library = memory();
        library
            .touch_recent_origin(&playlist_origin(None, Some("alb/1")))
            .unwrap();
        assert_eq!(recent_image(&library).as_deref(), Some("alb/1"));
        library
            .touch_recent_origin(&playlist_origin(None, Some("alb/2")))
            .unwrap();
        assert_eq!(recent_image(&library).as_deref(), Some("alb/1"));
    }

    #[test]
    fn collection_cover_replaces_a_stored_track_cover() {
        let library = memory();
        library
            .touch_recent_origin(&playlist_origin(None, Some("alb/1")))
            .unwrap();
        library
            .touch_recent_origin(&playlist_origin(Some("mix/capa"), Some("alb/2")))
            .unwrap();
        assert_eq!(recent_image(&library).as_deref(), Some("mix/capa"));
    }

    #[test]
    fn track_cover_never_replaces_a_stored_collection_cover() {
        let library = memory();
        library
            .touch_recent_origin(&playlist_origin(Some("mix/capa"), Some("alb/1")))
            .unwrap();
        library
            .touch_recent_origin(&playlist_origin(None, Some("alb/2")))
            .unwrap();
        library
            .record_play_with(
                1,
                true,
                100.0,
                "playlist",
                Some(&playlist_origin(Some(""), Some("alb/3"))),
            )
            .unwrap();
        assert_eq!(recent_image(&library).as_deref(), Some("mix/capa"));
    }

    #[test]
    fn touch_then_eligible_play_counts_once() {
        let library = memory();
        let origin = play_origin("album", "10");
        library.touch_recent_origin(&origin).unwrap();
        library
            .record_play_with(1, false, 29.0, "album", Some(&origin))
            .unwrap();
        assert_eq!(library.recents(7, 50).unwrap()[0].entries[0].play_count, 0);
        library
            .record_play_with(1, false, 30.0, "album", Some(&origin))
            .unwrap();
        assert_eq!(library.recents(7, 50).unwrap()[0].entries[0].play_count, 1);
    }

    #[test]
    fn same_origin_aggregates_and_never_clears_filled_fields() {
        let library = memory();
        let mut origin = play_origin("playlist", "p-1");
        library
            .record_play_with(1, true, 100.0, "playlist", Some(&origin))
            .unwrap();
        origin.title = String::new();
        origin.subtitle = Some(String::new());
        origin.image_id = Some(String::new());
        origin.owner = None;
        library
            .record_play_with(2, true, 100.0, "playlist", Some(&origin))
            .unwrap();
        let entry = {
            let mut days = library.recents(7, 50).unwrap();
            days.remove(0).entries.remove(0)
        };
        assert_eq!(entry.kind, "playlist");
        assert_eq!(entry.title, "Origem");
        assert_eq!(entry.subtitle.as_deref(), Some("Dono"));
        assert_eq!(entry.image_id.as_deref(), Some("alb/1"));
        assert_eq!(entry.play_count, 2);
        assert_eq!(entry.item_id.as_deref(), Some("p-1"));
    }

    fn insert_recent_with_attribution(library: &Library, kind: &str, item_id: &str) {
        library
            .conn
            .execute(
                "INSERT INTO recent_origins
                   (origin_key, kind, title, subtitle, item_type, item_id, image_id, owner,
                    play_count, last_played_at)
                 VALUES (?1, ?2, 'Origem', 'Artista', ?2, ?3, 'alb/1', 'Artista', 4, 1000)",
                params![format!("{kind}\u{1f}{item_id}"), kind, item_id],
            )
            .unwrap();
    }

    fn attribution_of(library: &Library, kind: &str) -> (Option<String>, Option<String>) {
        let entries = library.recents(7, 50).unwrap();
        let entry = entries
            .iter()
            .flat_map(|day| day.entries.iter())
            .find(|entry| entry.kind == kind)
            .unwrap();
        (entry.subtitle.clone(), entry.owner.clone())
    }

    #[test]
    fn migration_clears_playlist_attribution_and_keeps_album_and_artist() {
        let library = memory();
        insert_recent_with_attribution(&library, "playlist", "mix-1");
        insert_recent_with_attribution(&library, "album", "10");
        insert_recent_with_attribution(&library, "artist", "9");

        library.migrate().unwrap();

        assert_eq!(attribution_of(&library, "playlist"), (None, None));
        let artist = Some("Artista".to_string());
        assert_eq!(
            attribution_of(&library, "album"),
            (artist.clone(), artist.clone())
        );
        assert_eq!(attribution_of(&library, "artist"), (artist.clone(), artist));
        let playlist = library
            .recents(7, 50)
            .unwrap()
            .into_iter()
            .flat_map(|day| day.entries)
            .find(|entry| entry.kind == "playlist")
            .unwrap();
        assert_eq!(playlist.title, "Origem");
        assert_eq!(playlist.image_id.as_deref(), Some("alb/1"));
        assert_eq!(playlist.play_count, 4);
        assert_eq!(playlist.last_played_at, 1000);
    }

    #[test]
    fn migration_clearing_playlist_attribution_is_idempotent() {
        let library = memory();
        insert_recent_with_attribution(&library, "playlist", "mix-1");
        library.migrate().unwrap();
        library.migrate().unwrap();
        assert_eq!(attribution_of(&library, "playlist"), (None, None));
    }

    #[test]
    fn opening_a_database_with_old_playlist_attribution_clears_it() {
        let path = std::env::temp_dir().join(format!(
            "talune-library-playlist-attribution-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let library = Library::open(&path).unwrap();
            insert_recent_with_attribution(&library, "playlist", "mix-1");
            insert_recent_with_attribution(&library, "album", "10");
        }
        let library = Library::open(&path).unwrap();
        assert_eq!(attribution_of(&library, "playlist"), (None, None));
        assert_eq!(
            attribution_of(&library, "album").0.as_deref(),
            Some("Artista")
        );
        drop(library);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn playlist_without_attribution_stays_without_it_after_replay() {
        let library = memory();
        insert_recent_with_attribution(&library, "playlist", "mix-1");
        library.migrate().unwrap();
        let origin = super::PlayOrigin {
            subtitle: None,
            owner: None,
            ..play_origin("playlist", "mix-1")
        };
        library.touch_recent_origin(&origin).unwrap();
        library
            .record_play_with(1, true, 100.0, "playlist", Some(&origin))
            .unwrap();
        assert_eq!(attribution_of(&library, "playlist"), (None, None));
        let entry = library.recents(7, 50).unwrap().remove(0).entries.remove(0);
        assert_eq!(entry.play_count, 5);
    }

    #[test]
    fn recents_prune_keeps_the_hundred_most_recent_origins() {
        let library = memory();
        let now = super::now_ms();
        for index in 0..101 {
            library
                .conn
                .execute(
                    "INSERT INTO recent_origins
                       (origin_key, kind, title, item_id, play_count, last_played_at)
                     VALUES (?1, 'album', 'O', ?2, 1, ?3)",
                    params![
                        format!("album\u{1f}{index}"),
                        index.to_string(),
                        now - 1000 + index
                    ],
                )
                .unwrap();
        }
        library
            .record_play_with(1, true, 100.0, "album", Some(&play_origin("album", "new")))
            .unwrap();
        let mut days = library.recents(7, 100).unwrap();
        let entries = days.remove(0).entries;
        assert_eq!(entries.len(), 100);
        assert_eq!(entries[0].item_id.as_deref(), Some("new"));
        assert!(!entries
            .iter()
            .any(|entry| entry.item_id.as_deref() == Some("0")));
    }

    #[test]
    fn recents_groups_by_local_day_and_honours_the_limits() {
        let library = memory();
        let now = super::now_ms();
        let yesterday = now - 86_400_000;
        for (key, played) in [("album\u{1f}1", now), ("album\u{1f}2", yesterday)] {
            library
                .conn
                .execute(
                    "INSERT INTO recent_origins
                       (origin_key, kind, title, item_id, play_count, last_played_at)
                     VALUES (?1, 'album', 'O', '1', 1, ?2)",
                    params![key, played],
                )
                .unwrap();
        }
        let days = library.recents(7, 50).unwrap();
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].date, super::local_date(now as u64));
        assert_eq!(days[1].date, super::local_date(yesterday as u64));
        assert_eq!(library.recents(1, 50).unwrap().len(), 1);
        assert_eq!(library.recents(7, 1).unwrap()[0].entries.len(), 1);
    }

    #[test]
    fn recents_remove_deletes_only_the_aggregate() {
        let library = memory();
        library
            .record_play_with(1, true, 100.0, "album", Some(&play_origin("album", "10")))
            .unwrap();
        assert!(library.remove_recent_origin("album", "10").unwrap());
        assert!(!library.remove_recent_origin("album", "10").unwrap());
        assert!(library.recents(7, 50).unwrap().is_empty());
        assert_eq!(library.stats().unwrap().history, 1);
    }

    #[test]
    fn reset_clears_history_and_recent_origins() {
        let mut library = memory();
        library
            .record_play_with(1, true, 100.0, "album", Some(&play_origin("album", "10")))
            .unwrap();
        library.reset().unwrap();
        assert_eq!(library.stats().unwrap().history, 0);
        assert!(library.recents(7, 50).unwrap().is_empty());
    }

    #[test]
    fn downloaded_filter_covers_tracks_albums_and_artists() {
        let library = temp();
        for (kind, id) in [("album", "10"), ("artist", "20"), ("track", "30")] {
            library
                .conn
                .execute(
                    "INSERT INTO favorites (entity_type, entity_id, title, album_id, artist_id, created_ms, synced_at)
                     VALUES (?1, ?2, 't', '10', '20', 1, 1)",
                    params![kind, id],
                )
                .unwrap();
        }
        assert_eq!(library.query("albums", 50, 0, None).unwrap().total, 1);
        assert_eq!(
            library
                .query_with_downloaded("albums", 50, 0, None, true)
                .unwrap()
                .total,
            0
        );
        library
            .conn
            .execute(
                "INSERT INTO downloads (track_id, path, quality, size_bytes, downloaded_at)
                 VALUES ('30', 'x.m4a', 'HIGH', 1, 1)",
                [],
            )
            .unwrap();
        for kind in ["tracks", "albums", "artists"] {
            assert_eq!(
                library
                    .query_with_downloaded(kind, 50, 0, None, true)
                    .unwrap()
                    .total,
                1,
                "{kind}"
            );
        }
        assert_eq!(
            library
                .query_with_downloaded("playlists", 50, 0, None, true)
                .unwrap()
                .total,
            0
        );
    }

    #[test]
    fn saved_state_marks_only_after_a_sync_and_tracks_writes() {
        let library = memory();
        assert_eq!(library.saved_state().unwrap().saved("album", "1"), None);
        library.mark_saved("album", "1", true).unwrap();
        assert_eq!(
            library.saved_state().unwrap().saved("album", "1"),
            Some(true)
        );
        library.set_meta("last_sync_ms", "1").unwrap();
        let state = library.saved_state().unwrap();
        assert_eq!(state.saved("album", "1"), Some(true));
        assert_eq!(state.saved("artist", "9"), Some(false));
        library.mark_saved("album", "1", false).unwrap();
        assert_eq!(
            library.saved_state().unwrap().saved("album", "1"),
            Some(false)
        );
    }

    #[test]
    fn migration_v4_to_current_keeps_history_and_creates_recent_origins() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 4;
             CREATE TABLE favorites (entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, title TEXT NOT NULL, subtitle TEXT, album_id TEXT, artist_id TEXT, created_ms INTEGER NOT NULL, audio_quality TEXT, label TEXT, cover_path TEXT, release_date TEXT, duration_ms INTEGER, explicit INTEGER, description TEXT, item_count INTEGER, synced_at INTEGER NOT NULL, PRIMARY KEY (entity_type, entity_id));
             CREATE TABLE downloads (track_id TEXT PRIMARY KEY, path TEXT NOT NULL, quality TEXT, size_bytes INTEGER NOT NULL, downloaded_at INTEGER NOT NULL);
             CREATE TABLE play_history (id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL, played_at INTEGER NOT NULL, completed INTEGER NOT NULL DEFAULT 0, source TEXT);
             CREATE TABLE queue_state (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE sync_meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
             INSERT INTO play_history (track_id, played_at, completed, source)
               VALUES ('1', 1000, 1, 'album');",
        )
        .unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        let version: i64 = library
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 8);
        assert_eq!(library.stats().unwrap().history, 1);
        assert!(library.recents(7, 50).unwrap().is_empty());
        library.mark_saved("video", "9", true).unwrap();
        assert_eq!(
            library.saved_state().unwrap().saved("video", "9"),
            Some(true)
        );
    }

    #[test]
    fn migration_v5_keeps_scrobbles_and_creates_recent_origins() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 5;
             CREATE TABLE favorites (entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, title TEXT NOT NULL, subtitle TEXT, album_id TEXT, artist_id TEXT, created_ms INTEGER NOT NULL, audio_quality TEXT, label TEXT, cover_path TEXT, release_date TEXT, duration_ms INTEGER, explicit INTEGER, description TEXT, item_count INTEGER, synced_at INTEGER NOT NULL, PRIMARY KEY (entity_type, entity_id));
             CREATE TABLE downloads (track_id TEXT PRIMARY KEY, path TEXT NOT NULL, quality TEXT, size_bytes INTEGER NOT NULL, downloaded_at INTEGER NOT NULL);
             CREATE TABLE play_history (id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL, played_at INTEGER NOT NULL, completed INTEGER NOT NULL DEFAULT 0, source TEXT);
             CREATE TABLE queue_state (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE sync_meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE scrobbles (id INTEGER PRIMARY KEY AUTOINCREMENT, artist TEXT NOT NULL, title TEXT NOT NULL, album TEXT, duration_ms INTEGER NOT NULL, played_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, sent INTEGER NOT NULL DEFAULT 0, next_attempt_ms INTEGER NOT NULL DEFAULT 0);
             INSERT INTO scrobbles (artist, title, duration_ms, played_at)
               VALUES ('Artista', 'Faixa', 200000, 10);",
        )
        .unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        let version: i64 = library
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 8);
        assert_eq!(library.scrobbles_waiting().unwrap(), 1);
        assert!(library.recents(7, 50).unwrap().is_empty());
    }

    #[test]
    fn migration_v6_to_v7_adds_track_metadata_to_history() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 6;
             CREATE TABLE favorites (entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, title TEXT NOT NULL, subtitle TEXT, album_id TEXT, artist_id TEXT, created_ms INTEGER NOT NULL, audio_quality TEXT, label TEXT, cover_path TEXT, release_date TEXT, duration_ms INTEGER, explicit INTEGER, description TEXT, item_count INTEGER, synced_at INTEGER NOT NULL, PRIMARY KEY (entity_type, entity_id));
             CREATE TABLE downloads (track_id TEXT PRIMARY KEY, path TEXT NOT NULL, quality TEXT, size_bytes INTEGER NOT NULL, downloaded_at INTEGER NOT NULL);
             CREATE TABLE play_history (id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL, played_at INTEGER NOT NULL, completed INTEGER NOT NULL DEFAULT 0, source TEXT);
             CREATE TABLE queue_state (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE sync_meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE scrobbles (id INTEGER PRIMARY KEY AUTOINCREMENT, artist TEXT NOT NULL, title TEXT NOT NULL, album TEXT, duration_ms INTEGER NOT NULL, played_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, sent INTEGER NOT NULL DEFAULT 0, next_attempt_ms INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE recent_origins (origin_key TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL DEFAULT '', subtitle TEXT, item_type TEXT, item_id TEXT, image_id TEXT, owner TEXT, play_count INTEGER NOT NULL DEFAULT 0, last_played_at INTEGER NOT NULL DEFAULT 0);
             INSERT INTO play_history (track_id, played_at, completed, source)
               VALUES ('1', 1000, 1, 'album');
             INSERT INTO recent_origins (origin_key, kind, title, item_id, play_count, last_played_at)
               VALUES ('album' || char(31) || '10', 'album', 'Álbum', '10', 3, 1000);",
        )
        .unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        let version: i64 = library
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 8);
        assert_eq!(library.stats().unwrap().history, 1);
        let (seconds, title): (f64, Option<String>) = library
            .conn
            .query_row("SELECT seconds, title FROM play_history", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(seconds, 0.0);
        assert_eq!(title, None);
        assert_eq!(library.recents(7, 50).unwrap()[0].entries[0].play_count, 3);
    }

    #[test]
    fn migration_v7_to_v8_adds_album_title_and_disc_position_to_favorites() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 7;
             CREATE TABLE favorites (entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, title TEXT NOT NULL, subtitle TEXT, album_id TEXT, artist_id TEXT, created_ms INTEGER NOT NULL, audio_quality TEXT, label TEXT, cover_path TEXT, release_date TEXT, duration_ms INTEGER, explicit INTEGER, description TEXT, item_count INTEGER, synced_at INTEGER NOT NULL, PRIMARY KEY (entity_type, entity_id));
             CREATE TABLE downloads (track_id TEXT PRIMARY KEY, path TEXT NOT NULL, quality TEXT, size_bytes INTEGER NOT NULL, downloaded_at INTEGER NOT NULL);
             CREATE TABLE play_history (id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL, played_at INTEGER NOT NULL, completed INTEGER NOT NULL DEFAULT 0, source TEXT, seconds REAL NOT NULL DEFAULT 0, title TEXT, artist TEXT, album TEXT, image_id TEXT, duration_ms INTEGER, origin_title TEXT, origin_item_type TEXT, origin_item_id TEXT);
             CREATE TABLE queue_state (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE sync_meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE scrobbles (id INTEGER PRIMARY KEY AUTOINCREMENT, artist TEXT NOT NULL, title TEXT NOT NULL, album TEXT, duration_ms INTEGER NOT NULL, played_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, sent INTEGER NOT NULL DEFAULT 0, next_attempt_ms INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE recent_origins (origin_key TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL DEFAULT '', subtitle TEXT, item_type TEXT, item_id TEXT, image_id TEXT, owner TEXT, play_count INTEGER NOT NULL DEFAULT 0, last_played_at INTEGER NOT NULL DEFAULT 0);
             INSERT INTO favorites (entity_type, entity_id, title, album_id, created_ms, synced_at)
               VALUES ('track', '1', 'Faixa', '20', 1000, 1);
             INSERT INTO play_history (track_id, played_at, completed, title)
               VALUES ('1', 1000, 1, 'Faixa');",
        )
        .unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        let version: i64 = library
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 8);
        let (album_id, album_title, track_number, volume_number): (
            String,
            Option<String>,
            Option<i64>,
            Option<i64>,
        ) = library
            .conn
            .query_row(
                "SELECT album_id, album_title, track_number, volume_number FROM favorites",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(album_id, "20");
        assert_eq!(album_title, None);
        assert_eq!(track_number, None);
        assert_eq!(volume_number, None);
        assert!(library.recent_albums(50, 0).unwrap().items.is_empty());
        assert_eq!(library.history(50, None).unwrap().items.len(), 1);
    }
}
