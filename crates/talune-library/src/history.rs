use rusqlite::params;
use talune_protocol::payloads::{HistoryEntry, LibraryHistoryResult};
use talune_protocol::{catalog_limits, library_limits};

use crate::{Library, QueryError, PLAY_SECONDS_THRESHOLD};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HistoryPosition {
    played_at: i64,
    play_id: i64,
}

impl HistoryPosition {
    fn parse(cursor: &str) -> Option<Self> {
        if cursor.is_empty() || cursor.len() > catalog_limits::MAX_CURSOR_LEN {
            return None;
        }
        let (played_at, play_id) = cursor.split_once(':')?;
        let played_at: i64 = played_at.parse().ok()?;
        let play_id: i64 = play_id.parse().ok()?;
        (played_at >= 0 && play_id >= 0).then_some(Self { played_at, play_id })
    }

    fn cursor(self) -> String {
        format!("{}:{}", self.played_at, self.play_id)
    }
}

impl Library {
    pub fn history(
        &self,
        limit: u32,
        cursor: Option<&str>,
    ) -> std::result::Result<LibraryHistoryResult, QueryError> {
        if !(library_limits::MIN..=library_limits::MAX).contains(&limit) {
            return Err(QueryError::InvalidLimit(limit));
        }
        let before = match cursor {
            Some(cursor) => Some(HistoryPosition::parse(cursor).ok_or(QueryError::InvalidCursor)?),
            None => None,
        };
        self.history_page(limit, before)
            .map_err(|error| QueryError::Database(error.into()))
    }

    fn history_page(
        &self,
        limit: u32,
        before: Option<HistoryPosition>,
    ) -> rusqlite::Result<LibraryHistoryResult> {
        let mut statement = self.conn.prepare(
            "SELECT h.id, h.track_id, h.title, h.artist, h.album, h.image_id, h.duration_ms,
                    h.played_at,
                    COALESCE(
                      (SELECT NULLIF(f.album_id, '') FROM favorites f
                       WHERE f.entity_type = 'track' AND f.entity_id = h.track_id),
                      CASE WHEN h.origin_item_type = 'album'
                           THEN NULLIF(h.origin_item_id, '') END)
             FROM play_history h
             WHERE (h.completed <> 0 OR h.seconds >= ?1)
               AND h.title IS NOT NULL AND h.title <> ''
               AND (?2 IS NULL OR h.played_at < ?2 OR (h.played_at = ?2 AND h.id < ?3))
             ORDER BY h.played_at DESC, h.id DESC
             LIMIT ?4",
        )?;
        let rows = statement.query_map(
            params![
                PLAY_SECONDS_THRESHOLD,
                before.map(|position| position.played_at),
                before.map(|position| position.play_id),
                i64::from(limit) + 1
            ],
            |row| {
                let track_id: String = row.get(1)?;
                let image_id: Option<String> = row.get(5)?;
                Ok(HistoryEntry {
                    play_id: row.get::<_, i64>(0)?.max(0) as u64,
                    track_id: track_id.parse().unwrap_or_default(),
                    title: row.get(2)?,
                    artist: non_blank(row.get(3)?),
                    album: non_blank(row.get(4)?),
                    album_id: row.get(8)?,
                    image_id: image_id
                        .filter(|value| !value.trim().is_empty() && !value.contains("://")),
                    duration_ms: row
                        .get::<_, Option<i64>>(6)?
                        .map(|value| value.max(0) as u64),
                    played_at: row.get::<_, i64>(7)?.max(0) as u64,
                })
            },
        )?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        let next_cursor = if items.len() > limit as usize {
            items.truncate(limit as usize);
            items.last().map(|entry| {
                HistoryPosition {
                    played_at: entry.played_at as i64,
                    play_id: entry.play_id as i64,
                }
                .cursor()
            })
        } else {
            None
        };
        Ok(LibraryHistoryResult { items, next_cursor })
    }
}

