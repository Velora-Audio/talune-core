//! Metadados da biblioteca para o motor (onda 3C).
//!
//! Adapta os favoritos locais (`Library::track_meta`) para o
//! [`TrackMetadata`] do player: o dedupe do shuffle e as regras de bloqueio
//! e explicit consultam por aqui. Faixa fora dos favoritos volta `None`
//! (fail-open: toca).

use std::path::{Path, PathBuf};

use talune_library::Library;
use talune_player::{TrackMeta, TrackMetadata};

#[derive(Debug, Clone)]
pub struct LibraryMetadata {
    path: PathBuf,
}

impl LibraryMetadata {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }

    pub fn lookup_at(path: &Path, track_id: i64) -> Option<TrackMeta> {
        let library = Library::open(path).ok()?;
        let meta = library.track_meta(track_id).ok()??;
        Some(TrackMeta {
            title: meta.title,
            artist: meta.artist,
            album: None,
            image_id: None,
            duration_ms: meta.duration_ms,
            isrc: meta.isrc,
            explicit: meta.explicit,
            artist_id: meta.artist_id,
        })
    }
}

impl TrackMetadata for LibraryMetadata {
    fn lookup(&self, track_id: i64) -> Option<TrackMeta> {
        Self::lookup_at(&self.path, track_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn seeded(path: &Path) {
        Library::open(path).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute(
            "INSERT INTO favorites
               (entity_type, entity_id, title, subtitle, artist_id, created_ms,
                duration_ms, explicit, isrc, synced_at)
             VALUES ('track', '7', 'Song', 'Band', '9', 1, 200000, 1, 'USQX1', 1)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn lookup_maps_the_favorite_row() {
        let path = std::env::temp_dir().join(format!(
            "talune-meta-test-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        seeded(&path);
        let meta = LibraryMetadata::new(&path).lookup(7).expect("meta");
        assert_eq!(meta.title.as_deref(), Some("Song"));
        assert_eq!(meta.artist.as_deref(), Some("Band"));
        assert_eq!(meta.artist_id.as_deref(), Some("9"));
        assert_eq!(meta.duration_ms, Some(200_000));
        assert_eq!(meta.explicit, Some(true));
        assert_eq!(meta.isrc.as_deref(), Some("USQX1"));
        assert_eq!(LibraryMetadata::new(&path).lookup(8), None);
        let _ = std::fs::remove_file(&path);
    }
}
