use std::collections::HashSet;

use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;

use crate::dedupe::{
    dedupe_ids, partition_recent_last, RecordingMeta, WindowEntry, NO_REPEAT_WINDOW,
};

pub fn shuffle_tracks(tracks: &[i64], seed: u32, pivot: Option<i64>) -> Vec<i64> {
    if tracks.is_empty() {
        return Vec::new();
    }
    let pivot_index = pivot.map(|id| tracks.iter().position(|track| *track == id).unwrap_or(0));
    shuffled_indices(tracks.len(), pivot_index, seed)
        .into_iter()
        .map(|index| tracks[index])
        .collect()
}

fn shuffled_indices(len: usize, pivot: Option<usize>, seed: u32) -> Vec<usize> {
    let mut rng = StdRng::seed_from_u64(u64::from(seed));
    match pivot {
        Some(pivot) => {
            let mut rest: Vec<usize> = (0..len).filter(|index| *index != pivot).collect();
            rest.shuffle(&mut rng);
            std::iter::once(pivot).chain(rest).collect()
        }
        None => {
            let mut all: Vec<usize> = (0..len).collect();
            all.shuffle(&mut rng);
            all
        }
    }
}

/// Embaralha com dedupe de gravações: cada gravação sai uma vez (ISRC, ou
/// título/artista ±2 s sem ISRC) e o que está na janela de não-repetição
/// toca por último. O pivô (escolha nomeada) abre mesmo que esteja na janela.
/// Sem metadado e sem janela, a ordem é a do [`shuffle_tracks`].
pub fn shuffle_tracks_deduped(
    tracks: &[i64],
    seed: u32,
    pivot: Option<i64>,
    lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
    recent: &[WindowEntry],
) -> Vec<i64> {
    if tracks.is_empty() {
        return Vec::new();
    }
    let deduped = dedupe_ids(tracks, pivot, lookup);
    if deduped.is_empty() {
        return Vec::new();
    }
    let mut order = shuffle_tracks(&deduped, seed, pivot);
    match pivot {
        Some(_) if order.len() > 1 => partition_recent_last(&mut order[1..], lookup, recent),
        None => partition_recent_last(&mut order[..], lookup, recent),
        _ => {}
    }
    order
}

/// Nova ordem para um round embaralhado de repeat-all: as primeiras
/// `min(50, len/2)` posições evitam as últimas tocadas do round anterior
/// (espelha o `reshuffled` do TidalFast; o player ainda não troca de round
/// sozinho — ver onda 3C).
pub fn reshuffle_round(order: &[i64], seed: u32) -> Vec<i64> {
    let count = order.len();
    if count < 2 {
        return order.to_vec();
    }
    let window = NO_REPEAT_WINDOW.min(count / 2);
    let lately: HashSet<i64> = order[count - window..].iter().copied().collect();
    let mut all = order.to_vec();
    all.shuffle(&mut StdRng::seed_from_u64(u64::from(seed)));
    let (mut head, mut rest) = (Vec::with_capacity(count), Vec::with_capacity(count));
    for id in all {
        if head.len() < window && !lately.contains(&id) {
            head.push(id);
        } else {
            rest.push(id);
        }
    }
    head.extend(rest);
    head
}

#[cfg(test)]
mod tests {
    use super::{reshuffle_round, shuffle_tracks, shuffle_tracks_deduped};
    use crate::dedupe::{RecordingMeta, WindowEntry};

    fn meta(isrc: Option<&str>, title: &str, artist: &str, ms: u64) -> RecordingMeta {
        RecordingMeta {
            isrc: isrc.map(str::to_string),
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            duration_ms: Some(ms),
        }
    }

    #[test]
    fn shuffle_without_pivot_varies_first_track_with_seed() {
        let tracks: Vec<i64> = (1..=20).collect();
        let shuffled_1 = shuffle_tracks(&tracks, 1, None);
        let shuffled_2 = shuffle_tracks(&tracks, 2, None);
        assert_ne!(shuffled_1, tracks);
        assert_ne!(shuffled_2, tracks);
        assert_ne!(shuffled_1[0], tracks[0]);
        assert_ne!(shuffled_1[0], shuffled_2[0]);
    }

