use std::path::Path;

use serde_json::{json, Value};
use talune_library::Library;
use talune_protocol::payloads::{SettingsGetParams, SettingsSetParams, SettingsValue};
use talune_protocol::{cover_settings, error_codes, methods, ProtocolError};

pub fn dispatch(path: &Path, method: &str, params: &Value) -> Result<Value, ProtocolError> {
    match method {
        methods::SETTINGS_GET => get(path, params),
        methods::SETTINGS_SET => set(path, params),
        other => Err(unsupported(other)),
    }
}

pub fn cover_quality(path: Option<&Path>) -> String {
    path.and_then(|path| Library::open(path).ok())
        .and_then(|library| library.load_cover_quality().ok())
        .unwrap_or_else(|| cover_settings::DEFAULT_QUALITY.to_owned())
}

fn get(path: &Path, params: &Value) -> Result<Value, ProtocolError> {
    let parsed: SettingsGetParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid("key ausente"))?;
    if !cover_settings::is_key(&parsed.key) {
        return Err(unsupported(methods::SETTINGS_GET));
    }
    let library = open(path)?;
    let value = read(&library, &parsed.key)?;
    encode(parsed.key, value)
}

fn set(path: &Path, params: &Value) -> Result<Value, ProtocolError> {
    let parsed: SettingsSetParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid("key ou value ausente"))?;
    if !cover_settings::is_key(&parsed.key) {
        return Err(unsupported(methods::SETTINGS_SET));
    }
    let valid_quality = parsed
        .value
        .as_str()
        .filter(|quality| cover_settings::is_quality(quality));
    let library = open(path)?;
    match parsed.key.as_str() {
        cover_settings::KEY_QUALITY => {
            let quality =
                valid_quality.ok_or_else(|| invalid("valor inválido para cover.quality"))?;
            library.save_cover_quality(quality).map_err(unavailable)?;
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
    if key == cover_settings::KEY_QUALITY {
        library
            .load_cover_quality()
            .map(|quality| json!(quality))
            .map_err(unavailable)
    } else {
        library
            .load_animated_covers()
            .map(|enabled| json!(enabled))
            .map_err(unavailable)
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
