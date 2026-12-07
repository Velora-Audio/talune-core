//! Dedupe de gravações para o shuffle (onda 3C).
//!
//! Espelha `tidal_engine/dedupe.rs` e `queue.md:67-77` do TidalFast: um
//! shuffle toca cada gravação uma vez — mesmo id de faixa, mesmo ISRC, ou
//! (quando o candidato não tem ISRC) mesmo título e primeiro artista com a
//! duração dentro de ±2 s, com versão explicit e clean contando como uma.
//! A janela de não-repetição ([`NO_REPEAT_WINDOW`]) só reordena (toca por
//! último); nada é removido por ela.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// Janela de não-repetição: um shuffle novo começa fora dela e toca o que
/// está nela por último (`NO_REPEAT_WINDOW` do TidalFast).
pub const NO_REPEAT_WINDOW: usize = 50;

/// Tolerância de duração para o fallback título/artista (±2 s, `SAME_LENGTH_MS`).
pub const SAME_LENGTH_MS: u64 = 2_000;

/// Metadados mínimos para decidir se dois ids são a mesma gravação.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

impl RecordingMeta {
    /// Projeta o [`crate::player::TrackMeta`] do player (ISRC, título,
    /// primeiro artista e duração; explicit não entra na chave — explicit e
    /// clean contam como uma gravação).
    pub fn from_track_meta(meta: &crate::player::TrackMeta) -> Self {
        Self {
            isrc: meta.isrc.clone(),
            title: meta.title.clone(),
            artist: meta
                .artist
                .as_deref()
                .map(first_artist)
                .filter(|name| !name.is_empty()),
            duration_ms: meta.duration_ms,
        }
    }
}

/// Primeiro artista de uma string de crédito ("A, B" → "A"), como o
/// `artists.first()` do TidalFast. Nomes sem vírgula voltam inteiros.
fn first_artist(credit: &str) -> String {
    credit
        .split(',')
        .next()
        .unwrap_or(credit)
        .trim()
        .to_string()
}

/// ISRC normalizado (caixa alta, sem espaços), como o TidalFast guarda.
pub fn normalize_isrc(raw: &str) -> String {
    raw.trim().to_uppercase()
}

/// Normalização de título/artista portada do TidalFast (`normalised`):
/// minúsculas, só palavras alfanuméricas, sem tag de "explicit"/"clean"/
pub fn normalize_text(raw: &str) -> String {
    let mut kept = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '(' || c == '[' {
            let close = if c == '(' { ')' } else { ']' };
            let mut inner = String::new();
            let mut closed = false;
            for d in chars.by_ref() {
                if d == close {
                    closed = true;
                    break;
                }
                inner.push(d);
            }
            let tag = inner.trim().to_lowercase();
            let is_tag = matches!(
                tag.as_str(),
                "explicit"
                    | "clean"
                    | "edited"
                    | "explicit version"
                    | "clean version"
                    | "edited version"
            );
            if !(closed && is_tag) {
                kept.push(' ');
                kept.push_str(&inner);
                kept.push(' ');
            }
        } else {
            kept.push(c);
        }
    }
    let mut out = String::with_capacity(kept.len());
    for word in kept
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn version_key(meta: &RecordingMeta) -> Option<(String, String)> {
    if meta.duration_ms.unwrap_or(0) == 0 {
        return None;
    }
    let title = normalize_text(meta.title.as_deref().unwrap_or(""));
    let artist = normalize_text(meta.artist.as_deref().unwrap_or(""));
    (!title.is_empty() && !artist.is_empty()).then_some((title, artist))
}

/// Conjunto de gravações já vistas (porta de `Dedupe` do TidalFast).
#[derive(Debug, Default)]
pub struct Dedupe {
    ids: HashSet<i64>,
    isrcs: HashSet<String>,
    versions: HashMap<(String, String), Vec<u64>>,
}

impl Dedupe {
    /// `true` quando `id`/`meta` repetem uma gravação já registrada.
    pub fn contains(&self, id: i64, meta: &RecordingMeta) -> bool {
        if self.ids.contains(&id) {
            return true;
        }
        if meta
            .isrc
            .as_deref()
            .is_some_and(|isrc| self.isrcs.contains(&normalize_isrc(isrc)))
        {
            return true;
        }
        // Como no TidalFast, o fallback título/artista só vale para o
        // candidato sem ISRC; com ISRC, só o ISRC decide.
        if meta
            .isrc
            .as_deref()
            .is_none_or(|isrc| isrc.trim().is_empty())
        {
            if let Some(key) = version_key(meta) {
                let duration_ms = meta.duration_ms.unwrap_or(0);
                if self.versions.get(&key).is_some_and(|lengths| {
                    lengths
                        .iter()
                        .any(|length| length.abs_diff(duration_ms) <= SAME_LENGTH_MS)
                }) {
                    return true;
                }
            }
        }
        false
    }

