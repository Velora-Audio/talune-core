use std::path::Path;

use serde_json::{json, Value};
use talune_library::{content_keys, Library};
use talune_protocol::payloads::{SettingsGetParams, SettingsSetParams, SettingsValue};
use talune_protocol::{cover_settings, error_codes, methods, scrobble_settings, ProtocolError};

const MIB: u64 = 1024 * 1024;

pub fn dispatch(path: &Path, method: &str, params: &Value) -> Result<Value, ProtocolError> {
    match method {
        methods::SETTINGS_GET => get(path, params),
        methods::SETTINGS_SET => set(path, params),
        other => Err(unsupported(other)),
    }
}

pub fn cache_budget_bytes(path: &Path) -> u64 {
    let budget_mb = Library::open(path)
        .ok()
        .and_then(|library| library.load_cover_cache_budget_mb().ok())
        .unwrap_or(cover_settings::DEFAULT_CACHE_BUDGET_MB);
    u64::from(budget_mb) * MIB
}

fn get(path: &Path, params: &Value) -> Result<Value, ProtocolError> {
    let parsed: SettingsGetParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid("key ausente"))?;
    if !cover_settings::is_key(&parsed.key)
        && !scrobble_settings::is_key(&parsed.key)
        && !content_keys::is_key(&parsed.key)
    {
        return Err(unsupported(methods::SETTINGS_GET));
    }
    let library = open(path)?;
    let value = read(&library, &parsed.key)?;
    encode(parsed.key, value)
}

fn set(path: &Path, params: &Value) -> Result<Value, ProtocolError> {
    let parsed: SettingsSetParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid("key ou value ausente"))?;
    if !cover_settings::is_key(&parsed.key)
        && !scrobble_settings::is_key(&parsed.key)
        && !content_keys::is_key(&parsed.key)
    {
        return Err(unsupported(methods::SETTINGS_SET));
    }
    let library = open(path)?;
    if parsed.key == scrobble_settings::KEY_ENABLED {
        let enabled = parsed
            .value
            .as_bool()
            .ok_or_else(|| invalid("valor inválido para scrobble.enabled"))?;
        library
            .save_scrobble_enabled(enabled)
            .map_err(unavailable)?;
        let value = read(&library, &parsed.key)?;
        return encode(parsed.key, value);
    }
    if parsed.key == content_keys::KEY_ALLOW_EXPLICIT {
        let allowed = parsed
            .value
            .as_bool()
            .ok_or_else(|| invalid("valor inválido para content.allow_explicit"))?;
        library.save_allow_explicit(allowed).map_err(unavailable)?;
        let value = read(&library, &parsed.key)?;
        return encode(parsed.key, value);
    }
    if parsed.key == content_keys::KEY_BLOCKED_ARTISTS {
        let blocked = parsed
            .value
            .as_array()
            .ok_or_else(|| invalid("valor inválido para content.blocked_artists"))?;
        let mut artists = Vec::with_capacity(blocked.len());
        for entry in blocked {
            let entry = entry
                .as_str()
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .ok_or_else(|| invalid("valor inválido para content.blocked_artists"))?;
            artists.push(entry.to_string());
        }
        library
            .save_blocked_artists(&artists)
            .map_err(unavailable)?;
        let value = read(&library, &parsed.key)?;
        return encode(parsed.key, value);
    }
    let library = open(path)?;
    match parsed.key.as_str() {
        cover_settings::KEY_QUALITY => {
            if !parsed
                .value
                .as_str()
                .is_some_and(cover_settings::is_quality)
            {
                return Err(invalid("valor inválido para cover.quality"));
            }
            library
                .save_cover_quality(cover_settings::MAXIMUM)
                .map_err(unavailable)?;
        }
        cover_settings::KEY_CACHE_BUDGET_MB => {
            let budget = parsed
                .value
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| cover_settings::is_cache_budget_mb(*value))
                .ok_or_else(|| invalid("valor inválido para cover.cache_budget_mb"))?;
            library
                .save_cover_cache_budget_mb(budget)
                .map_err(unavailable)?;
        }
        _ => {
            let enabled = parsed
                .value
                .as_bool()
                .ok_or_else(|| invalid("valor inválido para cover.animated"))?;
            library.save_animated_covers(enabled).map_err(unavailable)?;
        }
    }
    let value = read(&library, &parsed.key)?;
    encode(parsed.key, value)
}

fn read(library: &Library, key: &str) -> Result<Value, ProtocolError> {
    match key {
        cover_settings::KEY_QUALITY => Ok(json!(cover_settings::MAXIMUM)),
        cover_settings::KEY_CACHE_BUDGET_MB => library
            .load_cover_cache_budget_mb()
            .map(|value| json!(value))
            .map_err(unavailable),
        scrobble_settings::KEY_ENABLED => library
            .load_scrobble_enabled()
            .map(|enabled| json!(enabled))
            .map_err(unavailable),
        content_keys::KEY_ALLOW_EXPLICIT => library
            .load_allow_explicit()
            .map(|allowed| json!(allowed))
            .map_err(unavailable),
        content_keys::KEY_BLOCKED_ARTISTS => library
            .load_blocked_artists()
            .map(|artists| json!(artists))
            .map_err(unavailable),
        _ => library
            .load_animated_covers()
            .map(|enabled| json!(enabled))
            .map_err(unavailable),
    }
}

fn encode(key: String, value: Value) -> Result<Value, ProtocolError> {
    serde_json::to_value(SettingsValue { key, value })
        .map_err(|_| ProtocolError::new(error_codes::INTERNAL, "configuração inválida"))
}

fn open(path: &Path) -> Result<Library, ProtocolError> {
    Library::open(path).map_err(unavailable)
}

fn unavailable(_: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::new(error_codes::INTERNAL, "configurações indisponíveis")
}

fn invalid(message: &str) -> ProtocolError {
    ProtocolError::new(error_codes::INVALID_REQUEST, message)
}

fn unsupported(method: &str) -> ProtocolError {
    ProtocolError::new(
        error_codes::UNSUPPORTED_METHOD,
        format!("método não suportado: {method}"),
    )
}