fn non_blank(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use crate::{Library, PlayOrigin, PlayedTrack, QueryError};
    use rusqlite::{params, Connection};

    fn memory() -> Library {
        let library = Library {
            conn: Connection::open_in_memory().unwrap(),
        };
        library.migrate().unwrap();
        library
    }

    struct Play<'a> {
        track_id: &'a str,
        played_at: i64,
        completed: bool,
        seconds: f64,
        title: Option<&'a str>,
        image_id: Option<&'a str>,
        origin: Option<(&'a str, &'a str)>,
    }

    impl<'a> Play<'a> {
        fn heard(track_id: &'a str, played_at: i64) -> Self {
            Self {
                track_id,
                played_at,
                completed: true,
                seconds: 200.0,
                title: Some("Faixa"),
                image_id: Some("alb/1"),
                origin: None,
            }
        }
    }

    fn insert(library: &Library, play: Play<'_>) -> i64 {
        library
            .conn
            .execute(
                "INSERT INTO play_history
                   (track_id, played_at, completed, source, seconds, title, artist, album,
                    image_id, duration_ms, origin_item_type, origin_item_id)
                 VALUES (?1, ?2, ?3, 'album', ?4, ?5, 'Artista', 'Álbum', ?6, 200000, ?7, ?8)",
                params![
                    play.track_id,
                    play.played_at,
                    i64::from(play.completed),
                    play.seconds,
                    play.title,
                    play.image_id,
                    play.origin.map(|origin| origin.0),
                    play.origin.map(|origin| origin.1),
                ],
            )
            .unwrap();
        library.conn.last_insert_rowid()
    }

    #[test]
    fn empty_history_has_no_items_and_no_cursor() {
        let library = memory();
        let page = library.history(50, None).unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.next_cursor, None);
    }

    #[test]
    fn history_is_newest_first_and_pages_without_gaps_or_repeats() {
        let library = memory();
        let oldest = insert(&library, Play::heard("1", 1_000));
        let tie_first = insert(&library, Play::heard("2", 2_000));
        let tie_second = insert(&library, Play::heard("2", 2_000));

        let first = library.history(2, None).unwrap();
        let ids: Vec<u64> = first.items.iter().map(|item| item.play_id).collect();
        assert_eq!(ids, vec![tie_second as u64, tie_first as u64]);
        assert_eq!(first.items[0].track_id, 2);
        assert_eq!(first.items[0].played_at, 2_000);
        assert_eq!(first.items[0].title.as_deref(), Some("Faixa"));
        assert_eq!(first.items[0].artist.as_deref(), Some("Artista"));
        assert_eq!(first.items[0].album.as_deref(), Some("Álbum"));
        assert_eq!(first.items[0].duration_ms, Some(200_000));
        let cursor = first.next_cursor.expect("next_cursor");

        let second = library.history(2, Some(&cursor)).unwrap();
        let ids: Vec<u64> = second.items.iter().map(|item| item.play_id).collect();
        assert_eq!(ids, vec![oldest as u64]);
        assert_eq!(second.next_cursor, None);
    }

    #[test]
    fn short_plays_and_rows_without_title_stay_out() {
        let library = memory();
        insert(
            &library,
            Play {
                completed: false,
                seconds: 29.0,
                ..Play::heard("1", 1_000)
            },
        );
        insert(
            &library,
            Play {
                title: None,
                ..Play::heard("2", 2_000)
            },
        );
        let kept = insert(
            &library,
            Play {
                completed: false,
                seconds: 30.0,
                ..Play::heard("3", 3_000)
            },
        );
        let page = library.history(50, None).unwrap();
        let ids: Vec<u64> = page.items.iter().map(|item| item.play_id).collect();
        assert_eq!(ids, vec![kept as u64]);
    }

    #[test]
    fn album_id_comes_from_the_liked_track_or_the_album_origin() {
        let library = memory();
        library
            .conn
            .execute(
                "INSERT INTO favorites (entity_type, entity_id, title, album_id, created_ms, synced_at)
                 VALUES ('track', '1', 'Faixa', '77', 1, 1)",
                [],
            )
            .unwrap();
        insert(
            &library,
            Play {
                origin: Some(("album", "88")),
                ..Play::heard("1", 1_000)
            },
        );
        insert(
            &library,
            Play {
                origin: Some(("album", "88")),
                ..Play::heard("2", 2_000)
            },
        );
        insert(
            &library,
            Play {
                origin: Some(("playlist", "p-1")),
                image_id: Some("https://example.invalid/capa.jpg"),
                ..Play::heard("3", 3_000)
            },
        );
        let page = library.history(50, None).unwrap();
        let album_ids: Vec<Option<&str>> = page
            .items
            .iter()
            .map(|item| item.album_id.as_deref())
            .collect();
        assert_eq!(album_ids, vec![None, Some("88"), Some("77")]);
        assert_eq!(page.items[0].image_id, None);
        assert_eq!(page.items[1].image_id.as_deref(), Some("alb/1"));
    }

    #[test]
    fn invalid_limit_and_cursor_are_rejected() {
        let library = memory();
        for limit in [0, 101] {
            assert!(matches!(
                library.history(limit, None),
                Err(QueryError::InvalidLimit(_))
            ));
        }
        for cursor in ["", "x", "1:", ":1", "a:b", "-1:2", "1:2:3"] {
            assert!(
                matches!(
                    library.history(10, Some(cursor)),
                    Err(QueryError::InvalidCursor)
                ),
                "{cursor}"
            );
        }
    }

    #[test]
    fn record_play_entry_reports_history_and_recents_changes() {
        let library = memory();
        let origin = PlayOrigin {
            kind: "album".into(),
            title: "Álbum".into(),
            item_type: Some("album".into()),
            item_id: Some("10".into()),
            ..PlayOrigin::default()
        };
        let track = PlayedTrack {
            title: Some("Faixa".into()),
            ..PlayedTrack::default()
        };
        let heard = library
            .record_play_entry(1, false, 45.0, "album", Some(&origin), Some(&track))
            .unwrap();
        assert!(heard.history);
        assert!(heard.recents);

        let skipped = library
            .record_play_entry(2, false, 5.0, "album", Some(&origin), Some(&track))
            .unwrap();
        assert!(!skipped.history);
        assert!(!skipped.recents);

        let without_origin = library
            .record_play_entry(3, true, 0.0, "search", None, Some(&track))
            .unwrap();
        assert!(without_origin.history);
        assert!(!without_origin.recents);

        assert_eq!(library.history(50, None).unwrap().items.len(), 2);
    }
}
