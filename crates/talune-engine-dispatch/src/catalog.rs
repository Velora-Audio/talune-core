use std::future::Future;
use std::pin::Pin;

use serde::de::DeserializeOwned;
use serde_json::Value;
use talune_api::{ArtistBio, Catalog, CatalogError};

use crate::covers::CollectionCovers;
use talune_protocol::payloads::{
    AlbumCredits, AlbumReview, CatalogCreditsParams, CatalogDetailParams, CatalogExploreParams,
    CatalogHomeParams, CatalogMoreParams, CatalogPage, CollectionFeedParams, CollectionFeedResult,
    SaveLaterListParams,
};
use talune_protocol::{capabilities, catalog_limits, error_codes, methods, ProtocolError};

/// Métodos do wire 1.28: viram `methods::CATALOG_*` quando o pin do
/// protocolo subir de 1.27.
pub const CATALOG_ALBUM_REVIEW: &str = "catalog.albumReview";
pub const CATALOG_ARTIST_BIO: &str = "catalog.artistBio";

pub type CatalogFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CatalogPage, CatalogError>> + Send + 'a>>;

pub type CreditsFuture<'a> =
    Pin<Box<dyn Future<Output = Result<AlbumCredits, CatalogError>> + Send + 'a>>;

pub type ReviewFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<AlbumReview>, CatalogError>> + Send + 'a>>;

pub type BioFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<ArtistBio>, CatalogError>> + Send + 'a>>;

pub type FeedFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CollectionFeedResult, CatalogError>> + Send + 'a>>;

pub trait CatalogApi: Send + Sync {
    fn guest_available(&self) -> bool;
    fn home<'a>(&'a self, params: &'a CatalogHomeParams) -> CatalogFuture<'a>;
    fn artist<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a>;
    fn album<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a>;
    fn playlist<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a>;
    fn more<'a>(&'a self, params: &'a CatalogMoreParams) -> CatalogFuture<'a>;
    fn album_credits<'a>(&'a self, params: &'a CatalogCreditsParams) -> CreditsFuture<'a>;
    fn album_review<'a>(&'a self, params: &'a CatalogCreditsParams) -> ReviewFuture<'a>;
    fn artist_bio<'a>(&'a self, params: &'a CatalogCreditsParams) -> BioFuture<'a>;
    fn explore<'a>(&'a self, params: &'a CatalogExploreParams) -> CatalogFuture<'a>;
    fn video<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a>;
    fn mixes<'a>(&'a self, params: &'a SaveLaterListParams) -> CatalogFuture<'a>;
    fn feed<'a>(&'a self, params: &'a CollectionFeedParams) -> FeedFuture<'a>;
}

impl CatalogApi for Catalog {
    fn guest_available(&self) -> bool {
        Catalog::guest_available(self)
    }

    fn home<'a>(&'a self, params: &'a CatalogHomeParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::home(self, params).await })
    }

    fn artist<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::artist(self, params).await })
    }

    fn album<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::album(self, params).await })
    }

    fn playlist<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::playlist(self, params).await })
    }

    fn more<'a>(&'a self, params: &'a CatalogMoreParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::more(self, params).await })
    }

    fn album_credits<'a>(&'a self, params: &'a CatalogCreditsParams) -> CreditsFuture<'a> {
        Box::pin(async move { Catalog::album_credits(self, params).await })
    }

    fn album_review<'a>(&'a self, params: &'a CatalogCreditsParams) -> ReviewFuture<'a> {
        Box::pin(async move { Catalog::album_review(self, params).await })
    }

    fn artist_bio<'a>(&'a self, params: &'a CatalogCreditsParams) -> BioFuture<'a> {
        Box::pin(async move { Catalog::artist_bio(self, params).await })
    }

    fn explore<'a>(&'a self, params: &'a CatalogExploreParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::explore(self, params).await })
    }

    fn video<'a>(&'a self, params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::video(self, params).await })
    }

    fn mixes<'a>(&'a self, params: &'a SaveLaterListParams) -> CatalogFuture<'a> {
        Box::pin(async move { Catalog::mixes(self, params).await })
    }

    fn feed<'a>(&'a self, params: &'a CollectionFeedParams) -> FeedFuture<'a> {
        Box::pin(async move { Catalog::feed(self, params).await })
    }
}

