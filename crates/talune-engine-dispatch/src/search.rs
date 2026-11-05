use std::future::Future;
use std::pin::Pin;

use anyhow::{anyhow, Error};
use serde_json::Value;
use talune_api::{SearchResults, V1Client};
use talune_library::{Library, SearchFilter, SearchSort};
use talune_protocol::payloads::SearchParams;
use talune_protocol::{error_codes, search_limits, search_scopes, search_sorts, ProtocolError};

pub type SearchFuture<'a> = Pin<Box<dyn Future<Output = Result<SearchResults, Error>> + Send + 'a>>;

#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: String,
    pub limit: u32,
    pub scope: String,
    pub types: Vec<String>,
    pub sort: String,
    pub reverse: bool,
    pub filter: SearchFilter,
    pub seed: u64,
}

impl SearchRequest {
    fn library(&self) -> talune_library::SearchRequest {
        talune_library::SearchRequest {
            query: self.query.clone(),
            types: self.types.clone(),
            sort: SearchSort::parse(Some(&self.sort)),
            reverse: self.reverse,
            seed: self.seed,
            filter: self.filter.clone(),
            limit: self.limit,
        }
    }
}

pub trait SearchApi: Send + Sync {
    fn search<'a>(&'a self, request: &'a SearchRequest) -> SearchFuture<'a>;
}

pub struct Live<'a> {
    pub client: &'a V1Client,
    pub library_path: Option<&'a std::path::Path>,
}

impl SearchApi for Live<'_> {
    fn search<'a>(&'a self, request: &'a SearchRequest) -> SearchFuture<'a> {
        Box::pin(async move {
            if request.scope == search_scopes::LIBRARY {
                let path = request_scope_path(self.library_path)?;
                let library = Library::open(path).map_err(|error| anyhow!(error.to_string()))?;
                return library
                    .search(&request.library())
                    .map_err(|error| anyhow!(error.to_string()));
            }
            let mut results = self
                .client
                .search_all(&request.query, request.limit)
                .await?;
            results.retain_types(&request.query, &request.types);
            Ok(results)
        })
    }
}

fn request_scope_path(path: Option<&std::path::Path>) -> Result<&std::path::Path, Error> {
    path.ok_or_else(|| anyhow!("biblioteca ausente"))
}

pub async fn dispatch(api: &dyn SearchApi, params: &Value) -> Result<SearchResults, ProtocolError> {
    let request = request(params)?;
    api.search(&request).await.map_err(failure)
}

pub fn request(params: &Value) -> Result<SearchRequest, ProtocolError> {
    let params: SearchParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid("params inválido"))?;
    if params.query.trim().is_empty() {
        return Err(invalid("query inválida"));
    }
    let limit = params.limit();
    if !(search_limits::MIN..=search_limits::MAX).contains(&limit) {
        return Err(invalid("limite inválido"));
    }
    let scope = params.scope().to_owned();
    if !search_scopes::is_known(&scope) {
        return Err(invalid("scope inválido"));
    }
    let sort = params.sort().to_owned();
    if !search_sorts::is_known(&sort) {
        return Err(invalid("sort inválido"));
    }
    let filters = params.filters.unwrap_or_default();
    Ok(SearchRequest {
        query: params.query,
        limit,
        scope,
        types: params.types,
        sort,
        reverse: params.reverse,
        filter: SearchFilter {
            downloaded: filters.downloaded(),
            hires: filters.hires(),
            label: filters.label,
            artist_id: filters.artist_id,
        },
        seed: 0,
    })
}

pub fn suggest_params(params: &Value) -> Result<(String, u32), ProtocolError> {
    let query = params
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .ok_or_else(|| invalid("query ausente"))?
        .to_owned();
    let limit = match params.get("limit") {
        None | Some(Value::Null) => search_limits::DEFAULT,
        Some(Value::Number(number)) => {
            let value = number
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| invalid("limite inválido"))?;
            if !(search_limits::MIN..=search_limits::MAX).contains(&value) {
                return Err(invalid("limite inválido"));
            }
            value
        }
        Some(_) => return Err(invalid("limite inválido")),
    };
    Ok((query, limit))
}

