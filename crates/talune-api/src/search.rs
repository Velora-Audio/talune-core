use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityKind {
    Track,
    Album,
    Artist,
    Playlist,
}

impl EntityKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Album => "album",
            Self::Artist => "artist",
            Self::Playlist => "playlist",
        }
    }

    fn weight(self) -> f64 {
        match self {
            Self::Artist => 8.0,
            Self::Album => 4.0,
            Self::Track => 2.0,
            Self::Playlist => 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchEntry {
    pub kind: EntityKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub popularity: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
}

impl SearchEntry {
    pub fn score(&self, query: &str) -> f64 {
        let query = normalize(query);
        if query.is_empty() {
            return 0.0;
        }
        let mut base = match_class(&query, &normalize(&self.title));
        for part in self.subtitle.split('—') {
            base = base.max(match_class(&query, &normalize(part)));
        }
        if base == 0.0 {
            return 0.0;
        }
        base + self.popularity.clamp(0.0, 100.0) * 0.5 + self.kind.weight()
    }
}

const EXACT: f64 = 100_000.0;
const PREFIX: f64 = 10_000.0;
const WORDS: f64 = 1_000.0;
const SUBSTRING: f64 = 100.0;

fn match_class(query: &str, name: &str) -> f64 {
    if query.is_empty() || name.is_empty() {
        return 0.0;
    }
    if name == query {
        return EXACT;
    }
    if query.chars().count() >= 2 && name.starts_with(query) {
        return PREFIX;
    }
    let name_tokens: Vec<&str> = name.split_whitespace().collect();
    if query
        .split_whitespace()
        .all(|token| name_tokens.contains(&token))
    {
        return WORDS;
    }
    if name.contains(query) {
        return SUBSTRING;
    }
    0.0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchResults {
    pub tracks: Vec<SearchEntry>,
    pub albums: Vec<SearchEntry>,
    pub artists: Vec<SearchEntry>,
    pub playlists: Vec<SearchEntry>,
    pub top: Option<SearchEntry>,
    pub total_tracks: u64,
    pub total_albums: u64,
    pub total_artists: u64,
    pub total_playlists: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<talune_protocol::payloads::ImageTemplate>,
}

impl SearchResults {
    pub fn from_entries(
        query: &str,
        limit: u32,
        mut tracks: Vec<SearchEntry>,
        mut albums: Vec<SearchEntry>,
        mut artists: Vec<SearchEntry>,
        mut playlists: Vec<SearchEntry>,
    ) -> Self {
        let top = pick_top(query, &tracks, &albums, &artists, &playlists);
        let total_tracks = tracks.len() as u64;
        let total_albums = albums.len() as u64;
        let total_artists = artists.len() as u64;
        let total_playlists = playlists.len() as u64;
        let take = limit as usize;
        tracks.truncate(take);
        albums.truncate(take);
        artists.truncate(take);
        playlists.truncate(take);
        Self {
            tracks,
            albums,
            artists,
            playlists,
            top,
            total_tracks,
            total_albums,
            total_artists,
            total_playlists,
            images: Some(search_image_template()),
        }
    }

    pub fn retain_types(&mut self, query: &str, types: &[String]) {
        let wanted = |name: &str| types.is_empty() || types.iter().any(|value| value == name);
        if !wanted(talune_protocol::search_types::TRACKS) {
            self.tracks.clear();
            self.total_tracks = 0;
        }
        if !wanted(talune_protocol::search_types::ALBUMS) {
            self.albums.clear();
            self.total_albums = 0;
        }
        if !wanted(talune_protocol::search_types::ARTISTS) {
            self.artists.clear();
            self.total_artists = 0;
        }
        if !wanted(talune_protocol::search_types::PLAYLISTS) {
            self.playlists.clear();
            self.total_playlists = 0;
        }
        self.top = pick_top(
            query,
            &self.tracks,
            &self.albums,
            &self.artists,
            &self.playlists,
        );
    }

    pub fn correction(&self, query: &str) -> Option<String> {
        let query = normalize(query);
        if query.is_empty() {
            return None;
        }
        let mut best: Option<(f64, String)> = None;
        for entry in self
            .tracks
            .iter()
            .chain(&self.albums)
            .chain(&self.artists)
            .chain(&self.playlists)
        {
            let candidate = if entry.kind == EntityKind::Artist {
                entry.title.clone()
            } else {
                entry
                    .subtitle
                    .split(" — ")
                    .next()
                    .filter(|value| !value.is_empty())
                    .unwrap_or(&entry.title)
                    .to_string()
            };
            let candidate_normalized = normalize(&candidate);
            if candidate_normalized.is_empty() {
                continue;
            }
            let distance = levenshtein(&query, &candidate_normalized) as f64;
            let length = query
                .chars()
                .count()
                .max(candidate_normalized.chars().count()) as f64;
            let ratio = distance / length;
            if ratio <= 0.35
                && best
                    .as_ref()
                    .map(|(value, _)| ratio < *value)
                    .unwrap_or(true)
            {
                best = Some((ratio, candidate));
            }
        }
        best.map(|(_, value)| value)
    }

    pub fn from_value(query: &str, value: &Value) -> Self {
        let tracks = section(value, "tracks", EntityKind::Track, track_entry);
        let albums = section(value, "albums", EntityKind::Album, album_entry);
        let artists = section(value, "artists", EntityKind::Artist, artist_entry);
        let playlists = section(value, "playlists", EntityKind::Playlist, playlist_entry);
        let top = pick_top(query, &tracks, &albums, &artists, &playlists);

        Self {
            total_tracks: total(value, "tracks"),
            total_albums: total(value, "albums"),
            total_artists: total(value, "artists"),
            total_playlists: total(value, "playlists"),
            tracks,
            albums,
            artists,
            playlists,
            top,
            images: Some(search_image_template()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Suggestion {
    pub kind: EntityKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
}

impl Suggestion {
    pub fn from_value(value: &Value) -> Vec<Self> {
        value
            .get("items")
            .and_then(|items| items.as_array())
            .map(|items| items.iter().filter_map(parse_suggestion).collect())
            .unwrap_or_default()
    }
}

fn parse_suggestion(value: &Value) -> Option<Suggestion> {
    let kind = match value.get("type")?.as_str()? {
        "ARTIST" => EntityKind::Artist,
        "ALBUM" => EntityKind::Album,
        "TRACK" => EntityKind::Track,
        "PLAYLIST" => EntityKind::Playlist,
        _ => return None,
    };
    let item = value.get("item")?;
    let title = item
        .get("title")
        .or_else(|| item.get("name"))?
        .as_str()?
        .to_string();
    let id = item
        .get("uuid")
        .and_then(|uuid| uuid.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| id_of(item));
    Some(Suggestion {
        kind,
        id,
        title,
        subtitle: artist_name(item),
    })
}

fn pick_top(
    query: &str,
    tracks: &[SearchEntry],
    albums: &[SearchEntry],
    artists: &[SearchEntry],
    playlists: &[SearchEntry],
) -> Option<SearchEntry> {
    tracks
        .iter()
        .chain(albums)
        .chain(artists)
        .chain(playlists)
        .map(|entry| (entry.score(query), entry))
        .filter(|(score, _)| *score >= 100.0)
        .max_by(|(left, _), (right, _)| left.total_cmp(right))
        .map(|(_, entry)| entry.clone())
}

fn section(
    value: &Value,
    name: &str,
    kind: EntityKind,
    build: fn(&Value, EntityKind) -> SearchEntry,
) -> Vec<SearchEntry> {
    value
        .get(name)
        .and_then(|section| section.get("items"))
        .and_then(|items| items.as_array())
        .map(|items| items.iter().map(|item| build(item, kind)).collect())
        .unwrap_or_default()
}

fn total(value: &Value, name: &str) -> u64 {
    value
        .get(name)
        .and_then(|section| section.get("totalNumberOfItems"))
        .and_then(|total| total.as_u64())
        .unwrap_or(0)
}

fn search_image_template() -> talune_protocol::payloads::ImageTemplate {
    talune_protocol::payloads::ImageTemplate {
        url: "https://resources.tidal.com/images/{id}/{size}x{size}.jpg".to_string(),
        sizes: vec![80, 160, 320, 480, 640, 750, 1080, 1280],
    }
}

fn clean_image_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return None;
    }
    Some(trimmed.replace('-', "/"))
}

fn field_image_id(item: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(id) = item
            .get(*key)
            .and_then(Value::as_str)
            .and_then(clean_image_id)
        {
            return Some(id);
        }
    }
    None
}

fn entry_quality(item: &Value) -> Option<String> {
    if let Some(max) = item
        .get("mediaMetadata")
        .and_then(|meta| meta.get("tags"))
        .and_then(Value::as_array)
        .and_then(|tags| {
            tags.iter()
                .filter_map(Value::as_str)
                .filter_map(crate::parse_quality)
                .max()
        })
    {
        return Some(max.as_str().to_string());
    }
    item.get("audioQuality")
        .and_then(Value::as_str)
        .and_then(crate::parse_quality)
        .map(|q| q.as_str().to_string())
}

fn entry_artist_id(item: &Value) -> Option<String> {
    item.get("artist")
        .map(id_of)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            item.get("artists")
                .and_then(Value::as_array)
                .and_then(|artists| artists.first())
                .map(id_of)
                .filter(|id| !id.is_empty())
        })
}

fn track_entry(item: &Value, kind: EntityKind) -> SearchEntry {
    let artist = artist_name(item);
    let album = item
        .get("album")
        .and_then(|album| album.get("title"))
        .and_then(|title| title.as_str())
        .unwrap_or("");
    let subtitle = match (artist.is_empty(), album.is_empty()) {
        (false, false) => format!("{artist} — {album}"),
        (false, true) => artist,
        (true, false) => album.to_string(),
        (true, true) => String::new(),
    };
    let image_id = field_image_id(item, &["cover"]).or_else(|| {
        item.get("album")
            .and_then(|alb| field_image_id(alb, &["cover"]))
    });
    let album_id = item.get("album").map(id_of).filter(|id| !id.is_empty());
    SearchEntry {
        kind,
        id: id_of(item),
        title: text(item, "title"),
        subtitle,
        popularity: popularity(item),
        image_id,
        duration_ms: item
            .get("duration")
            .and_then(Value::as_u64)
            .map(|seconds| seconds * 1000),
        quality: entry_quality(item),
        explicit: item.get("explicit").and_then(Value::as_bool),
        artist_id: entry_artist_id(item),
        album_id,
    }
}

fn album_entry(item: &Value, kind: EntityKind) -> SearchEntry {
    SearchEntry {
        kind,
        id: id_of(item),
        title: text(item, "title"),
        subtitle: artist_name(item),
        popularity: popularity(item),
        image_id: field_image_id(item, &["cover"]),
        duration_ms: item
            .get("duration")
            .and_then(Value::as_u64)
            .map(|seconds| seconds * 1000),
        quality: entry_quality(item),
        explicit: item.get("explicit").and_then(Value::as_bool),
        artist_id: entry_artist_id(item),
        album_id: None,
    }
}

fn artist_name(item: &Value) -> String {
    item.get("artist")
        .and_then(|artist| artist.get("name"))
        .and_then(|name| name.as_str())
        .map(str::to_string)
        .or_else(|| {
            item.get("artists")
                .and_then(|artists| artists.as_array())
                .and_then(|artists| artists.first())
                .and_then(|artist| artist.get("name"))
                .and_then(|name| name.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

fn artist_entry(item: &Value, kind: EntityKind) -> SearchEntry {
    SearchEntry {
        kind,
        id: id_of(item),
        title: text(item, "name"),
        subtitle: "artist".to_string(),
        popularity: popularity(item),
        image_id: field_image_id(item, &["picture", "selectedAlbumCoverFallback"]),
        duration_ms: None,
        quality: None,
        explicit: None,
        artist_id: None,
        album_id: None,
    }
}

fn playlist_entry(item: &Value, kind: EntityKind) -> SearchEntry {
    let id = item
        .get("uuid")
        .and_then(|uuid| uuid.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| id_of(item));
    let subtitle = crate::catalog::playlist_owner(item).unwrap_or_default();
    SearchEntry {
        kind,
        id,
        title: text(item, "title"),
        subtitle,
        popularity: popularity(item),
        image_id: field_image_id(item, &["squareImage", "imageId", "cover"]),
        duration_ms: item
            .get("duration")
            .and_then(Value::as_u64)
            .map(|seconds| seconds * 1000),
        quality: None,
        explicit: item.get("explicit").and_then(Value::as_bool),
        artist_id: None,
        album_id: None,
    }
}

fn id_of(item: &Value) -> String {
    item.get("id")
        .map(|id| match id {
            Value::String(value) => value.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn text(item: &Value, field: &str) -> String {
    item.get(field)
        .and_then(|value| value.as_str())
        .unwrap_or("?")
        .to_string()
}

fn popularity(item: &Value) -> f64 {
    item.get("popularity")
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0)
}

fn levenshtein(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (row, left_char) in left.iter().enumerate() {
        let mut current = vec![row + 1; right.len() + 1];
        for (column, right_char) in right.iter().enumerate() {
            let cost = usize::from(left_char != right_char);
            current[column + 1] = (previous[column + 1] + 1)
                .min(current[column] + 1)
                .min(previous[column] + cost);
        }
        previous = current;
    }
    previous[right.len()]
}

fn normalize(value: &str) -> String {
    let folded: String = value
        .nfkd()
        .filter(|character| !is_combining_mark(*character))
        .collect();
    let mut cleaned = String::with_capacity(folded.len());
    for character in folded.chars() {
        if character.is_alphanumeric() {
            cleaned.extend(character.to_lowercase());
        } else if !cleaned.ends_with(' ') {
            cleaned.push(' ');
        }
    }
    let cleaned = cleaned.trim();
    cleaned.strip_prefix("the ").unwrap_or(cleaned).to_string()
}

#[cfg(test)]
mod tests {
    use super::{EntityKind, SearchResults};
    use serde_json::json;

    fn payload() -> serde_json::Value {
        json!({
            "tracks": {
                "totalNumberOfItems": 2,
                "items": [
                    {"id": 11343638, "title": "Like a Rolling Stone", "popularity": 80,
                     "artist": {"name": "Bob Dylan"}, "album": {"title": "Highway 61 Revisited"}},
                    {"id": 16807176, "title": "Blowin' in the Wind", "popularity": 75,
                     "artist": {"name": "Bob Dylan"}, "album": {"title": "The Freewheelin' Bob Dylan"}}
                ]
            },
            "albums": {
                "totalNumberOfItems": 1,
                "items": [{"id": 14219094, "title": "Blood On The Tracks", "popularity": 70,
                           "artist": {"name": "Bob Dylan"}}]
            },
            "artists": {
                "totalNumberOfItems": 1,
                "items": [{"id": 80, "name": "Bob Dylan", "popularity": 88}]
            },
            "playlists": {"totalNumberOfItems": 0, "items": []}
        })
    }

    #[test]
    fn artist_wins_for_exact_name() {
        let results = SearchResults::from_value("bob dylan", &payload());
        let top = results.top.unwrap();
        assert_eq!(top.kind, EntityKind::Artist);
        assert_eq!(top.id, "80");
    }

    #[test]
    fn track_wins_for_song_query() {
        let results = SearchResults::from_value("like a rolling stone", &payload());
        let top = results.top.unwrap();
        assert_eq!(top.kind, EntityKind::Track);
        assert_eq!(top.id, "11343638");
    }

    #[test]
    fn ignores_accents() {
        let value = json!({
            "artists": {"items": [{"id": 1, "name": "Björk", "popularity": 90}]}
        });
        let results = SearchResults::from_value("bjork", &value);
        assert_eq!(results.top.unwrap().id, "1");
    }

    #[test]
    fn no_top_for_unrelated_query() {
        let results = SearchResults::from_value("zzzz", &payload());
        assert!(results.top.is_none());
    }

    #[test]
    fn corrects_typo_from_results() {
        let results = SearchResults::from_value("bob dlyan", &payload());
        assert_eq!(
            results.correction("bob dlyan").as_deref(),
            Some("Bob Dylan")
        );
    }

    #[test]
    fn exact_short_name_beats_popular_prefix() {
        let value = json!({
            "artists": {"items": [
                {"id": 1, "name": "Earth, Wind & Fire", "popularity": 100},
                {"id": 2, "name": "Ear", "popularity": 0}
            ]}
        });
        let results = SearchResults::from_value("ear", &value);
        assert_eq!(results.top.unwrap().id, "2");
    }

    #[test]
    fn parses_autocomplete_items() {
        let value = json!({
            "items": [
                {"type": "ARTIST", "item": {"id": 80, "name": "Bob Dylan"}},
                {"type": "TRACK", "item": {"id": 11343638, "title": "Like a Rolling Stone",
                                            "artist": {"name": "Bob Dylan"}}},
                {"type": "UNKNOWN", "item": {"id": 1, "title": "x"}}
            ]
        });
        let suggestions = super::Suggestion::from_value(&value);
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0].kind, EntityKind::Artist);
        assert_eq!(suggestions[1].subtitle, "Bob Dylan");
    }

    fn entry(kind: EntityKind, id: &str, title: &str) -> super::SearchEntry {
        super::SearchEntry {
            kind,
            id: id.into(),
            title: title.into(),
            subtitle: String::new(),
            popularity: 0.0,
            image_id: None,
            duration_ms: None,
            quality: None,
            explicit: None,
            artist_id: None,
            album_id: None,
        }
    }

    #[test]
    fn from_entries_keeps_totals_before_the_limit() {
        let results = SearchResults::from_entries(
            "faixa",
            1,
            vec![
                entry(EntityKind::Track, "1", "Faixa Um"),
                entry(EntityKind::Track, "2", "Faixa Dois"),
            ],
            vec![entry(EntityKind::Album, "10", "Faixa Album")],
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(results.tracks.len(), 1);
        assert_eq!(results.total_tracks, 2);
        assert_eq!(results.albums.len(), 1);
        assert_eq!(results.total_albums, 1);
        let top = results.top.unwrap();
        assert_eq!(top.kind, EntityKind::Album);
        assert_eq!(top.id, "10");
    }

    #[test]
    fn from_entries_without_match_has_no_top() {
        let results = SearchResults::from_entries(
            "zzzz",
            10,
            vec![entry(EntityKind::Track, "1", "Faixa")],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        assert!(results.top.is_none());
        assert_eq!(results.total_tracks, 1);
    }

    #[test]
    fn retain_types_drops_sections_and_recomputes_top() {
        let mut results = SearchResults::from_entries(
            "alfa",
            10,
            vec![entry(EntityKind::Track, "1", "Alfa")],
            Vec::new(),
            vec![entry(EntityKind::Artist, "2", "Alfa")],
            vec![entry(EntityKind::Playlist, "p", "Alfa")],
        );
        assert_eq!(results.top.as_ref().unwrap().kind, EntityKind::Artist);
        results.retain_types("alfa", &["tracks".to_string()]);
        assert_eq!(results.tracks.len(), 1);
        assert_eq!(results.total_tracks, 1);
        assert!(results.albums.is_empty());
        assert!(results.artists.is_empty());
        assert_eq!(results.total_artists, 0);
        assert!(results.playlists.is_empty());
        assert_eq!(results.total_playlists, 0);
        assert_eq!(results.top.as_ref().unwrap().kind, EntityKind::Track);
    }

    #[test]
    fn retain_types_without_types_keeps_every_section() {
        let mut results = SearchResults::from_entries(
            "alfa",
            10,
            vec![entry(EntityKind::Track, "1", "Alfa")],
            vec![entry(EntityKind::Album, "2", "Alfa")],
            vec![entry(EntityKind::Artist, "3", "Alfa")],
            vec![entry(EntityKind::Playlist, "4", "Alfa")],
        );
        results.retain_types("alfa", &[]);
        assert_eq!(results.total_tracks, 1);
        assert_eq!(results.total_albums, 1);
        assert_eq!(results.total_artists, 1);
        assert_eq!(results.total_playlists, 1);
        assert_eq!(results.top.unwrap().kind, EntityKind::Artist);
    }

    #[test]
    fn user_playlist_without_creator_name_has_empty_subtitle() {
        let value = json!({
            "playlists": {"totalNumberOfItems": 1, "items": [
                {"uuid": "u1", "title": "Minha", "type": "USER",
                 "creator": {"id": 12345}, "duration": 100}
            ]}
        });
        let results = SearchResults::from_value("minha", &value);
        assert_eq!(results.playlists.len(), 1);
        assert_eq!(results.playlists[0].subtitle, "");
    }

    #[test]
    fn editorial_playlist_without_creator_name_is_tidal() {
        let value = json!({
            "playlists": {"totalNumberOfItems": 1, "items": [
                {"uuid": "e1", "title": "Pop", "type": "EDITORIAL",
                 "creator": {"id": 0}, "duration": 100}
            ]}
        });
        let results = SearchResults::from_value("pop", &value);
        assert_eq!(results.playlists.len(), 1);
        assert_eq!(results.playlists[0].subtitle, "TIDAL");
    }

    #[test]
    fn artist_playlist_uses_promoted_artist_name() {
        let value = json!({
            "playlists": {"totalNumberOfItems": 1, "items": [
                {"uuid": "a1", "title": "Essenciais", "type": "ARTIST",
                 "creator": {"id": 0},
                 "promotedArtists": [{"id": 8847, "name": "Daft Punk"}],
                 "duration": 100}
            ]}
        });
        let results = SearchResults::from_value("essenciais", &value);
        assert_eq!(results.playlists.len(), 1);
        assert_eq!(results.playlists[0].subtitle, "Daft Punk");
    }
}