pub fn advertised(guest_available: bool) -> Vec<String> {
    let mut names = vec![
        capabilities::CATALOG,
        capabilities::CATALOG_BROWSE,
        capabilities::CATALOG_FEEDS,
        capabilities::COLLECTION_MIXES,
        capabilities::COLLECTION_FEED,
    ];
    if guest_available {
        names.push(capabilities::CATALOG_GUEST);
    }
    names.into_iter().map(str::to_owned).collect()
}

pub async fn dispatch(
    api: &dyn CatalogApi,
    method: &str,
    params: &Value,
) -> Result<CatalogPage, ProtocolError> {
    match method {
        methods::CATALOG_HOME => {
            let params = if params.is_null() {
                CatalogHomeParams::default()
            } else {
                decode(params)?
            };
            check_limit(params.limit)?;
            api.home(&params).await.map_err(failure)
        }
        methods::CATALOG_ARTIST | methods::CATALOG_ALBUM | methods::CATALOG_PLAYLIST => {
            let params: CatalogDetailParams = decode(params)?;
            if params.id.trim().is_empty() {
                return Err(invalid("id inválido"));
            }
            check_limit(params.limit)?;
            match method {
                methods::CATALOG_ARTIST => api.artist(&params).await,
                methods::CATALOG_ALBUM => api.album(&params).await,
                _ => api.playlist(&params).await,
            }
            .map_err(failure)
        }
        methods::CATALOG_MORE => {
            let params: CatalogMoreParams = decode(params)?;
            if params.cursor.is_empty() || params.cursor.len() > catalog_limits::MAX_CURSOR_LEN {
                return Err(invalid("cursor inválido"));
            }
            check_limit(params.limit)?;
            api.more(&params).await.map_err(failure)
        }
        methods::CATALOG_EXPLORE => {
            let params = if params.is_null() {
                CatalogExploreParams::default()
            } else {
                decode(params)?
            };
            check_limit(params.limit)?;
            api.explore(&params).await.map_err(failure)
        }
        methods::CATALOG_VIDEO => {
            let params: CatalogDetailParams = decode(params)?;
            if params.id.trim().is_empty() {
                return Err(invalid("id inválido"));
            }
            check_limit(params.limit)?;
            api.video(&params).await.map_err(failure)
        }
        methods::COLLECTION_MIXES => {
            let params = if params.is_null() {
                SaveLaterListParams::default()
            } else {
                decode(params)?
            };
            check_limit(params.limit)?;
            if params.cursor.as_deref().is_some_and(|cursor| {
                cursor.is_empty() || cursor.len() > catalog_limits::MAX_CURSOR_LEN
            }) {
                return Err(invalid("cursor inválido"));
            }
            api.mixes(&params).await.map_err(failure)
        }
        other => Err(ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            format!("método não suportado: {other}"),
        )),
    }
}

pub async fn dispatch_remembering(
    api: &dyn CatalogApi,
    covers: &CollectionCovers,
    method: &str,
    params: &Value,
) -> Result<CatalogPage, ProtocolError> {
    let page = dispatch(api, method, params).await?;
    covers.remember(&page);
    Ok(page)
}

pub async fn album_credits(
    api: &dyn CatalogApi,
    params: &Value,
) -> Result<AlbumCredits, ProtocolError> {
    let params: CatalogCreditsParams = decode(params)?;
    if params.id.trim().is_empty() {
        return Err(invalid("id inválido"));
    }
    api.album_credits(&params).await.map_err(failure)
}

pub async fn album_review(
    api: &dyn CatalogApi,
    params: &Value,
) -> Result<Option<AlbumReview>, ProtocolError> {
    let params: CatalogCreditsParams = decode(params)?;
    if params.id.trim().is_empty() {
        return Err(invalid("id inválido"));
    }
    api.album_review(&params).await.map_err(failure)
}

