use anyhow::Result;
use rusqlite::params;
use std::cmp::Ordering;
use talune_api::{EntityKind, SearchEntry, SearchResults};
use talune_protocol::payloads::Quality;
use talune_protocol::{library_limits, search_sorts, search_types};

use crate::{Library, QueryError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSort {
    Relevance,
    Added,
    Updated,
    Alphabetical,
    Release,
    Artist,
    Label,
    Random,
    Listen,
}

impl SearchSort {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some(search_sorts::ADDED) => Self::Added,
            Some(search_sorts::UPDATED) => Self::Updated,
            Some(search_sorts::ALPHABETICAL) => Self::Alphabetical,
            Some(search_sorts::RELEASE) => Self::Release,
            Some(search_sorts::ARTIST) => Self::Artist,
            Some(search_sorts::LABEL) => Self::Label,
            Some(search_sorts::RANDOM) => Self::Random,
            Some(search_sorts::LISTEN) => Self::Listen,
            _ => Self::Relevance,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchFilter {
    pub downloaded: bool,
    pub hires: bool,
    pub label: Option<String>,
    pub artist_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: String,
    pub types: Vec<String>,
    pub sort: SearchSort,
    pub reverse: bool,
    pub seed: u64,
    pub filter: SearchFilter,
    pub limit: u32,
}

impl Library {
    pub fn search(
        &self,
        request: &SearchRequest,
    ) -> std::result::Result<SearchResults, QueryError> {
        if !(library_limits::MIN..=library_limits::MAX).contains(&request.limit) {
            return Err(QueryError::InvalidLimit(request.limit));
        }
        if request.query.trim().is_empty() {
            return Ok(SearchResults::default());
        }
        let tracks = self.search_section("track", request)?;
        let albums = self.search_section("album", request)?;
        let artists = self.search_section("artist", request)?;
        let playlists = self.search_section("playlist", request)?;
        Ok(SearchResults::from_entries(
            &request.query,
            request.limit,
            tracks,
            albums,
            artists,
            playlists,
        ))
    }

    fn search_section(
        &self,
        entity_type: &str,
        request: &SearchRequest,
    ) -> Result<Vec<SearchEntry>> {
        if !wants_type(request, entity_type) {
            return Ok(Vec::new());
        }
        let sql = search_sql(entity_type);
        let kind = entity_kind(entity_type);
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                entity_type,
                i64::from(request.filter.downloaded),
                i64::from(request.filter.hires),
                request.filter.label.as_deref(),
                request.filter.artist_id.as_deref(),
                Quality::HiResLossless.as_str()
            ],
            |row| {
                let image_id = crate::cover_image_id(row.get(8)?);
                let duration_ms = row.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64);
                let quality = row
                    .get::<_, Option<String>>(10)?
                    .filter(|v| !v.trim().is_empty());
                let explicit = row.get::<_, Option<i64>>(11)?.map(|v| v != 0);
                let artist_id = row
                    .get::<_, Option<String>>(12)?
                    .filter(|v| !v.trim().is_empty());
                let album_id = row
                    .get::<_, Option<String>>(13)?
                    .filter(|v| !v.trim().is_empty());
                Ok(SearchRow {
                    entry: SearchEntry {
                        kind,
                        id: row.get(0)?,
                        title: row.get(1)?,
                        subtitle: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        popularity: 0.0,
                        image_id,
                        duration_ms,
                        quality,
                        explicit,
                        artist_id,
                        album_id,
                    },
                    created_ms: row.get(3)?,
                    synced_at: row.get(4)?,
                    release_date: row.get(5)?,
                    label: row.get(6)?,
                    last_played: row.get(7)?,
                    arrangement: 0,
                    score: 0.0,
                })
            },
        )?;
        let mut found = Vec::new();
        for row in rows {
            let mut row = row?;
            row.score = row.entry.score(&request.query);
            if row.score <= 0.0 {
                continue;
            }
            row.arrangement = arrangement_key(request.seed, entity_type, &row.entry.id);
            found.push(row);
        }
        found.sort_by(|left, right| compare_rows(left, right, request));
        Ok(found.into_iter().map(|row| row.entry).collect())
    }
}

struct SearchRow {
    entry: SearchEntry,
    created_ms: i64,
    synced_at: i64,
    release_date: String,
    label: String,
    last_played: Option<i64>,
    arrangement: u64,
    score: f64,
}

