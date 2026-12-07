use std::path::Path;

use talune_library::{Filter, Library};
use talune_protocol::payloads::{CatalogDetailParams, CatalogPage, QueueShuffleScope, QueueSource};
use talune_protocol::{
    error_codes, item_types, queue_scope_kinds, queue_source_kinds, section_kinds, ProtocolError,
};

use super::catalog::{failure, CatalogApi};

const PAGE_SIZE: u32 = 100;
const TRACK_LIMIT: u64 = 20_000;

#[derive(Debug, Clone)]
pub struct ResolvedScope {
    pub tracks: Vec<i64>,
    pub source: QueueSource,
    pub scope: QueueShuffleScope,
}

pub async fn resolve<C: CatalogApi + ?Sized>(
    catalog: Option<&C>,
    library_path: Option<&Path>,
    scope: &QueueShuffleScope,
    order_seed: u32,
) -> Result<ResolvedScope, ProtocolError> {
    if !scope.is_valid() {
        return Err(invalid("scope inválido"));
    }
    match scope.kind.as_str() {
        queue_scope_kinds::TRACKS | queue_scope_kinds::FAVORITES => {
            let tracks = collection_tracks(library_path)?;
            Ok(ResolvedScope {
                tracks,
                source: QueueSource {
                    kind: queue_source_kinds::LIBRARY.into(),
                    title: "Músicas".to_string(),
                    item_type: None,
                    item_id: None,
                },
                scope: scope.clone(),
            })
        }
        queue_scope_kinds::ALBUMS | queue_scope_kinds::ARTISTS | queue_scope_kinds::PLAYLISTS => {
            resolve_container(catalog, library_path, scope, order_seed).await
        }
        _ => Err(invalid("scope inválido")),
    }
}

async fn resolve_container<C: CatalogApi + ?Sized>(
    catalog: Option<&C>,
    library_path: Option<&Path>,
    scope: &QueueShuffleScope,
    order_seed: u32,
) -> Result<ResolvedScope, ProtocolError> {
    let kind = scope.kind.as_str();
    let base = container_base(kind, library_path)?;
    let (chosen, title) = match scope.container {
        Some(wanted) => base
            .into_iter()
            .find(|(id, _)| *id == wanted.to_string())
            .ok_or_else(|| not_found("item do escopo inexistente"))?,
        None => {
            if base.is_empty() {
                return Err(not_found("item do escopo inexistente"));
            }
            let seed = scope.seed.unwrap_or(order_seed);
            let index = choose(base.len(), seed, kind);
            base.into_iter()
                .nth(index)
                .expect("base do escopo não vazia")
        }
    };
    let (tracks, title) = container_tracks(catalog, library_path, kind, &chosen, title).await?;
    Ok(ResolvedScope {
        tracks,
        source: QueueSource {
            kind: source_kind(kind).to_string(),
            title,
            item_type: Some(item_type(kind).to_string()),
            item_id: Some(chosen),
        },
        scope: scope.clone(),
    })
}

fn container_base(
    kind: &str,
    library_path: Option<&Path>,
) -> Result<Vec<(String, String)>, ProtocolError> {
    let Some(path) = library_path else {
        return Ok(Vec::new());
    };
    let library = Library::open(path).map_err(|_| internal("biblioteca indisponível"))?;
    let filter = Filter::default();
    let base = match kind {
        queue_scope_kinds::ALBUMS => library
            .albums(&filter)
            .map_err(|_| internal("biblioteca indisponível"))?
            .into_iter()
            .map(|(id, title)| (id.to_string(), title))
            .collect(),
        queue_scope_kinds::ARTISTS => library
            .artists(&filter)
            .map_err(|_| internal("biblioteca indisponível"))?
            .into_iter()
            .map(|(id, title)| (id.to_string(), title))
            .collect(),
        _ => library
            .playlists()
            .map_err(|_| internal("biblioteca indisponível"))?,
    };
    Ok(base)
}

