use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use talune_api::{V1Client, V2Client};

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

CREATE INDEX IF NOT EXISTS idx_fav_type_created ON favorites (entity_type, created_ms DESC);
CREATE INDEX IF NOT EXISTS idx_fav_label ON favorites (entity_type, label);
CREATE INDEX IF NOT EXISTS idx_fav_quality ON favorites (entity_type, audio_quality);
CREATE INDEX IF NOT EXISTS idx_hist_track ON play_history (track_id);
CREATE INDEX IF NOT EXISTS idx_hist_played ON play_history (played_at DESC);
"#;

const HISTORY_LIMIT: i64 = 5000;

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
    #[serde(default)]
    pub device: Option<String>,
}

pub struct Library {
    conn: Connection,
}

impl Library {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("criar diretório da biblioteca")?;
        }
        let conn = Connection::open(path).context("abrir SQLite")?;
        let library = Self { conn };
        library.migrate()?;
        Ok(library)
    }

    pub fn open_for_user(uid: &str) -> Result<Self> {
        let dir = dirs::data_dir()
            .ok_or_else(|| anyhow!("diretório de dados indisponível"))?
            .join("Talune");
        Self::open(&dir.join(format!("library-{uid}.sqlite")))
    }

    fn migrate(&self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        self.conn
            .execute_batch(SCHEMA)
            .context("aplicar schema da biblioteca")?;
        if version == 1 {
            self.conn
                .execute_batch(
                    "ALTER TABLE favorites ADD COLUMN album_id TEXT;
                     ALTER TABLE favorites ADD COLUMN artist_id TEXT;",
                )
                .context("migrar favoritos para v2")?;
        }
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_fav_album ON favorites (album_id);
             CREATE INDEX IF NOT EXISTS idx_fav_artist ON favorites (artist_id);",
        )?;
        self.conn
            .pragma_update(None, "user_version", 2)
            .context("gravar user_version")?;
        Ok(())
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
             DELETE FROM queue_state; DELETE FROM sync_meta; VACUUM;",
        )?;
        Ok(())
    }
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
            transaction.execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, album_id, artist_id,
                    created_ms, audio_quality, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(entity_type, entity_id) DO UPDATE SET
                   title = excluded.title,
                   subtitle = excluded.subtitle,
                   album_id = COALESCE(excluded.album_id, favorites.album_id),
                   artist_id = COALESCE(excluded.artist_id, favorites.artist_id),
                   created_ms = excluded.created_ms,
                   audio_quality = COALESCE(excluded.audio_quality, favorites.audio_quality),
                   synced_at = excluded.synced_at",
                params![kind, id, title, subtitle, album_id, artist_id, created, quality, started],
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
    use super::{Filter, Library};
    use rusqlite::{params, Connection};

    fn memory() -> Library {
        let conn = Connection::open_in_memory().unwrap();
        let library = Library { conn };
        library.migrate().unwrap();
        library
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
            device: None,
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
}
