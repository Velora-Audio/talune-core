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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DefaultStoreKind {
    Keychain,
    SecretService,
    File,
}

fn select_default_store(os: &str, secret_tool_available: bool) -> DefaultStoreKind {
    if os == "macos" {
        DefaultStoreKind::Keychain
    } else if os == "linux" && secret_tool_available {
        DefaultStoreKind::SecretService
    } else {
        DefaultStoreKind::File
    }
}

fn secret_tool_available() -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        if dir.as_os_str().is_empty() {
            return false;
        }
        let candidate = dir.join("secret-tool");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            candidate.is_file()
                && candidate
                    .metadata()
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            candidate.is_file()
        }
    })
}

pub fn default_store() -> Arc<dyn SecretStore> {
    match select_default_store(std::env::consts::OS, secret_tool_available()) {
        DefaultStoreKind::Keychain => Arc::new(KeychainStore),
        DefaultStoreKind::SecretService => Arc::new(SecretServiceStore::default()),
        DefaultStoreKind::File => Arc::new(FileStore),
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

#[derive(Default)]
struct SecretServiceStore {
    legacy_dir: Option<PathBuf>,
}

impl SecretServiceStore {
    fn legacy_path(&self, account: &str) -> Option<PathBuf> {
        let base = match &self.legacy_dir {
            Some(dir) => dir.clone(),
            None => dirs::config_dir()?,
        };
        Some(base.join("Talune").join(format!("{account}.secret")))
    }

    fn read_legacy_once(&self, account: &str) -> Option<String> {
        let path = self.legacy_path(account)?;
        if !path.exists() {
            return None;
        }
        fs::read_to_string(path).ok()
    }
}

impl SecretStore for SecretServiceStore {
    fn load(&self, account: &str) -> Result<Option<String>> {
        let output = Command::new("secret-tool")
            .args(["lookup", "service", SERVICE, "account", account])
            .output();
        let output = match output {
            Ok(output) => output,
            Err(_) => return Ok(self.read_legacy_once(account)),
        };
        if output.status.success() {
            let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !value.is_empty() {
                return Ok(Some(value));
            }
        }
        Ok(self.read_legacy_once(account))
    }

    fn save(&self, account: &str, value: &str) -> Result<()> {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = Command::new("secret-tool")
            .args([
                "store", "--label", SERVICE, "service", SERVICE, "account", account,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("cofre indisponível")?;
        child
            .stdin
            .as_mut()
            .context("cofre indisponível")?
            .write_all(value.as_bytes())
            .context("cofre indisponível")?;
        let status = child.wait().context("cofre indisponível")?;
        if !status.success() {
            return Err(anyhow::anyhow!("cofre recusou gravar {account}"));
        }
        Ok(())
    }

    fn clear(&self, account: &str) -> Result<()> {
        use std::process::Stdio;
        let _ = Command::new("secret-tool")
            .args(["clear", "service", SERVICE, "account", account])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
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
    use super::SecretServiceStore;
    use super::SecretStore;
    use super::{select_default_store, DefaultStoreKind};

    #[test]
    fn file_store_round_trip() {
        let store = FileStore;
        let account = "talune-test-secret";
        store.save(account, "value").unwrap();
        assert_eq!(store.load(account).unwrap().as_deref(), Some("value"));
        store.clear(account).unwrap();
        assert!(store.load(account).unwrap().is_none());
    }

    #[test]
    fn linux_prefers_secret_service_when_tool_available() {
        assert_eq!(
            select_default_store("linux", true),
            DefaultStoreKind::SecretService
        );
        assert_eq!(select_default_store("linux", false), DefaultStoreKind::File);
    }

    #[test]
    fn selection_keeps_macos_keychain_and_other_platforms_on_file() {
        assert_eq!(
            select_default_store("macos", true),
            DefaultStoreKind::Keychain
        );
        assert_eq!(
            select_default_store("macos", false),
            DefaultStoreKind::Keychain
        );
        assert_eq!(
            select_default_store("windows", true),
            DefaultStoreKind::File
        );
        assert_eq!(
            select_default_store("windows", false),
            DefaultStoreKind::File
        );
    }

    #[test]
    fn secret_service_load_falls_back_to_legacy_file_once() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("talune-secret-{}-{nanos}", std::process::id()));
        let account = format!("talune-test-migration-{}-{nanos}", std::process::id());
        std::fs::create_dir_all(dir.join("Talune")).unwrap();
        std::fs::write(
            dir.join("Talune").join(format!("{account}.secret")),
            "legacy-value",
        )
        .unwrap();
        let store = SecretServiceStore {
            legacy_dir: Some(dir.clone()),
        };
        assert_eq!(
            store.load(&account).unwrap().as_deref(),
            Some("legacy-value")
        );
        assert!(dir
            .join("Talune")
            .join(format!("{account}.secret"))
            .exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
