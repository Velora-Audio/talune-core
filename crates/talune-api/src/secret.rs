use anyhow::{Context, Result};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

pub trait SecretStore: Send + Sync {
    fn load(&self, account: &str) -> Result<Option<String>>;
    fn save(&self, account: &str, value: &str) -> Result<()>;
    fn clear(&self, account: &str) -> Result<()>;
}

pub fn default_store() -> Arc<dyn SecretStore> {
    if cfg!(target_os = "macos") {
        Arc::new(KeychainStore)
    } else {
        Arc::new(FileStore)
    }
}

struct KeychainStore;

const SERVICE: &str = "Talune";

impl SecretStore for KeychainStore {
    fn load(&self, account: &str) -> Result<Option<String>> {
        let output = Command::new("security")
            .args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"])
            .output();
        let output = match output {
            Ok(output) => output,
            Err(_) => return Ok(None),
        };
        if !output.status.success() {
            return Ok(None);
        }
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if value.is_empty() {
            Ok(None)
        } else {
            Ok(Some(value))
        }
    }

    fn save(&self, account: &str, value: &str) -> Result<()> {
        let status = Command::new("security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                SERVICE,
                "-a",
                account,
                "-w",
                value,
            ])
            .status()
            .context("keychain indisponível")?;
        if !status.success() {
            return Err(anyhow::anyhow!("keychain recusou gravar {account}"));
        }
        Ok(())
    }

    fn clear(&self, account: &str) -> Result<()> {
        let _ = Command::new("security")
            .args(["delete-generic-password", "-s", SERVICE, "-a", account])
            .status();
        Ok(())
    }
}

struct FileStore;

impl FileStore {
    fn path(&self, account: &str) -> Result<PathBuf> {
        let base = dirs::config_dir().ok_or_else(|| anyhow::anyhow!("config dir indisponível"))?;
        Ok(base.join("Talune").join(format!("{account}.secret")))
    }
}

#[doc(hidden)]
pub fn file_store() -> Arc<dyn SecretStore> {
    Arc::new(FileStore)
}

impl SecretStore for FileStore {
    fn load(&self, account: &str) -> Result<Option<String>> {
        let path = self.path(account)?;
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(fs::read_to_string(path).context("ler segredo")?))
    }

    fn save(&self, account: &str, value: &str) -> Result<()> {
        let path = self.path(account)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).context("criar config dir")?;
        }
        fs::write(&path, value).context("gravar segredo")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn clear(&self, account: &str) -> Result<()> {
        let path = self.path(account)?;
        if path.exists() {
            fs::remove_file(path).context("remover segredo")?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod memory {
    use super::SecretStore;
    use anyhow::Result;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    pub(crate) struct MemoryStore {
        values: Mutex<HashMap<String, String>>,
        pub(crate) loads: AtomicUsize,
        pub(crate) saves: AtomicUsize,
        pub(crate) clears: AtomicUsize,
    }

    impl MemoryStore {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        pub(crate) fn put(&self, account: &str, value: &str) {
            self.values
                .lock()
                .expect("memory store")
                .insert(account.to_string(), value.to_string());
        }

        pub(crate) fn raw(&self, account: &str) -> Option<String> {
            self.values
                .lock()
                .expect("memory store")
                .get(account)
                .cloned()
        }
    }

    impl SecretStore for MemoryStore {
        fn load(&self, account: &str) -> Result<Option<String>> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .values
                .lock()
                .expect("memory store")
                .get(account)
                .cloned())
        }

        fn save(&self, account: &str, value: &str) -> Result<()> {
            self.saves.fetch_add(1, Ordering::SeqCst);
            self.values
                .lock()
                .expect("memory store")
                .insert(account.to_string(), value.to_string());
            Ok(())
        }

        fn clear(&self, account: &str) -> Result<()> {
            self.clears.fetch_add(1, Ordering::SeqCst);
            self.values.lock().expect("memory store").remove(account);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FileStore;
    use super::SecretStore;

    #[test]
    fn file_store_round_trip() {
        let store = FileStore;
        let account = "talune-test-secret";
        store.save(account, "value").unwrap();
        assert_eq!(store.load(account).unwrap().as_deref(), Some("value"));
        store.clear(account).unwrap();
        assert!(store.load(account).unwrap().is_none());
    }
}
