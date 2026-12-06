use crate::secret::SecretStore;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: u64,
    pub token_type: String,
    pub scope: Option<String>,
    pub client_id: String,
    /// `client_unique_key` do login PKCE, necessario no refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_unique_key: Option<String>,
}

impl StoredTokens {
    pub fn expires_in(&self) -> i64 {
        self.expires_at as i64 - now_secs() as i64
    }

    pub fn has_access_token(&self) -> bool {
        !self.access_token.is_empty()
    }

    pub fn is_expired(&self) -> bool {
        !self.has_access_token() || self.expires_in() < 60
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

pub(crate) const ACCOUNT: &str = "tokens";

#[derive(Debug, Serialize, Deserialize)]
struct VaultTokens {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: u64,
    #[serde(default = "default_token_type")]
    token_type: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_unique_key: Option<String>,
}

fn default_token_type() -> String {
    "Bearer".to_string()
}

impl VaultTokens {
    fn from_tokens(tokens: &StoredTokens) -> Self {
        let access_token = if tokens.refresh_token.is_some() {
            String::new()
        } else {
            tokens.access_token.clone()
        };
        Self {
            access_token,
            refresh_token: tokens.refresh_token.clone(),
            expires_at: tokens.expires_at,
            token_type: tokens.token_type.clone(),
            scope: tokens.scope.clone(),
            client_id: tokens.client_id.clone(),
            client_unique_key: tokens.client_unique_key.clone(),
        }
    }

    fn into_tokens(self) -> StoredTokens {
        StoredTokens {
            access_token: self.access_token,
            refresh_token: self.refresh_token,
            expires_at: self.expires_at,
            token_type: self.token_type,
            scope: self.scope,
            client_id: self.client_id,
            client_unique_key: self.client_unique_key,
        }
    }
}

fn parse_tokens(raw: &str) -> Result<StoredTokens> {
    let tokens: VaultTokens = serde_json::from_str(raw)?;
    Ok(tokens.into_tokens())
}

fn remove_legacy(path: &Path) -> Result<()> {
    if path.exists() {
        fs::remove_file(path).context("remover tokens legados")?;
    }
    Ok(())
}

#[deprecated(note = "use load_tokens_with with the platform SecretStore")]
pub fn load_tokens() -> Result<Option<StoredTokens>> {
    load_tokens_with(&*crate::secret::default_store())
}

pub fn load_tokens_with(store: &dyn SecretStore) -> Result<Option<StoredTokens>> {
    load_tokens_from(store, &token_path()?)
}

pub(crate) fn load_tokens_from(
    store: &dyn SecretStore,
    path: &Path,
) -> Result<Option<StoredTokens>> {
    let mut vault_error = None;
    if let Some(raw) = store.load(ACCOUNT)? {
        match parse_tokens(&raw) {
            Ok(tokens) => {
                remove_legacy(path)?;
                return Ok(Some(tokens));
            }
            Err(error) => vault_error = Some(error),
        }
    }

    if path.exists() {
        let raw = fs::read_to_string(path).context("ler tokens legados")?;
        let tokens = parse_tokens(&raw).context("parse tokens legados")?;
        save_tokens_to(store, path, &tokens)?;
        return Ok(Some(tokens));
    }

    if let Some(error) = vault_error {
        return Err(anyhow!("cofre de tokens corrompido: {error}"));
    }
    Ok(None)
}

#[deprecated(note = "use save_tokens_with with the platform SecretStore")]
pub fn save_tokens(tokens: &StoredTokens) -> Result<()> {
    save_tokens_with(&*crate::secret::default_store(), tokens)
}

pub fn save_tokens_with(store: &dyn SecretStore, tokens: &StoredTokens) -> Result<()> {
    save_tokens_to(store, &token_path()?, tokens)
}

pub(crate) fn save_tokens_to(
    store: &dyn SecretStore,
    path: &Path,
    tokens: &StoredTokens,
) -> Result<()> {
    let raw = serde_json::to_string(&VaultTokens::from_tokens(tokens))?;
    store.save(ACCOUNT, &raw)?;
    remove_legacy(path)
}

#[deprecated(note = "use clear_tokens_with with the platform SecretStore")]
pub fn clear_tokens() -> Result<()> {
    clear_tokens_with(&*crate::secret::default_store())
}

pub fn clear_tokens_with(store: &dyn SecretStore) -> Result<()> {
    clear_tokens_at(store, &token_path()?)
}

pub(crate) fn clear_tokens_at(store: &dyn SecretStore, path: &Path) -> Result<()> {
    let stored = store.clear(ACCOUNT);
    let legacy = remove_legacy(path);
    stored?;
    legacy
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
    use crate::secret::memory::MemoryStore;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample() -> StoredTokens {
        StoredTokens {
            access_token: "access-secret".to_string(),
            refresh_token: Some("refresh-secret".to_string()),
            expires_at: now_secs() + 3600,
            token_type: "Bearer".to_string(),
            scope: None,
            client_id: "client".to_string(),
            client_unique_key: None,
        }
    }

    fn legacy() -> StoredTokens {
        StoredTokens {
            access_token: "legacy-access".to_string(),
            refresh_token: None,
            expires_at: now_secs() + 3600,
            token_type: "Bearer".to_string(),
            scope: None,
            client_id: "client".to_string(),
            client_unique_key: None,
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "talune-store-{name}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    fn write_legacy(path: &Path, tokens: &StoredTokens) {
        fs::write(path, serde_json::to_string(tokens).unwrap()).unwrap();
    }

    #[test]
    fn injected_store_round_trips_without_default_store() {
        let store = MemoryStore::new();
        let path = temp_path("round-trip");
        let tokens = sample();
        save_tokens_to(&store, &path, &tokens).unwrap();
        let loaded = load_tokens_from(&store, &path).unwrap().expect("tokens");
        assert_eq!(loaded.refresh_token, tokens.refresh_token);
        assert!(!loaded.has_access_token());
        clear_tokens_at(&store, &path).unwrap();
        assert!(load_tokens_from(&store, &path).unwrap().is_none());
    }

    #[test]
    fn refreshable_tokens_do_not_persist_the_access_token() {
        let store = MemoryStore::new();
        let path = temp_path("no-access");
        save_tokens_to(&store, &path, &sample()).unwrap();
        let raw = store.raw(ACCOUNT).expect("vault");
        assert!(!raw.contains("access-secret"), "{raw}");
        assert!(raw.contains("refresh-secret"), "{raw}");
    }

    #[test]
    fn tokens_without_refresh_keep_the_access_token_for_legacy_sessions() {
        let store = MemoryStore::new();
        let path = temp_path("legacy-access");
        save_tokens_to(&store, &path, &legacy()).unwrap();
        let raw = store.raw(ACCOUNT).expect("vault");
        assert!(raw.contains("legacy-access"), "{raw}");
        let loaded = load_tokens_from(&store, &path).unwrap().expect("tokens");
        assert_eq!(loaded.access_token, "legacy-access");
    }

    #[test]
    fn legacy_file_is_migrated_and_removed() {
        let store = MemoryStore::new();
        let path = temp_path("migrate");
        write_legacy(&path, &sample());
        let loaded = load_tokens_from(&store, &path).unwrap().expect("tokens");
        assert_eq!(loaded.refresh_token.as_deref(), Some("refresh-secret"));
        assert!(!path.exists());
        assert!(store.raw(ACCOUNT).is_some());
    }

    #[test]
    fn corrupt_vault_recovers_from_a_valid_legacy_file() {
        let store = MemoryStore::new();
        store.put(ACCOUNT, "not-json");
        let path = temp_path("recover");
        write_legacy(&path, &sample());
        let loaded = load_tokens_from(&store, &path).unwrap().expect("tokens");
        assert_eq!(loaded.refresh_token.as_deref(), Some("refresh-secret"));
        assert!(!path.exists());
        assert!(store
            .raw(ACCOUNT)
            .expect("vault")
            .contains("refresh-secret"));
    }

    #[test]
    fn corrupt_vault_without_a_legacy_file_is_an_error() {
        let store = MemoryStore::new();
        store.put(ACCOUNT, "not-json");
        let path = temp_path("corrupt");
        let error = load_tokens_from(&store, &path).unwrap_err();
        assert!(error.to_string().contains("cofre"), "{error}");
    }

    #[test]
    fn saving_removes_a_stale_legacy_file() {
        let store = MemoryStore::new();
        let path = temp_path("stale");
        write_legacy(&path, &legacy());
        save_tokens_to(&store, &path, &sample()).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn clearing_removes_the_vault_and_the_legacy_file() {
        let store = MemoryStore::new();
        let path = temp_path("clear");
        save_tokens_to(&store, &path, &sample()).unwrap();
        write_legacy(&path, &legacy());
        clear_tokens_at(&store, &path).unwrap();
        assert!(store.raw(ACCOUNT).is_none());
        assert!(!path.exists());
    }
}
