//! Tocadas recentemente para o shuffle não repetir (onda 3C).
//!
//! Espelha `tidal_engine/recent.rs` (`recent_plays.json`) do TidalFast com o
//! recorte da tarefa: lista única por conta (sem fatiar por contexto), no
//! máximo [`RECENT_PLAYS_CAP`] entradas e [`RECENT_PLAYS_TTL_DAYS`] dias de
//! vida, em arquivo JSON ao lado dos dados do app, escrito de forma atômica
//! (temporário + rename). Falha de leitura volta vazio (fail-open): o shuffle
//! perde a memória, não a fila.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::dedupe::RecordingMeta;

/// Tocadas lembradas (200, como o `ALL`/`PER_CONTEXT` do TidalFast).
pub const RECENT_PLAYS_CAP: usize = 200;
/// Vida máxima de uma entrada em dias (200).
pub const RECENT_PLAYS_TTL_DAYS: u64 = 200;
const SECONDS_PER_DAY: u64 = 24 * 60 * 60;
const FILE_VERSION: u32 = 1;

/// Uma faixa tocada: o id decide repetição exata, a chave decide regravação
/// (outro id/álbum da mesma música).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub track_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Segundos Unix de quando tocou.
    pub played_at: u64,
}

impl RecentEntry {
    pub fn new(track_id: i64, meta: RecordingMeta, played_at: u64) -> Self {
        Self {
            track_id,
            isrc: meta.isrc.filter(|isrc| !isrc.trim().is_empty()),
            title: meta.title.filter(|title| !title.trim().is_empty()),
            artist: meta.artist.filter(|artist| !artist.trim().is_empty()),
            duration_ms: meta.duration_ms,
            played_at,
        }
    }

    pub fn meta(&self) -> RecordingMeta {
        RecordingMeta {
            isrc: self.isrc.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            duration_ms: self.duration_ms,
        }
    }

