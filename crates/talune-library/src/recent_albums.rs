use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;

use talune_protocol::payloads::{CatalogItem, LibraryRecentAlbumsResult, RecentAlbumEntry};
use talune_protocol::{item_types, library_limits};

use crate::{item_from_row, Library, LibraryKind, QueryError};

const ITEM_COLUMNS: &str = "entity_id, title, subtitle, album_id, artist_id, audio_quality,
     cover_path, release_date, duration_ms, explicit, description, item_count, created_ms";

struct LikedTrack {
    item: CatalogItem,
    added_at: i64,
    album_title: Option<String>,
}

#[derive(Default)]
struct AlbumGroup {
    saved: Option<(CatalogItem, i64)>,
    tracks: Vec<LikedTrack>,
}

impl AlbumGroup {
    fn added_at(&self) -> i64 {
        let saved_at = self.saved.as_ref().map(|(_, added_at)| *added_at);
        let liked_at = self.tracks.iter().map(|track| track.added_at).max();
        saved_at.max(liked_at).unwrap_or(0)
    }

    fn into_entry(mut self, album_id: String) -> Option<RecentAlbumEntry> {
        let added_at = self.added_at().max(0) as u64;
        if let Some((album, _)) = self.saved {
            return Some(RecentAlbumEntry {
                album,
                album_saved: true,
                added_at,
                tracks: Vec::new(),
            });
        }
        self.tracks.sort_by_key(|track| Reverse(track.added_at));
        let title = self
            .tracks
            .iter()
            .find_map(|track| track.album_title.clone())?;
        let newest = &self.tracks.first()?.item;
        let mut album = CatalogItem::new(item_types::ALBUM, album_id, title);
        album.subtitle.clone_from(&newest.subtitle);
        album.artist_id.clone_from(&newest.artist_id);
        album.image_id = self
            .tracks
            .iter()
            .find_map(|track| track.item.image_id.clone());
        album.saved = Some(false);
        let mut tracks: Vec<LikedTrack> = self.tracks;
        tracks.sort_by(disc_order);
        Some(RecentAlbumEntry {
            album,
            album_saved: false,
            added_at,
            tracks: tracks.into_iter().map(|track| track.item).collect(),
        })
    }
}

fn disc_order(left: &LikedTrack, right: &LikedTrack) -> Ordering {
    nulls_last(left.item.volume_number, right.item.volume_number)
        .then_with(|| nulls_last(left.item.track_number, right.item.track_number))
        .then_with(|| right.added_at.cmp(&left.added_at))
        .then_with(|| left.item.id.cmp(&right.item.id))
}