fn search_sql(entity_type: &str) -> String {
    let downloads = match entity_type {
        "album" => {
            "EXISTS (SELECT 1 FROM favorites t JOIN downloads d ON d.track_id = t.entity_id
                     WHERE t.entity_type = 'track' AND t.album_id = f.entity_id)"
        }
        "artist" => {
            "EXISTS (SELECT 1 FROM favorites t JOIN downloads d ON d.track_id = t.entity_id
                     WHERE t.entity_type = 'track' AND t.artist_id = f.entity_id)"
        }
        "playlist" => "0",
        _ => "EXISTS (SELECT 1 FROM downloads d WHERE d.track_id = f.entity_id)",
    };
    format!(
        "SELECT f.entity_id, f.title, f.subtitle, f.created_ms, f.synced_at,
                COALESCE(f.release_date, ''), COALESCE(f.label, ''),
                CASE WHEN f.entity_type = 'track'
                     THEN (SELECT MAX(h.played_at) FROM play_history h
                           WHERE h.track_id = f.entity_id)
                END,
                f.cover_path, f.duration_ms, f.audio_quality, f.explicit,
                f.artist_id, f.album_id
         FROM favorites f
         WHERE f.entity_type = ?1
           AND (?2 = 0 OR {downloads})
           AND (?3 = 0 OR f.audio_quality = ?6)
           AND (?4 IS NULL OR f.label = ?4)
           AND (?5 IS NULL OR f.artist_id = ?5
                OR (f.entity_type = 'artist' AND f.entity_id = ?5))"
    )
}

fn wants_type(request: &SearchRequest, entity_type: &str) -> bool {
    if request.types.is_empty() {
        return true;
    }
    let plural = match entity_type {
        "album" => search_types::ALBUMS,
        "artist" => search_types::ARTISTS,
        "playlist" => search_types::PLAYLISTS,
        _ => search_types::TRACKS,
    };
    request.types.iter().any(|value| value == plural)
}

fn entity_kind(entity_type: &str) -> EntityKind {
    match entity_type {
        "album" => EntityKind::Album,
        "artist" => EntityKind::Artist,
        "playlist" => EntityKind::Playlist,
        _ => EntityKind::Track,
    }
}

fn arrangement_key(seed: u64, entity_type: &str, id: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for value in [entity_type, id] {
        for byte in value.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn compare_rows(left: &SearchRow, right: &SearchRow, request: &SearchRequest) -> Ordering {
    let primary = match request.sort {
        SearchSort::Relevance => right.score.total_cmp(&left.score),
        SearchSort::Added => right.created_ms.cmp(&left.created_ms),
        SearchSort::Updated => right.synced_at.cmp(&left.synced_at),
        SearchSort::Alphabetical => Ordering::Equal,
        SearchSort::Release => compare_release(&left.release_date, &right.release_date),
        SearchSort::Artist => compare_text(display_artist(left), display_artist(right)),
        SearchSort::Label => compare_optional(&left.label, &right.label),
        SearchSort::Random => left.arrangement.cmp(&right.arrangement),
        SearchSort::Listen => compare_listen(left.last_played, right.last_played),
    };
    let ordering = primary
        .then_with(|| compare_text(&left.entry.title, &right.entry.title))
        .then_with(|| left.entry.id.cmp(&right.entry.id));
    if request.reverse {
        ordering.reverse()
    } else {
        ordering
    }
}

fn display_artist(row: &SearchRow) -> &str {
    if row.entry.subtitle.is_empty() {
        &row.entry.title
    } else {
        &row.entry.subtitle
    }
}

fn compare_text(left: &str, right: &str) -> Ordering {
    left.to_ascii_lowercase().cmp(&right.to_ascii_lowercase())
}

fn compare_optional(left: &str, right: &str) -> Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => compare_text(left, right),
    }
}

fn compare_release(left: &str, right: &str) -> Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => right.cmp(left),
    }
}