    pub fn window_entry(&self) -> crate::dedupe::WindowEntry {
        crate::dedupe::WindowEntry {
            track_id: self.track_id,
            meta: self.meta(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    entries: Vec<RecentEntry>,
}

/// Tocadas recentes em memória (mais antiga primeiro).
#[derive(Debug, Default)]
pub struct RecentPlays {
    entries: Vec<RecentEntry>,
}

impl RecentPlays {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[RecentEntry] {
        &self.entries
    }

    /// Registra uma tocada e poda além do teto (as mais antigas saem).
    pub fn record(&mut self, entry: RecentEntry) {
        self.entries.push(entry);
        self.prune_cap();
    }

    fn prune_cap(&mut self) {
        if self.entries.len() > RECENT_PLAYS_CAP {
            let overflow = self.entries.len() - RECENT_PLAYS_CAP;
            self.entries.drain(..overflow);
        }
    }

    /// Descarta entradas mais velhas que o TTL em relação a `now_secs`.
    pub fn prune_expired(&mut self, now_secs: u64) {
        let ttl = RECENT_PLAYS_TTL_DAYS.saturating_mul(SECONDS_PER_DAY);
        let cutoff = now_secs.saturating_sub(ttl);
        self.entries.retain(|entry| entry.played_at >= cutoff);
    }

    /// Janela de não-repetição (últimas 50 tocadas).
    pub fn window(&self) -> &[RecentEntry] {
        let start = self
            .entries
            .len()
            .saturating_sub(crate::dedupe::NO_REPEAT_WINDOW);
        &self.entries[start..]
    }

    /// Lê do disco (ausente/corrompido volta vazio) e poda pelo TTL.
    pub fn load(path: &Path) -> Self {
        let mut recent = Self::default();
        let Ok(bytes) = std::fs::read(path) else {
            return recent;
        };
        let Ok(stored) = serde_json::from_slice::<Stored>(&bytes) else {
            return recent;
        };
        recent.entries = stored.entries;
        recent.prune_cap();
        recent.prune_expired(now_secs());
        recent
    }

    /// Grava de forma atômica (temporário + rename), criando os pais.
    pub fn save_atomic(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let stored = Stored {
            version: FILE_VERSION,
            entries: self.entries.clone(),
        };
        let bytes = serde_json::to_vec(&stored)?;
        let tmp = tmp_path(path);
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_owned())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Segundos Unix de agora (0 quando o relógio falha).
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// `recent-plays-{uid}.json` no diretório de dados (`Talune/`), por conta.
/// O uid é higienizado (só `[A-Za-z0-9._-]`) para nunca escapar do diretório.
pub fn recent_plays_path_for_user(data_dir: &Path, uid: &str) -> PathBuf {
    let safe: String = uid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = if safe.is_empty() {
        "_".to_string()
    } else {
        safe
    };
    data_dir
        .join("Talune")
        .join(format!("recent-plays-{safe}.json"))
}

/// Irmão do arquivo da biblioteca: `library-{uid}.sqlite` vira
/// `recent-plays-{uid}.json` no mesmo diretório (para qualquer outro nome,
/// `recent-plays.json` no mesmo diretório).
pub fn recent_plays_path_sibling_of(library_path: &Path) -> PathBuf {
    let dir = library_path.parent();
    let name = library_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let sibling = name
        .strip_prefix("library-")
        .and_then(|rest| rest.strip_suffix(".sqlite"))
        .map(|uid| format!("recent-plays-{uid}.json"))
        .unwrap_or_else(|| "recent-plays.json".to_string());
    match dir {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(sibling),
        _ => PathBuf::from(sibling),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, played_at: u64) -> RecentEntry {
        RecentEntry::new(
            id,
            RecordingMeta {
                isrc: Some(format!("ISRC{id}")),
                title: Some(format!("Song {id}")),
                artist: Some("Band".to_string()),
                duration_ms: Some(200_000),
            },
            played_at,
        )
    }

    #[test]
    fn record_keeps_the_last_200() {
        let mut recent = RecentPlays::new();
        for id in 0..250 {
            recent.record(entry(id, 1_700_000_000 + id as u64));
        }
        assert_eq!(recent.entries().len(), RECENT_PLAYS_CAP);
        assert_eq!(recent.entries().first().unwrap().track_id, 50);
        assert_eq!(recent.entries().last().unwrap().track_id, 249);
    }

    #[test]
    fn expired_entries_fall_out() {
        let mut recent = RecentPlays::new();
        let now = 1_800_000_000;
        let ttl = RECENT_PLAYS_TTL_DAYS * SECONDS_PER_DAY;
        recent.record(entry(1, now - ttl - 1));
        recent.record(entry(2, now - ttl));
        recent.record(entry(3, now));
        recent.prune_expired(now);
        let ids: Vec<i64> = recent
            .entries()
            .iter()
            .map(|entry| entry.track_id)
            .collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn window_is_the_last_50() {
        let mut recent = RecentPlays::new();
        for id in 0..80 {
            recent.record(entry(id, 1_700_000_000));
        }
        assert_eq!(recent.window().len(), 50);
        assert_eq!(recent.window().first().unwrap().track_id, 30);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "talune-recent-test-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let path = dir.join("recent-plays-u1.json");
        let mut recent = RecentPlays::new();
        recent.record(entry(7, now_secs()));
        recent.record(RecentEntry::new(9, RecordingMeta::default(), now_secs()));
        recent.save_atomic(&path).unwrap();
        assert!(!dir.join("recent-plays-u1.json.tmp").exists());

        let loaded = RecentPlays::load(&path);
        assert_eq!(loaded.entries(), recent.entries());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_or_corrupt_is_empty() {
        let dir = std::env::temp_dir().join(format!(
            "talune-recent-test-missing-{}-{}",
            std::process::id(),
            now_secs()
        ));
        assert!(RecentPlays::load(&dir.join("nope.json"))
            .entries()
            .is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, b"{nao e json").unwrap();
        assert!(RecentPlays::load(&corrupt).entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_path_is_sanitized() {
        let path = recent_plays_path_for_user(Path::new("/data"), "../../etc");
        assert_eq!(
            path,
            PathBuf::from("/data/Talune/recent-plays-.._.._etc.json")
        );
        assert!(path.starts_with("/data/Talune"));
    }

    #[test]
    fn sibling_path_follows_the_library_name() {
        assert_eq!(
            recent_plays_path_sibling_of(Path::new("/data/Talune/library-u1.sqlite")),
            PathBuf::from("/data/Talune/recent-plays-u1.json")
        );
        assert_eq!(
            recent_plays_path_sibling_of(Path::new("/tmp/x.sqlite")),
            PathBuf::from("/tmp/recent-plays.json")
        );
    }
}