pub fn track_id(params: &Value) -> Result<i64, ProtocolError> {
    params
        .get("id")
        .and_then(Value::as_i64)
        .ok_or_else(|| invalid("id ausente"))
}

pub fn lyrics_id(params: &Value) -> Result<i64, ProtocolError> {
    params
        .get("track_id")
        .and_then(Value::as_i64)
        .ok_or_else(|| invalid("track_id ausente"))
}

fn failure(error: Error) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, error.to_string()).retryable()
}

fn invalid(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::INVALID_REQUEST, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    struct Fake {
        seen: Mutex<Vec<SearchRequest>>,
        failure: bool,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                failure: false,
            }
        }

        fn failing() -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                failure: true,
            }
        }
    }

    impl SearchApi for Fake {
        fn search<'a>(&'a self, request: &'a SearchRequest) -> SearchFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(request.clone());
            let failure = self.failure;
            Box::pin(async move {
                if failure {
                    return Err(anyhow!("falha simulada"));
                }
                Ok(SearchResults::default())
            })
        }
    }

    #[tokio::test]
    async fn dispatch_defaults_to_catalog_relevance_and_zero_seed() {
        let fake = Fake::new();
        dispatch(&fake, &json!({"query": "bob"}))
            .await
            .expect("busca");
        let seen = fake.seen.lock().unwrap_or_else(|error| error.into_inner());
        let request = &seen[0];
        assert_eq!(request.query, "bob");
        assert_eq!(request.limit, search_limits::DEFAULT);
        assert_eq!(request.scope, search_scopes::CATALOG);
        assert_eq!(request.sort, search_sorts::RELEVANCE);
        assert!(!request.reverse);
        assert!(request.types.is_empty());
        assert_eq!(request.seed, 0);
        assert!(!request.filter.downloaded);
        assert!(!request.filter.hires);
    }

    #[tokio::test]
    async fn dispatch_keeps_library_scope_sorts_and_filters() {
        let fake = Fake::new();
        dispatch(
            &fake,
            &json!({
                "query": "bob",
                "limit": 25,
                "scope": "library",
                "types": ["tracks", "future"],
                "sort": "listen",
                "reverse": true,
                "filters": {
                    "favorites": true,
                    "downloaded": true,
                    "hires": true,
                    "label": "Columbia",
                    "artist_id": "80",
                    "genre": "rock",
                    "future_filter": 1
                }
            }),
        )
        .await
        .expect("busca");
        let seen = fake.seen.lock().unwrap_or_else(|error| error.into_inner());
        let request = &seen[0];
        assert_eq!(request.scope, search_scopes::LIBRARY);
        assert_eq!(request.sort, search_sorts::LISTEN);
        assert!(request.reverse);
        assert_eq!(request.types, ["tracks", "future"]);
        assert_eq!(request.filter.label.as_deref(), Some("Columbia"));
        assert_eq!(request.filter.artist_id.as_deref(), Some("80"));
        assert!(request.filter.downloaded);
        assert!(request.filter.hires);
        assert_eq!(request.seed, 0);
    }

    #[tokio::test]
    async fn dispatch_rejects_invalid_params_before_the_api() {
        let fake = Fake::new();
        for params in [
            json!({}),
            json!({"query": ""}),
            json!({"query": "   "}),
            json!({"query": "bob", "limit": 0}),
            json!({"query": "bob", "limit": 101}),
            json!({"query": "bob", "scope": "future"}),
            json!({"query": "bob", "sort": "downloads"}),
            json!({"query": "bob", "reverse": "yes"}),
            json!({"query": "bob", "filters": {"downloaded": "yes"}}),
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

    #[tokio::test]
    async fn dispatch_maps_api_failure_to_internal() {
        let fake = Fake::failing();
        let error = dispatch(&fake, &json!({"query": "bob"}))
            .await
            .expect_err("falha");
        assert_eq!(error.code, error_codes::INTERNAL);
        assert!(error.retryable);
    }

    #[tokio::test]
    async fn random_sort_uses_zero_seed_palliative() {
        let fake = Fake::new();
        dispatch(&fake, &json!({"query": "bob", "sort": "random"}))
            .await
            .expect("busca");
        let seen = fake.seen.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(seen[0].sort, search_sorts::RANDOM);
        assert_eq!(seen[0].seed, 0);
    }
}
