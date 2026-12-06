use crate::store::{now_secs, StoredTokens};
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use regex::Regex;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

const MAX_SESSION_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub fn find_desktop_token() -> Result<StoredTokens> {
    let dir =
        locate_indexeddb().ok_or_else(|| anyhow!("IndexedDB do TIDAL desktop não encontrado"))?;
    let pattern = Regex::new(r"eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}")?;
    let now = now_secs();
    let mut best: Option<(u64, StoredTokens)> = None;

    for entry in fs::read_dir(&dir).with_context(|| format!("ler {}", dir.display()))? {
        let path = entry?.path();
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if extension != "log" && extension != "ldb" {
            continue;
        }
        let bytes = match fs::metadata(&path) {
            Ok(metadata) if metadata.len() <= MAX_SESSION_FILE_BYTES => match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            },
            _ => continue,
        };
        let text = String::from_utf8_lossy(&bytes);
        for found in pattern.find_iter(&text) {
            if let Some((expires_at, at, tokens)) = parse_jwt(found.as_str(), now) {
                if best
                    .as_ref()
                    .map(|(exp, _)| expires_at > *exp)
                    .unwrap_or(true)
                {
                    best = Some((expires_at, tokens));
                }
                let _ = at;
            }
        }
    }

    best.map(|(_, tokens)| tokens)
        .ok_or_else(|| anyhow!("nenhum token INTERNAL válido no IndexedDB"))
}

fn parse_jwt(token: &str, now: u64) -> Option<(u64, String, StoredTokens)> {
    let payload = token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let json: Value = serde_json::from_slice(&decoded).ok()?;
    let expires_at = json.get("exp")?.as_u64()?;
    if expires_at <= now {
        return None;
    }
    let at = json.get("at")?.as_str()?.to_string();
    if at != "INTERNAL" && at != "PARTNER" {
        return None;
    }
    let client_id = match json.get("cid") {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        _ => String::new(),
    };
    Some((
        expires_at,
        at,
        StoredTokens {
            access_token: token.to_string(),
            refresh_token: None,
            expires_at,
            token_type: "Bearer".to_string(),
            scope: Some(
                json.get("scope")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .to_string(),
            ),
            client_id,
            client_unique_key: None,
        },
    ))
}

fn locate_indexeddb() -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(config) = dirs::config_dir() {
        roots.push(config.join("TIDAL").join("IndexedDB"));
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = dirs::home_dir() {
            roots.push(
                home.join("Library")
                    .join("Application Support")
                    .join("TIDAL")
                    .join("IndexedDB"),
            );
        }
    }
    if let Some(data) = dirs::data_dir() {
        roots.push(data.join("TIDAL").join("IndexedDB"));
    }

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && path
                    .file_name()
                    .and_then(|v| v.to_str())
                    .map(|v| v.contains("indexeddb.leveldb"))
                    .unwrap_or(false)
            {
                return Some(path);
            }
        }
    }
    None
}
