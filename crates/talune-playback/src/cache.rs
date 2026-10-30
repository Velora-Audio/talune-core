use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const DEFAULT_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const AUDIO_EXTENSIONS: [&str; 2] = ["flac", "m4a"];

#[derive(Debug, Clone, Serialize)]
pub struct CacheStats {
    pub files: usize,
    pub bytes: u64,
    pub max_bytes: u64,
    pub oldest: Option<u64>,
    pub newest: Option<u64>,
}

pub fn dir() -> Result<PathBuf> {
    Ok(dirs::cache_dir()
        .ok_or_else(|| anyhow!("cache dir indisponível"))?
        .join("Talune"))
}

pub fn max_bytes() -> u64 {
    std::env::var("TALUNE_AUDIO_CACHE_BYTES")
        .ok()
        .and_then(|value| parse_bytes(&value))
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_BYTES)
}

fn parse_bytes(value: &str) -> Option<u64> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    let (number, multiplier) = match text.chars().last()?.to_ascii_uppercase() {
        'K' => (&text[..text.len() - 1], 1024u64),
        'M' => (&text[..text.len() - 1], 1024 * 1024),
        'G' => (&text[..text.len() - 1], 1024 * 1024 * 1024),
        'T' => (&text[..text.len() - 1], 1024 * 1024 * 1024 * 1024),
        _ => (text, 1),
    };
    number.trim().parse::<u64>().ok()?.checked_mul(multiplier)
}

fn key(track_id: i64, quality: &str) -> String {
    let quality: String = quality
        .chars()
        .map(|value| {
            if value.is_ascii_alphanumeric() || value == '-' || value == '_' {
                value
            } else {
                '_'
            }
        })
        .collect();
    format!("{track_id}-{quality}")
}