fn nulls_last(left: Option<u32>, right: Option<u32>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

impl Library {
    pub fn recent_albums(
        &self,
        limit: u32,
        offset: u32,
    ) -> std::result::Result<LibraryRecentAlbumsResult, QueryError> {
        if !(library_limits::MIN..=library_limits::MAX).contains(&limit) {
            return Err(QueryError::InvalidLimit(limit));
        }
        let mut entries = self
            .album_groups()
            .map_err(|error| QueryError::Database(error.into()))?
            .into_iter()
            .filter_map(|(album_id, group)| group.into_entry(album_id))
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            right
                .added_at
                .cmp(&left.added_at)
                .then_with(|| left.album.id.cmp(&right.album.id))
        });
        let total = entries.len() as u64;
        let items = entries
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .collect();
        Ok(LibraryRecentAlbumsResult { items, total })
    }

    fn album_groups(&self) -> rusqlite::Result<HashMap<String, AlbumGroup>> {
        let mut groups: HashMap<String, AlbumGroup> = HashMap::new();
        let mut albums = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM favorites WHERE entity_type = 'album'"
        ))?;
        let rows = albums.query_map([], |row| {
            Ok((
                item_from_row(LibraryKind::Albums, row)?,
                row.get::<_, i64>(12)?,
            ))
        })?;
        for row in rows {
            let (album, added_at) = row?;
            let album_id = album.id.clone();
            groups.entry(album_id).or_default().saved = Some((album, added_at));
        }
        let mut tracks = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS}, album_title, track_number, volume_number
             FROM favorites
             WHERE entity_type = 'track' AND album_id IS NOT NULL AND TRIM(album_id) <> ''"
        ))?;
        let rows = tracks.query_map([], |row| {
            let mut item = item_from_row(LibraryKind::Tracks, row)?;
            item.track_number = row
                .get::<_, Option<i64>>(14)?
                .and_then(|value| u32::try_from(value).ok());
            item.volume_number = row
                .get::<_, Option<i64>>(15)?
                .and_then(|value| u32::try_from(value).ok());
            Ok(LikedTrack {
                item,
                added_at: row.get(12)?,
                album_title: row
                    .get::<_, Option<String>>(13)?
                    .filter(|title| !title.trim().is_empty()),
            })
        })?;
        for row in rows {
            let track = row?;
            let Some(album_id) = track.item.album_id.clone() else {
                continue;
            };
            groups.entry(album_id).or_default().tracks.push(track);
        }
        Ok(groups)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Library, QueryError};
    use rusqlite::{params, Connection};
    use talune_protocol::item_types;

    fn memory() -> Library {
        let library = Library {
            conn: Connection::open_in_memory().unwrap(),
        };
        library.migrate().unwrap();
        library
    }

    fn saved_album(library: &Library, id: &str, title: &str, created_ms: i64) {
        library
            .conn
            .execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, artist_id, cover_path,
                    release_date, item_count, created_ms, synced_at)
                 VALUES ('album', ?1, ?2, 'Artista Alfa', '101', ?3, '2024-05-10', 12, ?4, 1)",
                params![id, title, format!("alb/{id}"), created_ms],
            )
            .unwrap();
    }

    struct Liked<'a> {
        id: &'a str,
        album_id: Option<&'a str>,
        album_title: Option<&'a str>,
        track_number: Option<i64>,
        volume_number: Option<i64>,
        created_ms: i64,
    }

    fn liked_track(library: &Library, track: Liked<'_>) {
        library
            .conn
            .execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, album_id, artist_id, cover_path,
                    duration_ms, album_title, track_number, volume_number, created_ms, synced_at)
                 VALUES ('track', ?1, ?2, 'Artista Beta', ?3, '102', ?4, 198000, ?5, ?6, ?7, ?8, 1)",
                params![
                    track.id,
                    format!("Faixa {}", track.id),
                    track.album_id,
                    track.album_id.map(|id| format!("alb/{id}")),
                    track.album_title,
                    track.track_number,
                    track.volume_number,
                    track.created_ms
                ],
            )
            .unwrap();
    }

    fn liked<'a>(id: &'a str, album_id: &'a str, created_ms: i64) -> Liked<'a> {
        Liked {
            id,
            album_id: Some(album_id),
            album_title: Some("Álbum Dois"),
            track_number: None,
            volume_number: None,
            created_ms,
        }
    }

    #[test]
    fn empty_library_has_no_entries() {
        let library = memory();
        let page = library.recent_albums(50, 0).unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.total, 0);
    }

    #[test]
    fn saved_album_is_one_entry_without_tracks() {
        let library = memory();
        saved_album(&library, "2001", "Álbum Um", 1_000);
        let page = library.recent_albums(50, 0).unwrap();
        assert_eq!(page.total, 1);
        let entry = &page.items[0];
        assert!(entry.album_saved);
        assert!(entry.tracks.is_empty());
        assert_eq!(entry.added_at, 1_000);
        assert_eq!(entry.album.item_type, item_types::ALBUM);
        assert_eq!(entry.album.id, "2001");
        assert_eq!(entry.album.title, "Álbum Um");
        assert_eq!(entry.album.subtitle.as_deref(), Some("Artista Alfa"));
        assert_eq!(entry.album.image_id.as_deref(), Some("alb/2001"));
        assert_eq!(entry.album.item_count, Some(12));
        assert_eq!(entry.album.saved, Some(true));
    }

    #[test]
    fn liked_tracks_only_build_the_album_and_list_the_tracks_in_disc_order() {
        let library = memory();
        liked_track(
            &library,
            Liked {
                track_number: Some(3),
                volume_number: Some(1),
                ..liked("33", "2002", 2_000)
            },
        );
        liked_track(
            &library,
            Liked {
                track_number: Some(1),
                volume_number: Some(1),
                ..liked("31", "2002", 1_000)
            },
        );
        liked_track(
            &library,
            Liked {
                track_number: Some(1),
                volume_number: Some(2),
                ..liked("41", "2002", 1_500)
            },
        );
        let page = library.recent_albums(50, 0).unwrap();
        assert_eq!(page.total, 1);
        let entry = &page.items[0];
        assert!(!entry.album_saved);
        assert_eq!(entry.added_at, 2_000);
        assert_eq!(entry.album.item_type, item_types::ALBUM);
        assert_eq!(entry.album.id, "2002");
        assert_eq!(entry.album.title, "Álbum Dois");
        assert_eq!(entry.album.subtitle.as_deref(), Some("Artista Beta"));
        assert_eq!(entry.album.artist_id.as_deref(), Some("102"));
        assert_eq!(entry.album.image_id.as_deref(), Some("alb/2002"));
        assert_eq!(entry.album.saved, Some(false));
        let ids: Vec<&str> = entry.tracks.iter().map(|track| track.id.as_str()).collect();
        assert_eq!(ids, vec!["31", "33", "41"]);
        let first = &entry.tracks[0];
        assert_eq!(first.item_type, item_types::TRACK);
        assert_eq!(first.album_id.as_deref(), Some("2002"));
        assert_eq!(first.track_number, Some(1));
        assert_eq!(first.volume_number, Some(1));
        assert_eq!(first.duration_ms, Some(198_000));
        assert_eq!(first.saved, Some(true));
    }

    #[test]
    fn saved_album_with_liked_tracks_is_a_single_entry_dated_by_the_latest_addition() {
        let library = memory();
        saved_album(&library, "2001", "Álbum Um", 1_000);
        liked_track(&library, liked("11", "2001", 5_000));
        let page = library.recent_albums(50, 0).unwrap();
        assert_eq!(page.total, 1);
        let entry = &page.items[0];
        assert!(entry.album_saved);
        assert!(entry.tracks.is_empty());
        assert_eq!(entry.added_at, 5_000);
        assert_eq!(entry.album.title, "Álbum Um");
    }

    #[test]
    fn entries_are_ordered_by_the_latest_addition() {
        let library = memory();
        saved_album(&library, "2001", "Álbum Um", 3_000);
        saved_album(&library, "2003", "Álbum Três", 1_000);
        liked_track(&library, liked("21", "2002", 2_000));
        liked_track(&library, liked("31", "2003", 4_000));
        let page = library.recent_albums(50, 0).unwrap();
        let ids: Vec<&str> = page
            .items
            .iter()
            .map(|entry| entry.album.id.as_str())
            .collect();
        assert_eq!(ids, vec!["2003", "2001", "2002"]);
        assert_eq!(page.items[0].added_at, 4_000);
    }

    #[test]
    fn tracks_without_album_id_or_album_title_stay_out() {
        let library = memory();
        liked_track(
            &library,
            Liked {
                album_id: None,
                ..liked("1", "", 3_000)
            },
        );
        liked_track(
            &library,
            Liked {
                album_title: None,
                ..liked("2", "2009", 2_000)
            },
        );
        liked_track(&library, liked("3", "2002", 1_000));
        let page = library.recent_albums(50, 0).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].album.id, "2002");
    }

    #[test]
    fn album_without_title_uses_any_liked_track_that_has_it() {
        let library = memory();
        liked_track(
            &library,
            Liked {
                album_title: None,
                ..liked("2", "2002", 2_000)
            },
        );
        liked_track(&library, liked("1", "2002", 1_000));
        let page = library.recent_albums(50, 0).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].album.title, "Álbum Dois");
        assert_eq!(page.items[0].tracks.len(), 2);
        assert_eq!(page.items[0].added_at, 2_000);
    }

    #[test]
    fn pages_by_limit_and_offset_and_rejects_invalid_limit() {
        let library = memory();
        saved_album(&library, "1", "A", 3_000);
        saved_album(&library, "2", "B", 2_000);
        saved_album(&library, "3", "C", 1_000);
        let page = library.recent_albums(1, 1).unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].album.id, "2");
        assert!(library.recent_albums(50, 10).unwrap().items.is_empty());
        for limit in [0, 101] {
            assert!(matches!(
                library.recent_albums(limit, 0),
                Err(QueryError::InvalidLimit(_))
            ));
        }
    }
}
