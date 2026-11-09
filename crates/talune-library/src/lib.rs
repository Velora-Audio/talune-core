mod search;

pub use search::{SearchFilter, SearchRequest, SearchSort};

use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use talune_api::{V1Client, V2Client};
use talune_protocol::payloads::{CatalogItem, Quality};
use talune_protocol::{cover_settings, item_types, library_kinds, library_limits, library_sorts};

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
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  track_id  TEXT NOT NULL,
  played_at INTEGER NOT NULL,
  completed INTEGER NOT NULL DEFAULT 0,
  source    TEXT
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

CREATE INDEX IF NOT EXISTS idx_fav_type_created ON favorites (entity_type, created_ms DESC);
CREATE INDEX IF NOT EXISTS idx_fav_label ON favorites (entity_type, label);
CREATE INDEX IF NOT EXISTS idx_fav_quality ON favorites (entity_type, audio_quality);
CREATE INDEX IF NOT EXISTS idx_hist_track ON play_history (track_id);
CREATE INDEX IF NOT EXISTS idx_hist_played ON play_history (played_at DESC);
CREATE INDEX IF NOT EXISTS idx_scrobble_pending ON scrobbles (sent, next_attempt_ms);
"#;

const HISTORY_LIMIT: i64 = 5000;
const SCHEMA_VERSION: i64 = 5;
const SCROBBLE_BACKOFF_BASE_MS: i64 = 60_000;
const SCROBBLE_BACKOFF_MAX_MS: i64 = 3_600_000;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueState {
    pub tracks: Vec<i64>,
    pub index: usize,
    #[serde(default)]
    pub seed: Option<u32>,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub quality: String,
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
        ] {
            self.ensure_column(name, definition)?;
        }
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_fav_album ON favorites (album_id);
             CREATE INDEX IF NOT EXISTS idx_fav_artist ON favorites (artist_id);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT);",
        )?;
        self.conn
            .pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    }

    fn ensure_column(&self, name: &str, definition: &str) -> rusqlite::Result<()> {
        let mut statement = self.conn.prepare("PRAGMA table_info(favorites)")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            if row.get::<_, String>(1)? == name {
                return Ok(());
            }
        }
        self.conn.execute_batch(&format!(
            "ALTER TABLE favorites ADD COLUMN {name} {definition};"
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
        let kind = LibraryKind::parse(kind).ok_or_else(|| QueryError::UnknownKind(kind.into()))?;
        if !(library_limits::MIN..=library_limits::MAX).contains(&limit) {
            return Err(QueryError::InvalidLimit(limit));
        }
        self.query_page(kind, limit, offset, LibrarySort::parse(sort))
            .map_err(QueryError::Database)
    }

    fn query_page(
        &self,
        kind: LibraryKind,
        limit: u32,
        offset: u32,
        sort: LibrarySort,
    ) -> Result<QueryPage> {
        let entity_type = kind.entity_type();
        let total: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM favorites WHERE entity_type = ?1",
            params![entity_type],
            |row| row.get(0),
        )?;
        let order = order_clause(sort);
        let sql = format!(
            "SELECT entity_id, title, subtitle, album_id, artist_id, audio_quality,
                    cover_path, release_date, duration_ms, explicit, description, item_count
             FROM favorites
             WHERE entity_type = ?1
             ORDER BY {order}
             LIMIT ?2 OFFSET ?3"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            params![entity_type, i64::from(limit), i64::from(offset)],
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

    pub fn record_play(&self, track_id: i64, completed: bool, source: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO play_history (track_id, played_at, completed, source)
             VALUES (?1, ?2, ?3, ?4)",
            params![track_id.to_string(), now_ms(), i64::from(completed), source],
        )?;
        self.conn.execute(
            "DELETE FROM play_history WHERE id NOT IN
             (SELECT id FROM play_history ORDER BY played_at DESC LIMIT ?1)",
            params![HISTORY_LIMIT],
        )?;
        Ok(())
    }

    pub fn save_queue(&self, state: &QueueState) -> Result<()> {
        let payload = serde_json::to_string(state)?;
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
        match payload {
            Some(payload) => Ok(Some(serde_json::from_str(&payload)?)),
            None => Ok(None),
        }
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

    pub fn enqueue_scrobble(&self, entry: &NewScrobble) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO scrobbles (artist, title, album, duration_ms, played_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                entry.artist,
                entry.title,
                entry.album,
                entry.duration_ms,
                entry.played_at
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
             DELETE FROM queue_state; DELETE FROM sync_meta; DELETE FROM settings;
             DELETE FROM scrobbles; VACUUM;",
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
    item.image_id = image_id.filter(|value| !value.trim().is_empty() && !value.contains("://"));
    item.release_date = non_empty(release_date);
    item.duration_ms = duration_ms.map(|value| value.max(0) as u64);
    item.explicit = explicit.map(|value| value != 0);
    item.description = non_empty(description);
    item.item_count = item_count.map(|value| value.max(0) as u32);
    Ok(item)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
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
            let description = item.get("description").and_then(Value::as_str);
            let item_count = item
                .get("numberOfTracks")
                .and_then(Value::as_u64)
                .map(|count| count as i64);
            transaction.execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, album_id, artist_id,
                    created_ms, audio_quality, cover_path, release_date, duration_ms,
                    explicit, description, item_count, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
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
                   synced_at = excluded.synced_at",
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
                    started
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
            seed: Some(7),
            shuffle: true,
            scope: "test".into(),
            quality: "LOSSLESS".into(),
        };
        library.save_queue(&state).unwrap();
        let loaded = library.load_queue().unwrap().unwrap();
        assert_eq!(loaded.tracks, vec![1, 2, 3]);
        assert_eq!(loaded.index, 1);
        assert_eq!(loaded.seed, Some(7));
        library.clear_queue().unwrap();
        assert!(library.load_queue().unwrap().is_none());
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
    fn migration_v3_to_v5_creates_settings_and_scrobbles_tables() {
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
        assert_eq!(version, 5);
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
}