pub fn find(track_id: i64, quality: &str) -> Result<Option<PathBuf>> {
    let base = key(track_id, quality);
    let root = dir()?;
    for extension in AUDIO_EXTENSIONS {
        let candidate = root.join(format!("{base}.{extension}"));
        if candidate.is_file() && fs::metadata(&candidate)?.len() > 0 {
            touch(&candidate);
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

pub fn store(track_id: i64, quality: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf> {
    let extension = extension
        .chars()
        .filter(|value| value.is_ascii_alphanumeric())
        .collect::<String>();
    if extension.is_empty() {
        return Err(anyhow!("extensão de cache inválida"));
    }
    let root = dir()?;
    fs::create_dir_all(&root)?;
    let path = root.join(format!("{}.{}", key(track_id, quality), extension));
    let temporary = root.join(format!(
        ".{}.{}.{}.part",
        key(track_id, quality),
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    ));
    fs::write(&temporary, bytes).context("gravar cache temporário")?;
    fs::rename(&temporary, &path).with_context(|| format!("promover cache {}", path.display()))?;
    touch(&path);
    prune_to(max_bytes(), Some(&path))?;
    Ok(path)
}

pub struct PartWriter {
    path: PathBuf,
    key: String,
    file: Option<fs::File>,
    expected: usize,
    written: usize,
    valid: bool,
    finished: bool,
}

impl PartWriter {
    pub fn new(track_id: i64, actual_quality: &str, expected_segments: usize) -> Result<Self> {
        if expected_segments == 0 {
            return Err(anyhow!("cache sem segmentos"));
        }
        let root = dir()?;
        fs::create_dir_all(&root)?;
        let key = key(track_id, actual_quality);
        let path = root.join(format!(
            ".{}.{}.{}.part",
            key,
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("criar cache parcial {}", path.display()))?;
        Ok(Self {
            path,
            key,
            file: Some(file),
            expected: expected_segments,
            written: 0,
            valid: true,
            finished: false,
        })
    }

    pub fn append(&mut self, bytes: &[u8]) -> Result<()> {
        if !self.valid {
            return Err(anyhow!("cache parcial inválido"));
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| anyhow!("cache parcial fechado"))?;
        file.write_all(bytes).context("gravar cache parcial")?;
        self.written += 1;
        Ok(())
    }

    pub fn invalidate(&mut self) {
        self.valid = false;
        self.finished = true;
        self.file = None;
        let _ = fs::remove_file(&self.path);
    }

    pub fn commit(mut self, extension: &str) -> Result<PathBuf> {
        if !self.valid || self.written != self.expected {
            self.invalidate();
            return Err(anyhow!(
                "cache parcial incompleto: {}/{}",
                self.written,
                self.expected
            ));
        }
        let extension = extension
            .chars()
            .filter(|value| value.is_ascii_alphanumeric())
            .collect::<String>();
        if extension.is_empty() {
            self.invalidate();
            return Err(anyhow!("extensão de cache inválida"));
        }
        self.file = None;
        let path = dir()?.join(format!("{}.{}", self.key, extension));
        fs::rename(&self.path, &path)
            .with_context(|| format!("promover cache {}", path.display()))?;
        self.finished = true;
        touch(&path);
        prune_to(max_bytes(), Some(&path))?;
        Ok(path)
    }
}

impl Drop for PartWriter {
    fn drop(&mut self) {
        if !self.finished {
            self.file = None;
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub fn cleanup_parts(max_age: Duration) -> Result<usize> {
    let root = dir()?;
    if !root.is_dir() {
        return Ok(0);
    }
    let now = SystemTime::now();
    let current = std::process::id().to_string();
    let mut removed = 0usize;
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let path = entry.path();
        let is_part = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.starts_with('.') && name.ends_with(".part"))
            .unwrap_or(false);
        if !is_part {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if name.split('.').any(|part| part == current) {
            continue;
        }
        let metadata = entry.metadata()?;
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if now.duration_since(modified).unwrap_or_default() < max_age {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn stats() -> Result<CacheStats> {
    let root = dir()?;
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut oldest: Option<u64> = None;
    let mut newest: Option<u64> = None;
    if root.is_dir() {
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            if !is_audio(&path) {
                continue;
            }
            let metadata = entry.metadata()?;
            if metadata.len() == 0 {
                continue;
            }
            files += 1;
            bytes = bytes.saturating_add(metadata.len());
            let modified = modified_secs(&metadata);
            oldest = Some(oldest.map_or(modified, |value| value.min(modified)));
            newest = Some(newest.map_or(modified, |value| value.max(modified)));
        }
    }
    Ok(CacheStats {
        files,
        bytes,
        max_bytes: max_bytes(),
        oldest,
        newest,
    })
}

pub fn prune() -> Result<(usize, u64)> {
    prune_to(max_bytes(), None)
}

pub fn clear() -> Result<usize> {
    let root = dir()?;
    let mut removed = 0usize;
    if root.is_dir() {
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if is_audio(&path) && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

fn prune_to(max: u64, keep: Option<&Path>) -> Result<(usize, u64)> {
    let root = dir()?;
    if !root.is_dir() {
        return Ok((0, 0));
    }
    let mut entries = Vec::new();
    let mut total = keep
        .and_then(|path| fs::metadata(path).ok())
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        if !is_audio(&path) || keep.is_some_and(|keep| keep == path) {
            continue;
        }
        let metadata = entry.metadata()?;
        total = total.saturating_add(metadata.len());
        entries.push((modified_secs(&metadata), metadata.len(), path));
    }
    entries.sort_by_key(|(modified, _, _)| *modified);
    let mut removed = 0usize;
    let mut freed = 0u64;
    for (_, length, path) in entries {
        if total <= max {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(length);
            freed = freed.saturating_add(length);
            removed += 1;
        }
    }
    Ok((removed, freed))
}

fn touch(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| AUDIO_EXTENSIONS.contains(&extension))
}

fn modified_secs(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|value| value.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    static CACHE_LOCK: Mutex<()> = Mutex::new(());

    fn lock() -> MutexGuard<'static, ()> {
        CACHE_LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[test]
    fn parses_cache_sizes() {
        let _guard = lock();
        assert_eq!(parse_bytes("1024"), Some(1024));
        assert_eq!(parse_bytes("2K"), Some(2048));
        assert_eq!(parse_bytes("3M"), Some(3 * 1024 * 1024));
        assert_eq!(parse_bytes("4G"), Some(4 * 1024 * 1024 * 1024));
        assert_eq!(parse_bytes("bogus"), None);
    }

    #[test]
    fn sanitizes_quality_in_key() {
        let _guard = lock();
        assert_eq!(key(42, "HI_RES/LOSSLESS"), "42-HI_RES_LOSSLESS");
    }

    #[test]
    fn commit_promotes_complete_part_to_final_cache() {
        let _guard = lock();
        let track = -999_999_997i64;
        let mut writer = PartWriter::new(track, "LOSSLESS", 3).unwrap();
        writer.append(b"init").unwrap();
        writer.append(b"seg0").unwrap();
        writer.append(b"seg1").unwrap();
        let path = writer.commit("m4a").unwrap();
        assert!(path.is_file());
        assert_eq!(find(track, "LOSSLESS").unwrap(), Some(path.clone()));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn incomplete_part_is_discarded() {
        let _guard = lock();
        let track = -999_999_996i64;
        let mut writer = PartWriter::new(track, "LOSSLESS", 3).unwrap();
        writer.append(b"init").unwrap();
        writer.append(b"seg0").unwrap();
        assert!(writer.commit("m4a").is_err());
        assert!(find(track, "LOSSLESS").unwrap().is_none());
    }

    #[test]
    fn aborted_part_is_never_found_by_cache_find() {
        let _guard = lock();
        let track = -999_999_995i64;
        let root = dir().unwrap();
        fs::create_dir_all(&root).unwrap();
        for entry in fs::read_dir(&root).unwrap().filter_map(|entry| entry.ok()) {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.contains(&format!("{track}-")))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        let mut writer = PartWriter::new(track, "LOSSLESS", 3).unwrap();
        writer.append(b"init").unwrap();
        writer.append(b"seg0").unwrap();
        writer.invalidate();
        assert!(find(track, "LOSSLESS").unwrap().is_none());
        let leftovers = fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.contains(&format!("{track}-")))
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn cleanup_ignores_recent_and_live_parts() {
        let _guard = lock();
        let root = dir().unwrap();
        fs::create_dir_all(&root).unwrap();
        let live = root.join(format!(".live.{}.0.part", std::process::id()));
        let recent = root.join(".recent.999999999.0.part");
        fs::write(&live, b"x").unwrap();
        fs::write(&recent, b"x").unwrap();
        cleanup_parts(Duration::from_secs(3600)).unwrap();
        assert!(live.is_file());
        assert!(recent.is_file());
        let _ = fs::remove_file(live);
        let _ = fs::remove_file(recent);
    }

    #[test]
    fn cleanup_removes_old_dead_parts() {
        let _guard = lock();
        let root = dir().unwrap();
        fs::create_dir_all(&root).unwrap();
        let old = root.join(".old.999999999.0.part");
        fs::write(&old, b"x").unwrap();
        let file = fs::OpenOptions::new().write(true).open(&old).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        cleanup_parts(Duration::from_secs(3600)).unwrap();
        assert!(!old.exists());
    }
}
