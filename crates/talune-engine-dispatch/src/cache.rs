use serde_json::Value;
use talune_api::cover_cache;
use talune_api::images::ImageCache;
use talune_protocol::payloads::{
    CacheClearResult, CachePruneResult, CacheScopeParams, CacheStatsResult,
};
use talune_protocol::{error_codes, methods, ProtocolError};

use crate::invalid;

pub fn scope(params: &Value) -> Result<String, ProtocolError> {
    let parsed: CacheScopeParams =
        serde_json::from_value(object_or_empty(params)).map_err(|_| invalid("params inválidos"))?;
    if !parsed.is_known_scope() {
        return Err(invalid("scope inválido"));
    }
    Ok(parsed.scope().to_owned())
}

pub fn dispatch(
    method: &str,
    images: &ImageCache,
    videos: &ImageCache,
    budget_bytes: u64,
) -> Result<Value, ProtocolError> {
    match method {
        methods::CACHE_STATS => {
            let usage = cover_cache::stats(images, videos, budget_bytes);
            encode(CacheStatsResult {
                files: usage.files,
                bytes: usage.bytes,
                max_bytes: usage.max_bytes,
                oldest: usage.oldest,
                newest: usage.newest,
            })
        }
        methods::CACHE_PRUNE => {
            let (removed, freed_bytes) = cover_cache::prune(images, videos, budget_bytes);
            encode(CachePruneResult {
                removed,
                freed_bytes,
            })
        }
        methods::CACHE_CLEAR => {
            let removed = cover_cache::clear(images, videos);
            encode(CacheClearResult { removed })
        }
        other => Err(unsupported(other)),
    }
}

fn object_or_empty(params: &Value) -> Value {
    match params {
        Value::Object(_) => params.clone(),
        _ => Value::Object(Default::default()),
    }
}

fn encode<T: serde::Serialize>(value: T) -> Result<Value, ProtocolError> {
    serde_json::to_value(value)
        .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "cache de capas inválido"))
}

fn unsupported(method: &str) -> ProtocolError {
    ProtocolError::new(
        error_codes::UNSUPPORTED_METHOD,
        format!("método não suportado: {method}"),
    )
}
