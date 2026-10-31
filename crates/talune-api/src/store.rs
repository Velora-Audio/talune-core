use crate::secret::SecretStore;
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
    load_tokens_with(&*crate::secret::default_store())
}

pub fn load_tokens_with(store: &dyn SecretStore) -> Result<Option<StoredTokens>> {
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
    save_tokens_with(&*crate::secret::default_store(), tokens)
}

pub fn save_tokens_with(store: &dyn SecretStore, tokens: &StoredTokens) -> Result<()> {
    let raw = serde_json::to_string(tokens)?;
    store.save(ACCOUNT, &raw)?;
    let path = token_path()?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    Ok(())
}

pub fn clear_tokens() -> Result<()> {
    clear_tokens_with(&*crate::secret::default_store())
}

pub fn clear_tokens_with(store: &dyn SecretStore) -> Result<()> {
    store.clear(ACCOUNT)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct MemoryStore {
        values: Mutex<HashMap<String, String>>,
    }

    impl SecretStore for MemoryStore {
        fn load(&self, account: &str) -> Result<Option<String>> {
            Ok(self.values.lock().unwrap().get(account).cloned())
        }

        fn save(&self, account: &str, value: &str) -> Result<()> {
            self.values
                .lock()
                .unwrap()
                .insert(account.to_string(), value.to_string());
            Ok(())
        }

        fn clear(&self, account: &str) -> Result<()> {
            self.values.lock().unwrap().remove(account);
            Ok(())
        }
    }

    fn sample() -> StoredTokens {
        StoredTokens {
            access_token: "access".to_string(),
            refresh_token: Some("refresh".to_string()),
            expires_at: now_secs() + 3600,
            token_type: "Bearer".to_string(),
            scope: None,
            client_id: "client".to_string(),
        }
    }

    #[test]
    fn injected_store_round_trips_without_default_store() {
        let store = MemoryStore {
            values: Mutex::new(HashMap::new()),
        };
        let tokens = sample();
        save_tokens_with(&store, &tokens).unwrap();
        let loaded = load_tokens_with(&store).unwrap().expect("tokens");
        assert_eq!(loaded.access_token, tokens.access_token);
        assert_eq!(loaded.refresh_token, tokens.refresh_token);
        clear_tokens_with(&store).unwrap();
        assert!(load_tokens_with(&store).unwrap().is_none());
    }
}