pub async fn artist_bio(
    api: &dyn CatalogApi,
    params: &Value,
) -> Result<Option<ArtistBio>, ProtocolError> {
    let params: CatalogCreditsParams = decode(params)?;
    if params.id.trim().is_empty() {
        return Err(invalid("id inválido"));
    }
    api.artist_bio(&params).await.map_err(failure)
}

pub async fn feed(
    api: &dyn CatalogApi,
    params: &Value,
) -> Result<CollectionFeedResult, ProtocolError> {
    let params = if params.is_null() {
        CollectionFeedParams::default()
    } else {
        decode(params)?
    };
    check_limit(params.limit)?;
    api.feed(&params).await.map_err(failure)
}

pub async fn feed_remembering(
    api: &dyn CatalogApi,
    covers: &CollectionCovers,
    params: &Value,
) -> Result<CollectionFeedResult, ProtocolError> {
    let result = feed(api, params).await?;
    covers.remember_feed(&result);
    Ok(result)
}

pub fn failure(error: CatalogError) -> ProtocolError {
    let code = match &error {
        CatalogError::Unauthorized => error_codes::UNAUTHORIZED,
        CatalogError::NotFound => error_codes::NOT_FOUND,
        CatalogError::RateLimited(_) => error_codes::RATE_LIMITED,
        CatalogError::InvalidRequest(_) => error_codes::INVALID_REQUEST,
        CatalogError::Internal(_) => error_codes::INTERNAL,
    };
    let mut protocol = ProtocolError::new(code, error.message());
    if error.retryable() {
        protocol = protocol.retryable();
    }
    if let Some(seconds) = error.retry_after_seconds() {
        protocol.details = serde_json::json!({ "retry_after_seconds": seconds });
    }
    protocol
}

fn decode<T: DeserializeOwned>(params: &Value) -> Result<T, ProtocolError> {
    serde_json::from_value(params.clone()).map_err(|_| invalid("params inválido"))
}

