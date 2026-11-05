use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde::de::DeserializeOwned;
use serde_json::Value;
use talune_api::V1Client;
use talune_library::{Library, QueryError, QueryPage};
use talune_protocol::payloads::{LibraryQueryParams, LibraryQueryResult};
use talune_protocol::{error_codes, library_kinds, library_limits, ProtocolError};

pub type LibraryFuture<'a> =
    Pin<Box<dyn Future<Output = Result<QueryPage, QueryError>> + Send + 'a>>;

pub trait LibraryApi: Send + Sync {
    fn query<'a>(
        &'a self,
        kind: &'a str,
        limit: u32,
        offset: u32,
        sort: Option<&'a str>,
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
    ) -> LibraryFuture<'a> {
        Box::pin(async move {
            let library = Library::open(&self.path)
                .map_err(|error| QueryError::Database(anyhow::Error::msg(error.to_string())))?;
            library.query(kind, limit, offset, sort)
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
        .query(&params.kind, limit, params.offset(), params.sort.as_deref())
        .await
        .map_err(failure)?;
    Ok(LibraryQueryResult {
        items: page.items,
        total: page.total,
    })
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
        QueryError::Database(error) => ProtocolError::new(error_codes::INTERNAL, error.to_string()),
    }
}

fn decode<T: DeserializeOwned>(params: &Value) -> Result<T, ProtocolError> {
    serde_json::from_value(params.clone()).map_err(|_| invalid("params inválido"))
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
        ) -> LibraryFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(Seen {
                    kind: kind.to_owned(),
                    limit,
                    offset,
                    sort: sort.map(str::to_owned),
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
}