    /// `true` e registrado quando nenhuma cópia veio antes.
    pub fn admit(&mut self, id: i64, meta: &RecordingMeta) -> bool {
        if self.contains(id, meta) {
            return false;
        }
        self.ids.insert(id);
        if let Some(isrc) = meta
            .isrc
            .as_deref()
            .map(normalize_isrc)
            .filter(|isrc| !isrc.is_empty())
        {
            self.isrcs.insert(isrc);
        }
        if let Some(key) = version_key(meta) {
            self.versions
                .entry(key)
                .or_default()
                .push(meta.duration_ms.unwrap_or(0));
        }
        true
    }
}

/// Remove ids duplicados (mesma gravação), mantendo a primeira ocorrência —
/// exceto `priority`, que sobrevive como a ocorrência eleita da gravação
/// dela (o pivô do shuffle). Sem metadado, só o id decide (fail-open).
pub fn dedupe_ids(
    ids: &[i64],
    priority: Option<i64>,
    lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
) -> Vec<i64> {
    let mut ordered = Vec::with_capacity(ids.len());
    if priority.is_some_and(|keep| ids.contains(&keep)) {
        ordered.push(priority.unwrap_or(0));
    }
    ordered.extend(ids.iter().copied().filter(|id| Some(*id) != priority));
    let mut seen = Dedupe::default();
    ordered
        .into_iter()
        .filter(|id| {
            let meta = lookup(*id).unwrap_or_default();
            seen.admit(*id, &meta)
        })
        .collect()
}

/// Uma entrada da janela de não-repetição (id + chave da gravação).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowEntry {
    pub track_id: i64,
    pub meta: RecordingMeta,
}

