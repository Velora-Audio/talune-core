use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: u64,
    pub token_type: String,
    pub scope: Option<String>,
    pub client_id: String,
}

impl StoredTokens {
    pub fn expires_in(&self) -> i64 {
        self.expires_at as i64 - now_secs() as i64
    }

    pub fn is_expired(&self) -> bool {
        self.expires_in() < 60
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn token_path() -> Result<PathBuf> {
    let base = dirs::config_dir().ok_or_else(|| anyhow!("config dir indisponível"))?;
    Ok(base.join("Talune").join("tokens.json"))
}

const ACCOUNT: &str = "tokens";

pub fn load_tokens() -> Result<Option<StoredTokens>> {
    let store = crate::secret::default_store();
    if let Some(raw) = store.load(ACCOUNT)? {
        if let Ok(tokens) = serde_json::from_str::<StoredTokens>(&raw) {
            return Ok(Some(tokens));
        }
    }
    let path = token_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).context("ler tokens")?;
    let tokens: StoredTokens = serde_json::from_str(&raw).context("parse tokens")?;
    if store.save(ACCOUNT, &raw).is_ok() {
        let _ = fs::remove_file(&path);
    }
    Ok(Some(tokens))
}

pub fn save_tokens(tokens: &StoredTokens) -> Result<()> {
    let raw = serde_json::to_string(tokens)?;
    let store = crate::secret::default_store();
    store.save(ACCOUNT, &raw)?;
    let path = token_path()?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    Ok(())
}

pub fn clear_tokens() -> Result<()> {
    crate::secret::default_store().clear(ACCOUNT)?;
    let path = token_path()?;
    if path.exists() {
        fs::remove_file(path).context("remover tokens")?;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<u64>,
    pub token_type: Option<String>,
    pub scope: Option<String>,
}