async fn container_tracks<C: CatalogApi + ?Sized>(
    catalog: Option<&C>,
    library_path: Option<&Path>,
    kind: &str,
    chosen: &str,
    title: String,
) -> Result<(Vec<i64>, String), ProtocolError> {
    if kind == queue_scope_kinds::PLAYLISTS {
        return playlist_tracks(catalog, chosen, title).await;
    }
    if kind == queue_scope_kinds::ALBUMS {
        match catalog_tracks(catalog, kind, chosen, Some(title.clone())).await {
            Ok(Some(tracks)) => return Ok(tracks),
            Ok(None) => {}
            Err(error) if error.code == error_codes::NOT_FOUND => {}
            Err(error) => return Err(error),
        }
    }
    if let Some(tracks) = local_tracks(library_path, kind, chosen)? {
        return Ok((tracks, title));
    }
    if kind == queue_scope_kinds::ARTISTS {
        if let Some(tracks) = catalog_tracks(catalog, kind, chosen, Some(title)).await? {
            return Ok(tracks);
        }
    }
    Err(not_found("item do escopo inexistente"))
}

fn local_tracks(
    library_path: Option<&Path>,
    kind: &str,
    chosen: &str,
) -> Result<Option<Vec<i64>>, ProtocolError> {
    let filter = Filter::default();
    let tracks = match (library_path, kind) {
        (Some(path), queue_scope_kinds::ALBUMS) => chosen.parse::<i64>().ok().and_then(|id| {
            Library::open(path)
                .ok()
                .and_then(|library| library.album_track_ids(id, &filter).ok())
        }),
        (Some(path), queue_scope_kinds::ARTISTS) => chosen.parse::<i64>().ok().and_then(|id| {
            Library::open(path)
                .ok()
                .and_then(|library| library.artist_track_ids(id, &filter).ok())
        }),
        _ => None,
    };
    Ok(tracks.filter(|tracks| !tracks.is_empty()).map(dedupe))
}

async fn playlist_tracks<C: CatalogApi + ?Sized>(
    catalog: Option<&C>,
    chosen: &str,
    title: String,
) -> Result<(Vec<i64>, String), ProtocolError> {
    let Some(api) = catalog else {
        return Err(unauthorized("sessão necessária"));
    };
    let page = api.playlist(&detail(chosen)).await.map_err(failure)?;
    let tracks = dedupe(page_tracks(&page, false));
    if tracks.is_empty() {
        return Err(not_found("item do escopo inexistente"));
    }
    let title = page_title(&page).unwrap_or(title);
    Ok((tracks, title))
}

async fn catalog_tracks<C: CatalogApi + ?Sized>(
    catalog: Option<&C>,
    kind: &str,
    chosen: &str,
    title: Option<String>,
) -> Result<Option<(Vec<i64>, String)>, ProtocolError> {
    let Some(api) = catalog else {
        return Ok(None);
    };
    let page = match kind {
        queue_scope_kinds::ALBUMS => api.album(&detail(chosen)).await,
        _ => api.artist(&detail(chosen)).await,
    }
    .map_err(failure)?;
    let top_only = kind == queue_scope_kinds::ARTISTS;
    let tracks = dedupe(page_tracks(&page, top_only));
    if tracks.is_empty() {
        return Ok(None);
    }
    let title = title
        .filter(|title| !title.is_empty())
        .or_else(|| page_title(&page))
        .unwrap_or_default();
    Ok(Some((tracks, title)))
}

fn collection_tracks(library_path: Option<&Path>) -> Result<Vec<i64>, ProtocolError> {
    let Some(path) = library_path else {
        return Err(not_found("item do escopo inexistente"));
    };
    let library = Library::open(path).map_err(|_| internal("biblioteca indisponível"))?;
    let mut tracks = Vec::new();
    let mut offset = 0;
    loop {
        let page = library
            .query("tracks", PAGE_SIZE, offset, None)
            .map_err(|_| internal("biblioteca indisponível"))?;
        if page.total > TRACK_LIMIT {
            return Err(invalid("coleção grande demais; refine o escopo"));
        }
        tracks.extend(page.items.iter().filter_map(|item| item.track_id()));
        offset += PAGE_SIZE;
        if u64::from(offset) >= page.total || page.items.is_empty() {
            break;
        }
    }
    let tracks = dedupe(tracks);
    if tracks.is_empty() {
        return Err(not_found("item do escopo inexistente"));
    }
    Ok(tracks)
}

fn page_tracks(page: &CatalogPage, top_only: bool) -> Vec<i64> {
    page.sections
        .iter()
        .filter(|section| !top_only || section.kind == section_kinds::TOP_TRACKS)
        .flat_map(|section| section.items.iter())
        .filter(|item| item.is_available())
        .filter_map(|item| item.track_id())
        .collect()
}