fn compare_listen(left: Option<i64>, right: Option<i64>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => right.cmp(&left),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use super::{SearchFilter, SearchRequest, SearchSort};
    use crate::{Library, QueryError};
    use rusqlite::params;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use talune_api::{EntityKind, SearchEntry};

    struct SearchSeed<'a> {
        kind: &'a str,
        id: &'a str,
        title: &'a str,
        subtitle: &'a str,
        artist_id: Option<&'a str>,
        album_id: Option<&'a str>,
        created: i64,
        synced: i64,
        release: Option<&'a str>,
        label: Option<&'a str>,
        quality: Option<&'a str>,
    }

    fn temp() -> Library {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let name = format!(
            "talune-search-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, AtomicOrdering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        Library::open(&path).unwrap()
    }

    fn seed_row(library: &Library, row: SearchSeed<'_>) {
        library
            .conn
            .execute(
                "INSERT INTO favorites
                   (entity_type, entity_id, title, subtitle, artist_id, album_id,
                    created_ms, release_date, label, audio_quality, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    row.kind,
                    row.id,
                    row.title,
                    row.subtitle,
                    row.artist_id,
                    row.album_id,
                    row.created,
                    row.release,
                    row.label,
                    row.quality,
                    row.synced
                ],
            )
            .unwrap();
    }

    fn search_library() -> Library {
        let library = temp();
        for row in [
            SearchSeed {
                kind: "track",
                id: "1",
                title: "Alpha",
                subtitle: "Zeta",
                artist_id: Some("20"),
                album_id: Some("10"),
                created: 1,
                synced: 40,
                release: Some("2020-01-01"),
                label: Some("Label A"),
                quality: Some("HI_RES_LOSSLESS"),
            },
            SearchSeed {
                kind: "track",
                id: "2",
                title: "Beta",
                subtitle: "Alfa",
                artist_id: Some("20"),
                album_id: Some("10"),
                created: 2,
                synced: 10,
                release: Some("2022-01-01"),
                label: Some("Label B"),
                quality: Some("LOSSLESS"),
            },
            SearchSeed {
                kind: "track",
                id: "3",
                title: "Gamma",
                subtitle: "Beta",
                artist_id: Some("30"),
                album_id: Some("11"),
                created: 3,
                synced: 30,
                release: Some("2021-01-01"),
                label: None,
                quality: Some("HIGH"),
            },
            SearchSeed {
                kind: "track",
                id: "4",
                title: "Björk Aria",
                subtitle: "Björk",
                artist_id: Some("30"),
                album_id: Some("11"),
                created: 4,
                synced: 20,
                release: None,
                label: None,
                quality: None,
            },
            SearchSeed {
                kind: "album",
                id: "10",
                title: "Record A",
                subtitle: "Zeta",
                artist_id: Some("20"),
                album_id: None,
                created: 5,
                synced: 5,
                release: Some("2020-01-01"),
                label: Some("Label A"),
                quality: Some("HI_RES_LOSSLESS"),
            },
            SearchSeed {
                kind: "album",
                id: "11",
                title: "Record B",
                subtitle: "Alfa",
                artist_id: Some("30"),
                album_id: None,
                created: 6,
                synced: 6,
                release: Some("2022-01-01"),
                label: Some("Label B"),
                quality: Some("LOSSLESS"),
            },
            SearchSeed {
                kind: "artist",
                id: "20",
                title: "Zeta",
                subtitle: "",
                artist_id: None,
                album_id: None,
                created: 7,
                synced: 7,
                release: None,
                label: Some("Label A"),
                quality: Some("HI_RES_LOSSLESS"),
            },
            SearchSeed {
                kind: "artist",
                id: "30",
                title: "Alfa",
                subtitle: "",
                artist_id: None,
                album_id: None,
                created: 8,
                synced: 8,
                release: None,
                label: Some("Label B"),
                quality: Some("LOSSLESS"),
            },
            SearchSeed {
                kind: "playlist",
                id: "p1",
                title: "Lista",
                subtitle: "",
                artist_id: None,
                album_id: None,
                created: 9,
                synced: 9,
                release: None,
                label: None,
                quality: None,
            },
        ] {
            seed_row(&library, row);
        }
        for (id, quality) in [("1", "HI_RES_LOSSLESS"), ("3", "HIGH")] {
            library
                .conn
                .execute(
                    "INSERT INTO downloads (track_id, path, quality, size_bytes, downloaded_at)
                     VALUES (?1, 'x.flac', ?2, 1, 1)",
                    params![id, quality],
                )
                .unwrap();
        }
        for (id, played) in [("1", 100), ("3", 300), ("4", 200)] {
            library
                .conn
                .execute(
                    "INSERT INTO play_history (track_id, played_at, completed, source)
                     VALUES (?1, ?2, 0, 'test')",
                    params![id, played],
                )
                .unwrap();
        }
        library
    }

    fn search_request(query: &str) -> SearchRequest {
        SearchRequest {
            query: query.into(),
            types: Vec::new(),
            sort: SearchSort::Relevance,
            reverse: false,
            seed: 7,
            filter: SearchFilter::default(),
            limit: 50,
        }
    }

    fn ids(entries: &[SearchEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.id.as_str()).collect()
    }

    fn track_titles(library: &Library, sort: SearchSort, reverse: bool) -> Vec<String> {
        let mut request = search_request("a");
        request.sort = sort;
        request.reverse = reverse;
        library
            .search(&request)
            .unwrap()
            .tracks
            .iter()
            .map(|entry| entry.title.clone())
            .collect()
    }

    #[test]
    fn search_matches_title_and_subtitle_ignoring_accents() {
        let library = search_library();
        let results = library.search(&search_request("bjork")).unwrap();
        assert_eq!(ids(&results.tracks), ["4"]);
        assert_eq!(results.top.unwrap().id, "4");

        let results = library.search(&search_request("zeta")).unwrap();
        assert_eq!(ids(&results.tracks), ["1"]);
        assert_eq!(ids(&results.albums), ["10"]);
        assert_eq!(ids(&results.artists), ["20"]);

        let results = library.search(&search_request("zzz")).unwrap();
        assert!(results.tracks.is_empty());
        assert!(results.top.is_none());
    }

    #[test]
    fn search_filters_by_download_quality_label_and_artist() {
        let library = search_library();
        let mut request = search_request("a");

        request.filter = SearchFilter {
            downloaded: true,
            ..SearchFilter::default()
        };
        let results = library.search(&request).unwrap();
        assert_eq!(ids(&results.tracks), ["1", "3"]);
        assert_eq!(results.total_tracks, 2);
        assert_eq!(ids(&results.albums), ["10", "11"]);
        assert_eq!(ids(&results.artists), ["30", "20"]);
        assert!(results.playlists.is_empty());
        assert_eq!(results.total_playlists, 0);

        request.filter = SearchFilter {
            hires: true,
            ..SearchFilter::default()
        };
        let results = library.search(&request).unwrap();
        assert_eq!(ids(&results.tracks), ["1"]);
        assert_eq!(ids(&results.albums), ["10"]);
        assert_eq!(ids(&results.artists), ["20"]);

        request.filter = SearchFilter {
            label: Some("Label B".into()),
            ..SearchFilter::default()
        };
        let results = library.search(&request).unwrap();
        assert_eq!(ids(&results.tracks), ["2"]);
        assert_eq!(ids(&results.albums), ["11"]);
        assert_eq!(ids(&results.artists), ["30"]);

        request.filter = SearchFilter {
            artist_id: Some("20".into()),
            ..SearchFilter::default()
        };
        let results = library.search(&request).unwrap();
        assert_eq!(ids(&results.tracks), ["1", "2"]);
        assert_eq!(ids(&results.albums), ["10"]);
        assert_eq!(ids(&results.artists), ["20"]);
    }

    #[test]
    fn search_sorts_tracks_by_every_local_key() {
        let library = search_library();
        assert_eq!(
            track_titles(&library, SearchSort::Relevance, false),
            ["Alpha", "Beta", "Björk Aria", "Gamma"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Added, false),
            ["Björk Aria", "Gamma", "Beta", "Alpha"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Updated, false),
            ["Alpha", "Gamma", "Björk Aria", "Beta"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Alphabetical, false),
            ["Alpha", "Beta", "Björk Aria", "Gamma"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Release, false),
            ["Beta", "Gamma", "Alpha", "Björk Aria"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Artist, false),
            ["Beta", "Gamma", "Björk Aria", "Alpha"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Label, false),
            ["Alpha", "Beta", "Björk Aria", "Gamma"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Listen, false),
            ["Gamma", "Björk Aria", "Alpha", "Beta"]
        );
        let random = track_titles(&library, SearchSort::Random, false);
        assert_eq!(random.len(), 4);
        assert_eq!(random, track_titles(&library, SearchSort::Random, false));
        let mut sorted = random;
        sorted.sort();
        assert_eq!(sorted, ["Alpha", "Beta", "Björk Aria", "Gamma"]);
    }

    #[test]
    fn search_reverse_flips_the_whole_order() {
        let library = search_library();
        assert_eq!(
            track_titles(&library, SearchSort::Alphabetical, true),
            ["Gamma", "Björk Aria", "Beta", "Alpha"]
        );
        assert_eq!(
            track_titles(&library, SearchSort::Added, true),
            ["Alpha", "Beta", "Gamma", "Björk Aria"]
        );
    }

    #[test]
    fn search_limits_each_section_and_keeps_the_total() {
        let library = search_library();
        let mut request = search_request("a");
        request.limit = 2;
        let results = library.search(&request).unwrap();
        assert_eq!(results.tracks.len(), 2);
        assert_eq!(results.total_tracks, 4);
        assert_eq!(results.albums.len(), 2);
        assert_eq!(results.total_albums, 2);
        assert_eq!(results.playlists.len(), 1);
    }

    #[test]
    fn search_types_restrict_the_sections() {
        let library = search_library();
        let mut request = search_request("a");
        request.types = vec!["tracks".into(), "playlists".into()];
        let results = library.search(&request).unwrap();
        assert_eq!(results.tracks.len(), 4);
        assert!(results.albums.is_empty());
        assert_eq!(results.total_albums, 0);
        assert!(results.artists.is_empty());
        assert_eq!(results.total_artists, 0);
        assert_eq!(results.playlists.len(), 1);
        assert_eq!(results.top.unwrap().kind, EntityKind::Track);

        request.types = vec!["favorites".into()];
        let results = library.search(&request).unwrap();
        assert!(results.tracks.is_empty());
        assert_eq!(results.total_tracks, 0);

        request.types = vec!["future".into()];
        let results = library.search(&request).unwrap();
        assert!(results.tracks.is_empty());
        assert_eq!(results.total_tracks, 0);
        assert!(results.top.is_none());
    }

    #[test]
    fn search_with_empty_query_or_empty_library_returns_nothing() {
        let library = search_library();
        let results = library.search(&search_request("")).unwrap();
        assert!(results.tracks.is_empty());
        assert!(results.albums.is_empty());
        assert!(results.artists.is_empty());
        assert!(results.playlists.is_empty());
        assert!(results.top.is_none());

        let empty = temp();
        let results = empty.search(&search_request("a")).unwrap();
        assert!(results.tracks.is_empty());
        assert_eq!(results.total_tracks, 0);
        assert!(results.top.is_none());
    }

    #[test]
    fn search_rejects_invalid_limit_and_parses_every_sort() {
        let library = search_library();
        let mut request = search_request("a");
        request.limit = 0;
        assert!(matches!(
            library.search(&request),
            Err(QueryError::InvalidLimit(0))
        ));
        request.limit = 101;
        assert!(matches!(
            library.search(&request),
            Err(QueryError::InvalidLimit(101))
        ));
        assert_eq!(SearchSort::parse(None), SearchSort::Relevance);
        assert_eq!(SearchSort::parse(Some("listen")), SearchSort::Listen);
        assert_eq!(SearchSort::parse(Some("downloads")), SearchSort::Relevance);
    }

    #[test]
    fn search_returns_the_cover_in_the_contract_shape() {
        let library = search_library();
        library
            .conn
            .execute(
                "UPDATE favorites SET cover_path = 'aa-bb-cc' WHERE entity_id = '4'",
                [],
            )
            .unwrap();
        library
            .conn
            .execute(
                "UPDATE favorites SET cover_path = 'https://evil.example/x.jpg' WHERE entity_id = '1'",
                [],
            )
            .unwrap();
        library
            .conn
            .execute(
                "UPDATE favorites SET cover_path = 't:00112233445566778899aabbccddeeff' WHERE entity_id = '3'",
                [],
            )
            .unwrap();
        let results = library.search(&search_request("bjork aria")).unwrap();
        assert_eq!(results.tracks[0].image_id.as_deref(), Some("aa/bb/cc"));
        let results = library.search(&search_request("zeta")).unwrap();
        assert_eq!(results.tracks[0].image_id, None);
        let results = library.search(&search_request("gamma")).unwrap();
        assert_eq!(
            results.tracks[0].image_id.as_deref(),
            Some("t:00112233445566778899aabbccddeeff")
        );
    }
}