    #[test]
    fn shuffle_with_pivot_anchors_first_track() {
        let tracks: Vec<i64> = (1..=10).collect();
        let shuffled = shuffle_tracks(&tracks, 42, Some(5));
        assert_eq!(shuffled[0], 5);
        assert_eq!(shuffled.len(), 10);
    }

    #[test]
    fn deduped_matches_plain_without_metadata_or_window() {
        let tracks: Vec<i64> = (1..=10).collect();
        let lookup = |_: i64| None;
        assert_eq!(
            shuffle_tracks_deduped(&tracks, 42, Some(5), &lookup, &[]),
            shuffle_tracks(&tracks, 42, Some(5))
        );
        assert_eq!(
            shuffle_tracks_deduped(&tracks, 7, None, &lookup, &[]),
            shuffle_tracks(&tracks, 7, None)
        );
    }

    #[test]
    fn deduped_plays_each_isrc_once() {
        let tracks = vec![1, 2, 3];
        let lookup = |id: i64| match id {
            1 | 2 => Some(meta(Some("X1"), "Song", "Band", 200_000)),
            _ => Some(meta(Some("X2"), "Other", "Band", 200_000)),
        };
        let order = shuffle_tracks_deduped(&tracks, 9, None, &lookup, &[]);
        assert_eq!(order.len(), 2);
        assert!(order.contains(&3));
        assert!(order.contains(&1) ^ order.contains(&2));
    }

    #[test]
    fn deduped_keeps_the_pivot_recording() {
        let tracks = vec![1, 2, 3];
        let lookup = |id: i64| match id {
            1 | 2 => Some(meta(Some("X1"), "Song", "Band", 200_000)),
            _ => Some(meta(Some("X2"), "Other", "Band", 200_000)),
        };
        let order = shuffle_tracks_deduped(&tracks, 9, Some(2), &lookup, &[]);
        assert_eq!(order[0], 2);
        assert_eq!(order.len(), 2);
    }

    #[test]
    fn deduped_starts_outside_the_window_and_plays_it_last() {
        let tracks: Vec<i64> = (1..=8).collect();
        let lookup = |_: i64| None;
        let recent = vec![
            WindowEntry {
                track_id: 1,
                meta: RecordingMeta::default(),
            },
            WindowEntry {
                track_id: 2,
                meta: RecordingMeta::default(),
            },
        ];
        let order = shuffle_tracks_deduped(&tracks, 4, None, &lookup, &recent);
        assert_eq!(order.len(), 8);
        assert!(![1, 2].contains(&order[0]));
        assert!(order[6..].contains(&1) && order[6..].contains(&2));
    }

    #[test]
    fn deduped_honors_a_pivot_inside_the_window() {
        let tracks: Vec<i64> = (1..=8).collect();
        let lookup = |_: i64| None;
        let recent = vec![WindowEntry {
            track_id: 3,
            meta: RecordingMeta::default(),
        }];
        let order = shuffle_tracks_deduped(&tracks, 4, Some(3), &lookup, &recent);
        assert_eq!(order[0], 3);
    }

    #[test]
    fn reshuffled_round_avoids_the_tail_of_the_previous() {
        let order: Vec<i64> = (1..=120).collect();
        for seed in [1, 7, 42] {
            let round = reshuffle_round(&order, seed);
            assert_eq!(round.len(), order.len());
            let mut sorted = round.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, order);
            let head: Vec<i64> = round[..50].to_vec();
            let tail: Vec<i64> = order[70..].to_vec();
            assert!(
                head.iter().all(|id| !tail.contains(id)),
                "seed {seed}: {head:?}"
            );
        }
    }

    #[test]
    fn reshuffled_round_caps_at_half_the_context() {
        let order: Vec<i64> = (1..=10).collect();
        let round = reshuffle_round(&order, 3);
        assert_eq!(round.len(), 10);
        // Janela = min(50, 10/2) = 5: as 5 primeiras evitam as 5 últimas.
        assert!(round[..5].iter().all(|id| *id <= 5));
    }
}
