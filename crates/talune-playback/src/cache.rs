use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&temporary, &path).with_context(|| format!("promover cache {}", path.display()))?;
    touch(&path);
    prune_to(max_bytes(), Some(&path))?;
    Ok(path)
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

    #[test]
    fn parses_cache_sizes() {
        assert_eq!(parse_bytes("1024"), Some(1024));
        assert_eq!(parse_bytes("2K"), Some(2048));
        assert_eq!(parse_bytes("3M"), Some(3 * 1024 * 1024));
        assert_eq!(parse_bytes("4G"), Some(4 * 1024 * 1024 * 1024));
        assert_eq!(parse_bytes("bogus"), None);
    }

    #[test]
    fn sanitizes_quality_in_key() {
        assert_eq!(key(42, "HI_RES/LOSSLESS"), "42-HI_RES_LOSSLESS");
    }
}