/// Reordena `order` (estável): fora da janela primeiro, janela por último.
/// A janela são as últimas [`NO_REPEAT_WINDOW`] entradas de `recent`
/// (ordem de toque, mais antiga primeiro). O chamador decide se a primeira
/// posição participa (sem pivô) ou é âncora nomeada (com pivô).
pub fn partition_recent_last(
    order: &mut [i64],
    lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
    recent: &[WindowEntry],
) {
    let mut avoid = Dedupe::default();
    let start = recent.len().saturating_sub(NO_REPEAT_WINDOW);
    for entry in &recent[start..] {
        avoid.admit(entry.track_id, &entry.meta);
    }
    let (mut fresh, mut lately): (Vec<i64>, Vec<i64>) = order
        .iter()
        .copied()
        .partition(|id| !avoid.contains(*id, &lookup(*id).unwrap_or_default()));
    fresh.append(&mut lately);
    order.copy_from_slice(&fresh);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(isrc: Option<&str>, title: &str, artist: &str, ms: u64) -> RecordingMeta {
        RecordingMeta {
            isrc: isrc.map(str::to_string),
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            duration_ms: Some(ms),
        }
    }

    fn lookup(pairs: Vec<(i64, RecordingMeta)>) -> impl Fn(i64) -> Option<RecordingMeta> {
        move |id| {
            pairs
                .iter()
                .find(|(known, _)| *known == id)
                .map(|(_, meta)| meta.clone())
        }
    }

    #[test]
    fn same_id_comes_once() {
        let mut seen = Dedupe::default();
        assert!(seen.admit(1, &meta(Some("X1"), "Song", "Band", 200_000)));
        assert!(!seen.admit(1, &meta(None, "Other", "Other", 1)));
    }

    #[test]
    fn same_isrc_comes_once() {
        let mut seen = Dedupe::default();
        assert!(seen.admit(1, &meta(Some("X1"), "Song", "Band", 200_000)));
        assert!(!seen.admit(2, &meta(Some("x1"), "Song (Live)", "Band", 90_000)));
    }

    #[test]
    fn explicit_and_clean_without_isrc_play_once() {
        let mut seen = Dedupe::default();
        assert!(seen.admit(3, &meta(None, "Tune [Explicit]", "Band", 180_000)));
        assert!(!seen.admit(4, &meta(None, "tune (Clean)", "BAND", 181_500)));
    }

    #[test]
    fn beyond_two_seconds_plays_twice() {
        let mut seen = Dedupe::default();
        assert!(seen.admit(3, &meta(None, "Tune", "Band", 180_000)));
        assert!(seen.admit(5, &meta(None, "Tune", "Band", 190_000)));
    }

    #[test]
    fn live_version_plays_twice() {
        let mut seen = Dedupe::default();
        assert!(seen.admit(3, &meta(None, "Tune", "Band", 180_000)));
        assert!(seen.admit(6, &meta(None, "Tune (Live)", "Band", 180_000)));
    }

    #[test]
    fn different_isrc_plays_twice() {
        let mut seen = Dedupe::default();
        assert!(seen.admit(1, &meta(Some("X1"), "Song", "Band", 200_000)));
        assert!(seen.admit(2, &meta(Some("X2"), "Song", "Band", 200_000)));
    }

    #[test]
    fn candidate_with_isrc_ignores_the_title_fallback() {
        // Como no TidalFast: com ISRC no candidato, só o ISRC decide —
        // mesmo que o título/artista/duração coincidam com um sem-ISRC.
        let mut seen = Dedupe::default();
        assert!(seen.admit(1, &meta(None, "Song", "Band", 200_000)));
        assert!(seen.admit(2, &meta(Some("X9"), "Song", "Band", 200_000)));
    }

    #[test]
    fn dedupe_keeps_the_first_occurrence() {
        let find = lookup(vec![
            (1, meta(Some("X1"), "Song", "Band", 200_000)),
            (2, meta(Some("X1"), "Song", "Band", 200_000)),
            (3, meta(None, "Tune", "Band", 180_000)),
        ]);
        assert_eq!(dedupe_ids(&[1, 2, 3], None, &find), vec![1, 3]);
    }

    #[test]
    fn dedupe_elects_the_priority_occurrence() {
        let find = lookup(vec![
            (1, meta(Some("X1"), "Song", "Band", 200_000)),
            (2, meta(Some("X1"), "Song", "Band", 200_000)),
            (3, meta(None, "Tune", "Band", 180_000)),
        ]);
        assert_eq!(dedupe_ids(&[1, 2, 3], Some(2), &find), vec![2, 3]);
    }

    #[test]
    fn dedupe_without_metadata_only_collapses_ids() {
        let find = lookup(vec![]);
        assert_eq!(dedupe_ids(&[1, 2, 1, 3], None, &find), vec![1, 2, 3]);
    }

    #[test]
    fn window_moves_repeats_last_by_id() {
        let find = lookup(vec![]);
        let recent = vec![WindowEntry {
            track_id: 2,
            meta: RecordingMeta::default(),
        }];
        let mut order = vec![1, 2, 3];
        partition_recent_last(&mut order, &find, &recent);
        assert_eq!(order, vec![1, 3, 2]);
    }

    #[test]
    fn window_moves_repeats_last_by_isrc() {
        let find = lookup(vec![
            (1, meta(Some("A1"), "One", "Band", 200_000)),
            (2, meta(Some("B2"), "Two", "Band", 200_000)),
        ]);
        let recent = vec![WindowEntry {
            track_id: 99,
            meta: meta(Some("a1"), "One", "Band", 200_000),
        }];
        let mut order = vec![1, 2];
        partition_recent_last(&mut order, &find, &recent);
        assert_eq!(order, vec![2, 1]);
    }

    #[test]
    fn window_moves_repeats_last_by_title_fallback() {
        let find = lookup(vec![
            (1, meta(None, "Song", "Band", 200_000)),
            (2, meta(None, "Other", "Band", 200_000)),
        ]);
        let recent = vec![WindowEntry {
            track_id: 99,
            meta: meta(None, "song", "band", 201_000),
        }];
        let mut order = vec![1, 2];
        partition_recent_last(&mut order, &find, &recent);
        assert_eq!(order, vec![2, 1]);
    }

    #[test]
    fn window_ignores_entries_beyond_fifty() {
        let find = lookup(vec![]);
        let recent: Vec<WindowEntry> = (0..60)
            .map(|n| WindowEntry {
                track_id: n,
                meta: RecordingMeta::default(),
            })
            .collect();
        // Só os últimos 50 (10..60) contam; 5 ficou de fora da janela.
        let mut order = vec![5, 100];
        partition_recent_last(&mut order, &find, &recent);
        assert_eq!(order, vec![5, 100]);
        let mut order = vec![59, 100];
        partition_recent_last(&mut order, &find, &recent);
        assert_eq!(order, vec![100, 59]);
    }

    #[test]
    fn from_track_meta_keeps_the_first_artist() {
        let track = crate::player::TrackMeta {
            title: Some("Song".to_string()),
            artist: Some("Main, Feat".to_string()),
            album: None,
            image_id: None,
            duration_ms: Some(200_000),
            isrc: Some("X1".to_string()),
            explicit: Some(false),
            artist_id: None,
        };
        let meta = RecordingMeta::from_track_meta(&track);
        assert_eq!(meta.artist.as_deref(), Some("Main"));
        assert_eq!(meta.isrc.as_deref(), Some("X1"));
    }
}