fn check_limit(limit: Option<u32>) -> Result<(), ProtocolError> {
    match limit {
        None => Ok(()),
        Some(value) if (catalog_limits::MIN..=catalog_limits::MAX).contains(&value) => Ok(()),
        Some(_) => Err(invalid("limite inválido")),
    }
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
    use talune_protocol::payloads::{CatalogItem, CatalogSection, CollectionFeedEntry};

    struct Fake {
        seen: Mutex<Vec<String>>,
        page: CatalogPage,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                page: CatalogPage::new(vec![CatalogSection::new(
                    "popular_artists",
                    "popular_artists",
                    "Artistas populares",
                    vec![CatalogItem::new(item_types::ARTIST, "1", "Artista")],
                )]),
            }
        }
    }

    impl CatalogApi for Fake {
        fn guest_available(&self) -> bool {
            true
        }

        fn home<'a>(&'a self, _params: &'a CatalogHomeParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("home".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn artist<'a>(&'a self, _params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("artist".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn album<'a>(&'a self, _params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("album".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn playlist<'a>(&'a self, _params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("playlist".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn more<'a>(&'a self, _params: &'a CatalogMoreParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("more".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn album_credits<'a>(&'a self, _params: &'a CatalogCreditsParams) -> CreditsFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("album_credits".into());
            Box::pin(async move {
                Ok(AlbumCredits {
                    review: None,
                    roles: Vec::new(),
                    tracks: Vec::new(),
                })
            })
        }

        fn album_review<'a>(&'a self, _params: &'a CatalogCreditsParams) -> ReviewFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("album_review".into());
            Box::pin(async move {
                Ok(Some(AlbumReview {
                    source: "TiVo".into(),
                    text: "Resenha".into(),
                }))
            })
        }

        fn artist_bio<'a>(&'a self, _params: &'a CatalogCreditsParams) -> BioFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("artist_bio".into());
            Box::pin(async move {
                Ok(Some(ArtistBio {
                    source: "TiVo".into(),
                    text: "Bio".into(),
                }))
            })
        }

        fn explore<'a>(&'a self, _params: &'a CatalogExploreParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("explore".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn video<'a>(&'a self, _params: &'a CatalogDetailParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("video".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn mixes<'a>(&'a self, _params: &'a SaveLaterListParams) -> CatalogFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("mixes".into());
            Box::pin(async move { Ok(self.page.clone()) })
        }

        fn feed<'a>(&'a self, _params: &'a CollectionFeedParams) -> FeedFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push("feed".into());
            Box::pin(async move {
                let mut entries = vec![CollectionFeedEntry {
                    occurred_at: "2026-11-01".into(),
                    seen: false,
                    item: CatalogItem::new(item_types::ALBUM, "1", "Novo"),
                }];
                entries.extend(self.page.item.iter().map(|item| CollectionFeedEntry {
                    occurred_at: "2026-11-02".into(),
                    seen: false,
                    item: item.clone(),
                }));
                Ok(CollectionFeedResult {
                    entries,
                    unseen_total: 1,
                    images: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn dispatch_routes_the_five_catalog_methods() {
        let fake = Fake::new();
        let calls = [
            (methods::CATALOG_HOME, json!({"limit": 20})),
            (methods::CATALOG_ARTIST, json!({"id": "1"})),
            (methods::CATALOG_ALBUM, json!({"id": "2"})),
            (methods::CATALOG_PLAYLIST, json!({"id": "p-1"})),
            (methods::CATALOG_MORE, json!({"cursor": "cur-1"})),
        ];
        for (method, params) in calls {
            let page = dispatch(&fake, method, &params).await.expect(method);
            assert_eq!(page.sections.len(), 1, "{method}");
        }
        assert_eq!(
            *fake.seen.lock().unwrap_or_else(|error| error.into_inner()),
            vec!["home", "artist", "album", "playlist", "more"]
        );
    }

    #[tokio::test]
    async fn catalog_pages_feed_the_collection_covers() {
        let mut item = CatalogItem::new(item_types::PLAYLIST, "p-1", "Mix");
        item.image_id = Some("aa/bb/cc".to_string());
        let mut page = CatalogPage::new(Vec::new());
        page.item = Some(item);
        let fake = Fake {
            seen: Mutex::new(Vec::new()),
            page,
        };
        let covers = CollectionCovers::default();

        let invalid = dispatch_remembering(
            &fake,
            &covers,
            methods::CATALOG_PLAYLIST,
            &json!({"id": " "}),
        )
        .await
        .expect_err("id inválido");
        assert_eq!(invalid.code, error_codes::INVALID_REQUEST);
        assert_eq!(covers.cover_of(item_types::PLAYLIST, "p-1"), None);

        dispatch_remembering(
            &fake,
            &covers,
            methods::CATALOG_PLAYLIST,
            &json!({"id": "p-1"}),
        )
        .await
        .expect("playlist");
        assert_eq!(
            covers.cover_of(item_types::PLAYLIST, "p-1").as_deref(),
            Some("aa/bb/cc")
        );
    }

    #[tokio::test]
    async fn collection_feed_feeds_the_collection_covers() {
        let mut item = CatalogItem::new(item_types::PLAYLIST, "p-1", "Mix");
        item.image_id = Some("aa/bb/cc".to_string());
        let mut page = CatalogPage::new(Vec::new());
        page.item = Some(item);
        let fake = Fake {
            seen: Mutex::new(Vec::new()),
            page,
        };
        let covers = CollectionCovers::default();

        let invalid = feed_remembering(&fake, &covers, &json!({"limit": 0}))
            .await
            .expect_err("limite");
        assert_eq!(invalid.code, error_codes::INVALID_REQUEST);
        assert_eq!(covers.cover_of(item_types::PLAYLIST, "p-1"), None);

        feed_remembering(&fake, &covers, &json!({"limit": 5}))
            .await
            .expect("feed");
        assert_eq!(
            covers.cover_of(item_types::PLAYLIST, "p-1").as_deref(),
            Some("aa/bb/cc")
        );
    }

    #[tokio::test]
    async fn dispatch_routes_album_credits_explore_and_video() {
        let fake = Fake::new();
        let credits = album_credits(&fake, &json!({"id": "7"}))
            .await
            .expect("albumCredits");
        assert!(credits.roles.is_empty());
        let page = dispatch(&fake, methods::CATALOG_EXPLORE, &json!({"limit": 10}))
            .await
            .expect("explore");
        assert_eq!(page.sections.len(), 1);
        let page = dispatch(&fake, methods::CATALOG_VIDEO, &json!({"id": "9"}))
            .await
            .expect("video");
        assert_eq!(page.sections.len(), 1);
        assert_eq!(
            *fake.seen.lock().unwrap_or_else(|error| error.into_inner()),
            vec!["album_credits", "explore", "video"]
        );
    }

    #[tokio::test]
    async fn dispatch_routes_album_review_and_artist_bio() {
        let fake = Fake::new();
        let review = album_review(&fake, &json!({"id": "7"}))
            .await
            .expect("review");
        assert_eq!(review.expect("resenha").source, "TiVo");
        let bio = artist_bio(&fake, &json!({"id": "9"})).await.expect("bio");
        assert_eq!(bio.expect("bio").source, "TiVo");
        assert_eq!(
            *fake.seen.lock().unwrap_or_else(|error| error.into_inner()),
            vec!["album_review", "artist_bio"]
        );
    }

    #[tokio::test]
    async fn invalid_review_and_bio_stay_local() {
        let fake = Fake::new();
        for params in [json!({"id": " "}), json!({})] {
            let error = album_review(&fake, &params).await.expect_err("review");
            assert_eq!(error.code, error_codes::INVALID_REQUEST);
            let error = artist_bio(&fake, &params).await.expect_err("bio");
            assert_eq!(error.code, error_codes::INVALID_REQUEST);
        }
        assert!(fake
            .seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[tokio::test]
    async fn invalid_album_credits_explore_and_video_stay_local() {
        let fake = Fake::new();
        let credits = album_credits(&fake, &json!({"id": " "}))
            .await
            .expect_err("créditos");
        assert_eq!(credits.code, error_codes::INVALID_REQUEST);
        for (method, params) in [
            (methods::CATALOG_EXPLORE, json!({"limit": 101})),
            (methods::CATALOG_VIDEO, json!({"id": " "})),
            (methods::CATALOG_VIDEO, json!({"id": "1", "limit": 0})),
        ] {
            let error = dispatch(&fake, method, &params).await.expect_err(method);
            assert_eq!(error.code, error_codes::INVALID_REQUEST, "{method}");
        }
        assert!(fake
            .seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[tokio::test]
    async fn home_accepts_null_params() {
        let fake = Fake::new();
        let page = dispatch(&fake, methods::CATALOG_HOME, &Value::Null)
            .await
            .expect("home");
        assert_eq!(page.sections.len(), 1);
    }

    #[tokio::test]
    async fn invalid_params_never_reach_the_catalog() {
        let fake = Fake::new();
        let cases = [
            (methods::CATALOG_ARTIST, json!({})),
            (methods::CATALOG_ARTIST, json!({"id": " "})),
            (methods::CATALOG_ALBUM, json!({"id": "1", "limit": 0})),
            (
                methods::CATALOG_PLAYLIST,
                json!({"id": "p-1", "limit": 101}),
            ),
            (methods::CATALOG_MORE, json!({"cursor": ""})),
            (methods::CATALOG_MORE, json!({"cursor": "x".repeat(2049)})),
            (methods::CATALOG_HOME, json!({"limit": 101})),
        ];
        for (method, params) in cases {
            let error = dispatch(&fake, method, &params).await.expect_err(method);
            assert_eq!(error.code, error_codes::INVALID_REQUEST, "{method}");
        }
        assert!(fake
            .seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[tokio::test]
    async fn unknown_method_is_unsupported() {
        let fake = Fake::new();
        let error = dispatch(&fake, "catalog.unknown", &json!({}))
            .await
            .expect_err("unknown");
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
    }

    #[tokio::test]
    async fn dispatch_routes_collection_mixes_and_validates_params() {
        let fake = Fake::new();
        let page = dispatch(&fake, methods::COLLECTION_MIXES, &json!({"limit": 10}))
            .await
            .expect("mixes");
        assert_eq!(page.sections.len(), 1);
        assert_eq!(
            *fake.seen.lock().unwrap_or_else(|error| error.into_inner()),
            vec!["mixes"]
        );

        let fake = Fake::new();
        for params in [
            json!({"limit": 0}),
            json!({"limit": 101}),
            json!({"cursor": ""}),
            json!({"cursor": "x".repeat(2049)}),
        ] {
            let error = dispatch(&fake, methods::COLLECTION_MIXES, &params)
                .await
                .expect_err("params");
            assert_eq!(error.code, error_codes::INVALID_REQUEST);
        }
        assert!(fake
            .seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[test]
    fn capabilities_announce_collection_mixes() {
        for guest in [false, true] {
            assert!(advertised(guest)
                .iter()
                .any(|name| name == capabilities::COLLECTION_MIXES));
        }
    }

    #[tokio::test]
    async fn dispatch_routes_collection_feed_and_validates_limit() {
        let fake = Fake::new();
        let result = feed(&fake, &json!({"limit": 5})).await.expect("feed");
        assert_eq!(result.entries.len(), 1);
        assert_eq!(result.unseen_total, 1);
        assert_eq!(
            *fake.seen.lock().unwrap_or_else(|error| error.into_inner()),
            vec!["feed"]
        );

        let fake = Fake::new();
        for params in [json!({"limit": 0}), json!({"limit": 101})] {
            let error = feed(&fake, &params).await.expect_err("limite");
            assert_eq!(error.code, error_codes::INVALID_REQUEST);
        }
        assert!(fake
            .seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
    }

    #[test]
    fn capabilities_announce_collection_feed() {
        for guest in [false, true] {
            assert!(advertised(guest)
                .iter()
                .any(|name| name == capabilities::COLLECTION_FEED));
        }
    }

    #[test]
    fn capabilities_announce_catalog_browse_and_conditional_guest() {
        let without_guest = advertised(false);
        assert!(without_guest
            .iter()
            .any(|name| name == capabilities::CATALOG));
        assert!(without_guest
            .iter()
            .any(|name| name == capabilities::CATALOG_BROWSE));
        assert!(without_guest
            .iter()
            .any(|name| name == capabilities::CATALOG_FEEDS));
        assert!(!without_guest
            .iter()
            .any(|name| name == capabilities::CATALOG_GUEST));

        let with_guest = advertised(true);
        assert!(with_guest.iter().any(|name| name == capabilities::CATALOG));
        assert!(with_guest
            .iter()
            .any(|name| name == capabilities::CATALOG_BROWSE));
        assert!(with_guest
            .iter()
            .any(|name| name == capabilities::CATALOG_FEEDS));
        assert!(with_guest
            .iter()
            .any(|name| name == capabilities::CATALOG_GUEST));
    }

    #[test]
    fn catalog_errors_map_to_protocol_codes() {
        let cases = [
            (
                CatalogError::Unauthorized,
                error_codes::UNAUTHORIZED,
                true,
                None,
            ),
            (CatalogError::NotFound, error_codes::NOT_FOUND, false, None),
            (
                CatalogError::RateLimited(Some(7)),
                error_codes::RATE_LIMITED,
                true,
                Some(7),
            ),
            (
                CatalogError::RateLimited(None),
                error_codes::RATE_LIMITED,
                true,
                None,
            ),
            (
                CatalogError::InvalidRequest("id inválido"),
                error_codes::INVALID_REQUEST,
                false,
                None,
            ),
            (
                CatalogError::Internal("tempo esgotado"),
                error_codes::INTERNAL,
                true,
                None,
            ),
        ];
        for (error, code, retryable, retry_after) in cases {
            let protocol = failure(error);
            assert_eq!(protocol.code, code);
            assert_eq!(protocol.retryable, retryable);
            assert_eq!(
                protocol
                    .details
                    .get("retry_after_seconds")
                    .and_then(Value::as_u64),
                retry_after
            );
        }
    }
}