fn page_title(page: &CatalogPage) -> Option<String> {
    page.item
        .as_ref()
        .map(|item| item.title.clone())
        .filter(|title| !title.is_empty())
}

fn detail(id: &str) -> CatalogDetailParams {
    CatalogDetailParams {
        id: id.to_string(),
        limit: None,
        country: None,
        locale: None,
    }
}

fn dedupe(tracks: Vec<i64>) -> Vec<i64> {
    let mut seen = std::collections::HashSet::new();
    tracks
        .into_iter()
        .filter(|track| seen.insert(*track))
        .collect()
}

fn choose(total: usize, seed: u32, kind: &str) -> usize {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in seed.to_le_bytes().iter().chain(kind.as_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash % total as u64) as usize
}

fn source_kind(kind: &str) -> &'static str {
    match kind {
        queue_scope_kinds::ALBUMS => queue_source_kinds::ALBUM,
        queue_scope_kinds::ARTISTS => queue_source_kinds::ARTIST,
        _ => queue_source_kinds::PLAYLIST,
    }
}

fn item_type(kind: &str) -> &'static str {
    match kind {
        queue_scope_kinds::ALBUMS => item_types::ALBUM,
        queue_scope_kinds::ARTISTS => item_types::ARTIST,
        _ => item_types::PLAYLIST,
    }
}

fn invalid(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::INVALID_REQUEST, message)
}

fn not_found(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::NOT_FOUND, message)
}

fn unauthorized(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::UNAUTHORIZED, message)
}

fn internal(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, message)
}

#[cfg(test)]
mod tests {
    use super::{choose, resolve, CatalogApi};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use talune_api::CatalogError;
    use talune_library::Library;
    use talune_protocol::payloads::{CatalogDetailParams, CatalogPage, CatalogSection};
    use talune_protocol::{error_codes, item_types, section_kinds};

    struct Fake {
        albums: Mutex<HashMap<String, CatalogPage>>,
        artists: Mutex<HashMap<String, CatalogPage>>,
        playlists: Mutex<HashMap<String, CatalogPage>>,
    }

    impl Fake {
        fn with_pages() -> Self {
            let mut albums = HashMap::new();
            albums.insert("7".to_string(), page(vec![11, 12, 13]));
            let mut artists = HashMap::new();
            artists.insert("9".to_string(), page(vec![21, 22]));
            let mut playlists = HashMap::new();
            playlists.insert("p-1".to_string(), page(vec![31, 32, 33]));
            Self {
                albums: Mutex::new(albums),
                artists: Mutex::new(artists),
                playlists: Mutex::new(playlists),
            }
        }

        fn get(
            &self,
            map: &Mutex<HashMap<String, CatalogPage>>,
            id: &str,
        ) -> Result<CatalogPage, CatalogError> {
            map.lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(id)
                .cloned()
                .ok_or(CatalogError::NotFound)
        }
    }

    fn page(tracks: Vec<i64>) -> CatalogPage {
        let items = tracks
            .into_iter()
            .map(|id| {
                let mut item = talune_protocol::payloads::CatalogItem::new(
                    item_types::TRACK,
                    id.to_string(),
                    format!("Faixa {id}"),
                );
                item.available = Some(true);
                item
            })
            .collect();
        let mut page = CatalogPage::new(vec![CatalogSection::new(
            section_kinds::TRACKS,
            section_kinds::TRACKS,
            "Faixas",
            items,
        )]);
        page.item = Some(talune_protocol::payloads::CatalogItem::new(
            item_types::ALBUM,
            "x",
            "Título",
        ));
        page
    }

    fn artist_page(tracks: Vec<i64>) -> CatalogPage {
        let items = tracks
            .into_iter()
            .map(|id| {
                let mut item = talune_protocol::payloads::CatalogItem::new(
                    item_types::TRACK,
                    id.to_string(),
                    format!("Faixa {id}"),
                );
                item.available = Some(true);
                item
            })
            .collect();
        let mut page = CatalogPage::new(vec![CatalogSection::new(
            section_kinds::TOP_TRACKS,
            section_kinds::TOP_TRACKS,
            "Populares",
            items,
        )]);
        page.item = Some(talune_protocol::payloads::CatalogItem::new(
            item_types::ARTIST,
            "9",
            "Artista",
        ));
        page
    }

    impl CatalogApi for Fake {
        fn guest_available(&self) -> bool {
            true
        }

        fn home<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::CatalogHomeParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn artist<'a>(
            &'a self,
            params: &'a CatalogDetailParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            let result = self.get(&self.artists, &params.id);
            Box::pin(async move { result })
        }

        fn album<'a>(
            &'a self,
            params: &'a CatalogDetailParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            let result = self.get(&self.albums, &params.id);
            Box::pin(async move { result })
        }

        fn playlist<'a>(
            &'a self,
            params: &'a CatalogDetailParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            let result = self.get(&self.playlists, &params.id);
            Box::pin(async move { result })
        }

        fn more<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::CatalogMoreParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn album_credits<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::CatalogCreditsParams,
        ) -> super::super::catalog::CreditsFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn album_review<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::CatalogCreditsParams,
        ) -> super::super::catalog::ReviewFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn artist_bio<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::CatalogCreditsParams,
        ) -> super::super::catalog::BioFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn explore<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::CatalogExploreParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn video<'a>(
            &'a self,
            _params: &'a CatalogDetailParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn mixes<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::SaveLaterListParams,
        ) -> super::super::catalog::CatalogFuture<'a> {
            Box::pin(async move { Err(CatalogError::NotFound) })
        }

        fn feed<'a>(
            &'a self,
            _params: &'a talune_protocol::payloads::CollectionFeedParams,
        ) -> super::super::catalog::FeedFuture<'a> {
            Box::pin(async move { Err(CatalogError::Internal("sem feed")) })
        }
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "talune-scope-test-{}-{}-{}.sqlite",
            std::process::id(),
            id,
            tag
        ))
    }

    type OwnedSeedRow = (String, String, String, Option<String>, Option<String>);

    type SeedRow<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, Option<&'a str>);

    fn seed(rows: &[SeedRow<'_>], path: &std::path::Path) {
        let _ = Library::open(path).unwrap();
        let conn = rusqlite::Connection::open(path).unwrap();
        for (kind, id, title, album, artist) in rows {
            conn.execute(
                "INSERT INTO favorites (entity_type, entity_id, title, album_id, artist_id, created_ms, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, 1)",
                rusqlite::params![kind, id, title, album, artist],
            )
            .unwrap();
        }
    }

    fn scope_of(value: serde_json::Value) -> talune_protocol::payloads::QueueShuffleScope {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn same_seed_chooses_the_same_item() {
        assert_eq!(choose(5, 7, "albums"), choose(5, 7, "albums"));
        assert_ne!(choose(50, 7, "albums"), choose(50, 8, "albums"));
    }

    #[test]
    fn unknown_kind_is_invalid() {
        let scope = scope_of(serde_json::json!({"kind": "mixes"}));
        let result = tokio_test(resolve::<Fake>(None, None, &scope, 1));
        assert_eq!(result.unwrap_err().code, error_codes::INVALID_REQUEST);
    }

    #[test]
    fn container_on_tracks_is_invalid() {
        let scope = scope_of(serde_json::json!({"kind": "tracks", "container": 1}));
        let result = tokio_test(resolve::<Fake>(None, None, &scope, 1));
        assert_eq!(result.unwrap_err().code, error_codes::INVALID_REQUEST);
    }

    #[test]
    fn tracks_without_library_is_not_found() {
        let scope = scope_of(serde_json::json!({"kind": "tracks"}));
        let result = tokio_test(resolve::<Fake>(None, None, &scope, 1));
        assert_eq!(result.unwrap_err().code, error_codes::NOT_FOUND);
    }

    #[test]
    fn playlist_without_catalog_is_unauthorized() {
        let path = temp_path("playlist-no-catalog");
        seed(&[("playlist", "p-1", "Playlist", None, None)], &path);
        let scope = scope_of(serde_json::json!({"kind": "playlists"}));
        let result = tokio_test(resolve::<Fake>(None, Some(&path), &scope, 1));
        assert_eq!(result.unwrap_err().code, error_codes::UNAUTHORIZED);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn collection_scope_returns_every_track_without_a_cap() {
        let path = temp_path("collection");
        let rows: Vec<OwnedSeedRow> = (1..=250)
            .map(|id| {
                (
                    "track".to_string(),
                    id.to_string(),
                    format!("Faixa {id}"),
                    None,
                    None,
                )
            })
            .collect();
        let refs: Vec<SeedRow<'_>> = rows
            .iter()
            .map(|(kind, id, title, album, artist)| {
                (
                    kind.as_str(),
                    id.as_str(),
                    title.as_str(),
                    album.as_deref(),
                    artist.as_deref(),
                )
            })
            .collect();
        seed(&refs, &path);
        let scope = scope_of(serde_json::json!({"kind": "tracks"}));
        let resolved = tokio_test(resolve::<Fake>(None, Some(&path), &scope, 1)).unwrap();
        assert_eq!(resolved.tracks.len(), 250);
        assert_eq!(resolved.source.kind, "library");
        assert_eq!(resolved.scope.kind, "tracks");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn container_outside_the_base_is_not_found() {
        let path = temp_path("container-missing");
        seed(&[("album", "7", "Álbum", None, None)], &path);
        let fake = Fake::with_pages();
        let scope = scope_of(serde_json::json!({"kind": "albums", "container": 404}));
        let result = tokio_test(resolve(Some(&fake), Some(&path), &scope, 1));
        assert_eq!(result.unwrap_err().code, error_codes::NOT_FOUND);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn album_with_catalog_uses_the_catalog_order() {
        let path = temp_path("album-catalog");
        seed(
            &[
                ("album", "7", "Álbum Local", None, None),
                ("track", "11", "Faixa Local", Some("7"), Some("9")),
            ],
            &path,
        );
        let fake = Fake::with_pages();
        let scope = scope_of(serde_json::json!({"kind": "albums", "container": 7}));
        let resolved = tokio_test(resolve(Some(&fake), Some(&path), &scope, 1)).unwrap();
        assert_eq!(resolved.tracks, vec![11, 12, 13]);
        assert_eq!(resolved.source.title, "Álbum Local");
        assert_eq!(resolved.source.item_id.as_deref(), Some("7"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn album_with_only_local_tracks_uses_the_local_order() {
        let path = temp_path("album-local");
        seed(
            &[
                ("album", "8", "Álbum Só Local", None, None),
                ("track", "41", "Faixa A", Some("8"), Some("9")),
                ("track", "42", "Faixa B", Some("8"), Some("9")),
            ],
            &path,
        );
        let fake = Fake::with_pages();
        let scope = scope_of(serde_json::json!({"kind": "albums", "container": 8}));
        let resolved = tokio_test(resolve(Some(&fake), Some(&path), &scope, 1)).unwrap();
        assert_eq!(resolved.tracks, vec![41, 42]);
        assert_eq!(resolved.source.item_id.as_deref(), Some("8"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn artist_with_local_tracks_never_leaks_catalog_tracks() {
        let path = temp_path("artist-local");
        seed(
            &[
                ("artist", "9", "Artista", None, None),
                ("track", "51", "Local A", Some("1"), Some("9")),
                ("track", "52", "Local B", Some("2"), Some("9")),
            ],
            &path,
        );
        let fake = Fake::with_pages();
        let scope = scope_of(serde_json::json!({"kind": "artists", "container": 9}));
        let resolved = tokio_test(resolve(Some(&fake), Some(&path), &scope, 1)).unwrap();
        assert_eq!(resolved.tracks, vec![51, 52]);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn artist_without_local_tracks_falls_back_to_catalog_top_tracks() {
        let path = temp_path("artist-catalog");
        seed(&[("artist", "9", "Artista", None, None)], &path);
        let fake = Fake::with_pages();
        fake.artists
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert("9".to_string(), artist_page(vec![21, 22]));
        let scope = scope_of(serde_json::json!({"kind": "artists", "container": 9}));
        let resolved = tokio_test(resolve(Some(&fake), Some(&path), &scope, 1)).unwrap();
        assert_eq!(resolved.tracks, vec![21, 22]);
        assert_eq!(resolved.source.item_id.as_deref(), Some("9"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn seedless_choice_is_stable_on_the_same_base() {
        let path = temp_path("choice-stable");
        seed(
            &[
                ("album", "7", "Álbum A", None, None),
                ("album", "8", "Álbum B", None, None),
            ],
            &path,
        );
        let fake = Fake::with_pages();
        let scope = scope_of(serde_json::json!({"kind": "albums", "seed": 5}));
        let first = tokio_test(resolve(Some(&fake), Some(&path), &scope, 99)).unwrap();
        let second = tokio_test(resolve(Some(&fake), Some(&path), &scope, 1)).unwrap();
        assert_eq!(first.tracks, second.tracks);
        assert_eq!(first.source.item_id, second.source.item_id);
        std::fs::remove_file(&path).ok();
    }

    fn tokio_test<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }
}
