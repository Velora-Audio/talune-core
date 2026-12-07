use serde::{Deserialize, Serialize};
use serde_json::Value;
use talune_player::dedupe::{RecordingMeta, WindowEntry};
use talune_player::shuffle_tracks_deduped;
use talune_protocol::payloads::{
    QueueShuffleParams, QueueShuffleResult, QueueShuffleScope, QueueSnapshot, QueueSource,
    QueueUnshuffleResult,
};
use talune_protocol::{error_codes, ProtocolError};

/// Métodos do wire 1.30 (viram `methods::QUEUE_*` quando o pin do protocolo
/// subir de 1.27).
pub const QUEUE_SKIP_OCCURRENCE: &str = "queue.skip_occurrence";
pub const QUEUE_RESTORE: &str = "queue.restore";
pub const QUEUE_BLOCK_ARTIST: &str = "queue.block_artist";
pub const QUEUE_UNBLOCK_ARTIST: &str = "queue.unblock_artist";

/// Params de bloqueio do wire 1.30 (vira `QueueBlockArtistParams` no pin).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockArtistParams {
    pub artist_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_name: Option<String>,
}

impl BlockArtistParams {
    pub fn is_valid(&self) -> bool {
        let id = self.artist_id.trim();
        if id.is_empty() || id.len() > 256 {
            return false;
        }
        self.artist_name.as_deref().is_none_or(|name| {
            let name = name.trim();
            !name.is_empty() && name.len() <= 256
        })
    }

    pub fn parse(params: &Value) -> Result<Self, ProtocolError> {
        let parsed: BlockArtistParams = serde_json::from_value(params.clone()).map_err(|_| {
            ProtocolError::new(error_codes::INVALID_REQUEST, "params de bloqueio inválidos")
        })?;
        if !parsed.is_valid() {
            return Err(ProtocolError::new(
                error_codes::INVALID_REQUEST,
                "artist_id inválido",
            ));
        }
        Ok(parsed)
    }
}

/// Fila guardada pelo último clear (`queue.set` vazio).
#[derive(Debug, Clone, Default)]
pub struct StashedQueue {
    pub order: Vec<i64>,
    pub original: Vec<i64>,
    pub seed: Option<u32>,
    pub scope: Option<QueueShuffleScope>,
    pub index: usize,
    pub source: Option<QueueSource>,
}

#[derive(Debug, Default)]
pub struct QueueState {
    original: Vec<i64>,
    order: Vec<i64>,
    seed: Option<u32>,
    scope: Option<QueueShuffleScope>,
    stash: Option<StashedQueue>,
}

impl QueueState {
    pub fn reset(&mut self, tracks: &[i64]) {
        self.original = tracks.to_vec();
        self.order = tracks.to_vec();
        self.seed = None;
        self.scope = None;
        self.stash = None;
    }

    /// Retrato da fila atual para o stash (vista do player + ordem original).
    pub fn snapshot_for_stash(
        &self,
        view_tracks: Vec<i64>,
        index: usize,
        source: Option<QueueSource>,
    ) -> StashedQueue {
        StashedQueue {
            order: view_tracks,
            original: self.original.clone(),
            seed: self.seed,
            scope: self.scope.clone(),
            index,
            source,
        }
    }

    pub fn store_stash(&mut self, stash: StashedQueue) {
        self.stash = Some(stash);
    }

    pub fn take_stash(&mut self) -> Option<StashedQueue> {
        self.stash.take()
    }

    pub fn restore_stash(&mut self, stash: &StashedQueue) {
        self.order = stash.order.clone();
        self.original = if stash.seed.is_some() && !stash.original.is_empty() {
            stash.original.clone()
        } else {
            stash.order.clone()
        };
        self.seed = stash.seed;
        self.scope = stash.scope.clone();
    }

    pub fn mount(&mut self, tracks: &[i64], scope: QueueShuffleScope) {
        self.reset(tracks);
        self.scope = Some(scope);
    }

    pub fn restore(
        &mut self,
        tracks: &[i64],
        original: Option<&[i64]>,
        seed: Option<u32>,
        scope: Option<QueueShuffleScope>,
    ) {
        self.order = tracks.to_vec();
        self.original = original
            .map(|tracks| tracks.to_vec())
            .unwrap_or_else(|| tracks.to_vec());
        self.seed = seed;
        self.scope = scope;
    }

    pub fn seed(&self) -> Option<u32> {
        self.seed
    }

    pub fn scope(&self) -> Option<&QueueShuffleScope> {
        self.scope.as_ref()
    }

    pub fn original(&self) -> &[i64] {
        &self.original
    }

    /// Shuffle com dedupe de gravações e janela de não-repetição (onda 3C).
    /// Sem metadado e sem janela, a ordem é a do shuffle simples.
    pub fn shuffle_deduped(
        &mut self,
        current: &[i64],
        seed: u32,
        pivot: Option<i64>,
        lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
        recent: &[WindowEntry],
    ) -> QueueShuffleResult {
        if self.seed.is_none() || current != self.order.as_slice() {
            self.reset(current);
        }
        self.order = shuffle_tracks_deduped(&self.original, seed, pivot, lookup, recent);
        self.seed = Some(seed);
        self.scope = None;
        QueueShuffleResult {
            tracks: self.order.clone(),
            index: 0,
            seed,
            shuffled: true,
            source: None,
        }
    }

    pub fn shuffle_scoped_deduped(
        &mut self,
        base: &[i64],
        seed: u32,
        pivot: Option<i64>,
        scope: QueueShuffleScope,
        lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
        recent: &[WindowEntry],
    ) -> QueueShuffleResult {
        self.original = base.to_vec();
        self.order = shuffle_tracks_deduped(base, seed, pivot, lookup, recent);
        self.seed = Some(seed);
        self.scope = Some(scope);
        QueueShuffleResult {
            tracks: self.order.clone(),
            index: 0,
            seed,
            shuffled: true,
            source: None,
        }
    }

    pub fn unshuffle(&mut self, current: Option<i64>) -> QueueUnshuffleResult {
        self.seed = None;
        self.order = self.original.clone();
        let index = current
            .and_then(|track| self.original.iter().position(|known| *known == track))
            .unwrap_or(0);
        QueueUnshuffleResult {
            tracks: self.order.clone(),
            index,
            seed: None,
            shuffled: false,
            source: None,
        }
    }

    pub fn snapshot(
        &self,
        tracks: Vec<i64>,
        index: usize,
        source: Option<QueueSource>,
    ) -> QueueSnapshot {
        QueueSnapshot {
            tracks,
            index,
            seed: self.seed,
            shuffled: Some(self.seed.is_some()),
            source,
            scope: self.scope.clone(),
        }
    }
}

pub fn shuffle_deduped(
    state: &mut QueueState,
    current: &[i64],
    index: usize,
    is_playing: bool,
    params: &Value,
    lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
    recent: &[WindowEntry],
) -> Result<QueueShuffleResult, ProtocolError> {
    shuffle_with(state, current, index, is_playing, params, lookup, recent)
}

fn shuffle_with(
    state: &mut QueueState,
    current: &[i64],
    index: usize,
    is_playing: bool,
    params: &Value,
    lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
    recent: &[WindowEntry],
) -> Result<QueueShuffleResult, ProtocolError> {
    let params = parse_params(params)?;
    let seed = params.seed.unwrap_or_else(rand::random::<u32>);
    let pivot = match params.pivot {
        Some(explicit) => explicit,
        None if is_playing => current.get(index).copied(),
        None => None,
    };
    Ok(state.shuffle_deduped(current, seed, pivot, lookup, recent))
}

pub fn play_shuffled_deduped(
    state: &mut QueueState,
    tracks: &[i64],
    seed: u32,
    lookup: &dyn Fn(i64) -> Option<RecordingMeta>,
    recent: &[WindowEntry],
) -> QueueShuffleResult {
    state.reset(tracks);
    state.shuffle_deduped(tracks, seed, None, lookup, recent)
}

fn parse_params(params: &Value) -> Result<QueueShuffleParams, ProtocolError> {
    if params.is_null() {
        return Ok(QueueShuffleParams::default());
    }
    serde_json::from_value(params.clone()).map_err(|_| {
        ProtocolError::new(error_codes::INVALID_REQUEST, "params de shuffle inválidos")
    })
}

#[cfg(test)]
mod tests {
    use super::{play_shuffled_deduped, shuffle_deduped, BlockArtistParams, QueueState};
    use serde_json::json;
    use talune_player::dedupe::{RecordingMeta, WindowEntry};
    use talune_protocol::error_codes;
    use talune_protocol::payloads::{QueueShuffleResult, QueueShuffleScope};

    /// Atalhos sem metadado/janela para os testes de ordem herdados.
    fn shuffle(
        state: &mut QueueState,
        current: &[i64],
        index: usize,
        is_playing: bool,
        params: &serde_json::Value,
    ) -> Result<QueueShuffleResult, talune_protocol::ProtocolError> {
        shuffle_deduped(state, current, index, is_playing, params, &|_| None, &[])
    }

    fn play_shuffled(state: &mut QueueState, tracks: &[i64], seed: u32) -> QueueShuffleResult {
        play_shuffled_deduped(state, tracks, seed, &|_| None, &[])
    }

    fn tracks() -> Vec<i64> {
        (1..=6).collect()
    }

    fn scope() -> QueueShuffleScope {
        serde_json::from_value(json!({"kind": "albums", "seed": 7})).unwrap()
    }

    #[test]
    fn same_seed_keeps_the_same_order() {
        let mut first = QueueState::default();
        let mut second = QueueState::default();
        first.reset(&tracks());
        second.reset(&tracks());
        let left = shuffle(&mut first, &tracks(), 0, true, &json!({"seed": 42})).unwrap();
        let right = shuffle(&mut second, &tracks(), 0, true, &json!({"seed": 42})).unwrap();
        assert_eq!(left.tracks, right.tracks);
        assert_eq!(left.seed, 42);
    }

    #[test]
    fn shuffle_is_idempotent_from_the_original_queue() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        let first = shuffle(
            &mut state,
            &tracks(),
            0,
            true,
            &json!({"seed": 7, "pivot": 3}),
        )
        .unwrap();
        let second = shuffle(
            &mut state,
            &first.tracks,
            0,
            true,
            &json!({"seed": 7, "pivot": 3}),
        )
        .unwrap();
        assert_eq!(first.tracks, second.tracks);
    }

    #[test]
    fn pivot_comes_first_and_unknown_pivot_uses_the_first_track() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        let result = shuffle(
            &mut state,
            &tracks(),
            0,
            true,
            &json!({"seed": 1, "pivot": 5}),
        )
        .unwrap();
        assert_eq!(result.tracks.first(), Some(&5));
        assert_eq!(result.index, 0);

        let mut unknown = QueueState::default();
        unknown.reset(&tracks());
        let result = shuffle(
            &mut unknown,
            &tracks(),
            0,
            true,
            &json!({"seed": 1, "pivot": 99}),
        )
        .unwrap();
        assert_eq!(result.tracks.first(), Some(&1));
    }

    #[test]
    fn pivot_defaults_to_the_current_track_when_playing() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        let result = shuffle(&mut state, &tracks(), 3, true, &json!({"seed": 2})).unwrap();
        assert_eq!(result.tracks.first(), Some(&4));
    }

    #[test]
    fn explicit_null_pivot_varies_first_track_with_seed_while_playing() {
        let tracks: Vec<i64> = (1..=20).collect();
        let first_tracks: std::collections::HashSet<i64> = (0..16u32)
            .map(|seed| {
                let mut state = QueueState::default();
                let result = shuffle(
                    &mut state,
                    &tracks,
                    0,
                    true,
                    &json!({"seed": seed, "pivot": null}),
                )
                .unwrap();
                result.tracks[0]
            })
            .collect();
        assert!(first_tracks.len() > 1);
    }

    #[test]
    fn explicit_null_pivot_does_not_anchor_on_current_track() {
        let tracks: Vec<i64> = (1..=20).collect();
        let mut state1 = QueueState::default();
        let mut state2 = QueueState::default();
        let left = shuffle(
            &mut state1,
            &tracks,
            0,
            true,
            &json!({"seed": 1, "pivot": null}),
        )
        .unwrap();
        let right = shuffle(
            &mut state2,
            &tracks,
            0,
            true,
            &json!({"seed": 2, "pivot": null}),
        )
        .unwrap();
        assert_ne!(left.tracks[0], right.tracks[0]);
    }

    #[test]
    fn shuffle_without_pivot_and_stopped_varies_first_track_with_seed() {
        let tracks: Vec<i64> = (1..=20).collect();
        let mut state1 = QueueState::default();
        state1.reset(&tracks);
        let res1 = shuffle(&mut state1, &tracks, 0, false, &json!({"seed": 1})).unwrap();

        let mut state2 = QueueState::default();
        state2.reset(&tracks);
        let res2 = shuffle(&mut state2, &tracks, 0, false, &json!({"seed": 2})).unwrap();

        assert_ne!(res1.tracks[0], tracks[0]);
        assert_ne!(res1.tracks[0], res2.tracks[0]);
    }

    #[test]
    fn play_shuffled_varies_first_track_with_seed_and_starts_at_zero() {
        let tracks: Vec<i64> = (1..=20).collect();
        let mut left_state = QueueState::default();
        let mut right_state = QueueState::default();
        let left = play_shuffled(&mut left_state, &tracks, 1);
        let right = play_shuffled(&mut right_state, &tracks, 2);
        assert_ne!(left.tracks[0], right.tracks[0]);
        assert_eq!(left.index, 0);
        assert!(left.shuffled);
        assert_eq!(left.seed, 1);
        let mut sorted = left.tracks.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, tracks);
    }

    #[test]
    fn play_shuffled_ignores_a_playing_anchor_and_replaces_the_previous_order() {
        let tracks: Vec<i64> = (1..=20).collect();
        let mut state = QueueState::default();
        state.reset(&tracks);
        let first = shuffle(&mut state, &tracks, 0, true, &json!({"seed": 7})).unwrap();
        let again = play_shuffled(&mut state, &tracks, 9);
        assert_ne!(first.tracks, again.tracks);
        assert_eq!(
            state.snapshot(again.tracks.clone(), 0, None).shuffled,
            Some(true)
        );
        assert_eq!(state.unshuffle(None).tracks, tracks);
    }

    #[test]
    fn missing_seed_is_generated_and_reproducible() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        let generated = shuffle(&mut state, &tracks(), 0, true, &json!({})).unwrap();

        let mut replay = QueueState::default();
        replay.reset(&tracks());
        let result = shuffle(
            &mut replay,
            &tracks(),
            0,
            true,
            &json!({"seed": generated.seed}),
        )
        .unwrap();
        assert_eq!(result.tracks, generated.tracks);
        assert_eq!(result.seed, generated.seed);
    }

    #[test]
    fn invalid_seed_is_rejected() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        for params in [json!({"seed": -1}), json!({"seed": 4294967296_u64})] {
            let error = shuffle(&mut state, &tracks(), 0, true, &params).unwrap_err();
            assert_eq!(error.code, error_codes::INVALID_REQUEST);
        }
    }

    #[test]
    fn shuffle_scoped_records_scope_and_unshuffle_keeps_it() {
        let mut state = QueueState::default();
        let result = state.shuffle_scoped_deduped(&tracks(), 9, None, scope(), &|_| None, &[]);
        assert_eq!(result.seed, 9);
        assert!(result.shuffled);
        let snapshot = state.snapshot(result.tracks.clone(), 0, None);
        assert_eq!(snapshot.seed, Some(9));
        assert_eq!(snapshot.scope.as_ref().unwrap().kind, "albums");

        let back = state.unshuffle(None);
        assert_eq!(back.tracks, tracks());
        assert!(!back.shuffled);
        assert_eq!(state.scope().unwrap().kind, "albums");
        let snapshot = state.snapshot(back.tracks, 0, None);
        assert_eq!(snapshot.shuffled, Some(false));
        assert_eq!(snapshot.scope.as_ref().unwrap().kind, "albums");
    }

    #[test]
    fn plain_shuffle_clears_a_previous_scope() {
        let mut state = QueueState::default();
        state.shuffle_scoped_deduped(&tracks(), 9, None, scope(), &|_| None, &[]);
        assert!(state.scope().is_some());
        shuffle(&mut state, &tracks(), 0, true, &json!({"seed": 3})).unwrap();
        assert_eq!(state.scope(), None);
        let snapshot = state.snapshot(tracks(), 0, None);
        assert_eq!(snapshot.scope, None);
    }

    #[test]
    fn mount_records_scope_without_shuffling() {
        let mut state = QueueState::default();
        state.mount(&tracks(), scope());
        let snapshot = state.snapshot(tracks(), 2, None);
        assert_eq!(snapshot.seed, None);
        assert_eq!(snapshot.shuffled, Some(false));
        assert_eq!(snapshot.scope.as_ref().unwrap().kind, "albums");
        let back = state.unshuffle(Some(3));
        assert_eq!(back.index, 2);
    }

    #[test]
    fn unshuffle_restores_the_original_order() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        shuffle(&mut state, &tracks(), 2, true, &json!({"seed": 9})).unwrap();
        let result = state.unshuffle(None);
        assert_eq!(result.tracks, tracks());
        assert_eq!(result.index, 0);
        assert_eq!(result.seed, None);
        assert!(!result.shuffled);
        assert_eq!(state.snapshot(tracks(), 0, None).seed, None);
    }

    #[test]
    fn unshuffle_keeps_the_current_track_index() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        shuffle(&mut state, &tracks(), 2, true, &json!({"seed": 9})).unwrap();
        let result = state.unshuffle(Some(4));
        assert_eq!(result.tracks, tracks());
        assert_eq!(result.index, 3);
        assert_eq!(result.seed, None);
        assert!(!result.shuffled);
    }

    #[test]
    fn unshuffle_falls_back_to_zero_when_the_current_track_left() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        shuffle(&mut state, &tracks(), 0, true, &json!({"seed": 9})).unwrap();
        let result = state.unshuffle(Some(99));
        assert_eq!(result.tracks, tracks());
        assert_eq!(result.index, 0);
        assert_eq!(state.unshuffle(None).index, 0);
    }

    #[test]
    fn empty_queue_returns_an_empty_shuffle() {
        let mut state = QueueState::default();
        let result = shuffle(&mut state, &[], 0, true, &json!({"seed": 4})).unwrap();
        assert!(result.tracks.is_empty());
        assert_eq!(result.index, 0);
        assert_eq!(result.seed, 4);
        assert!(result.shuffled);

        let result = state.unshuffle(None);
        assert!(result.tracks.is_empty());
        assert_eq!(result.seed, None);
    }

    #[test]
    fn snapshot_reports_seed_and_shuffled() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        let snapshot = state.snapshot(tracks(), 0, None);
        assert_eq!(snapshot.seed, None);
        assert_eq!(snapshot.shuffled, Some(false));
        assert_eq!(snapshot.source, None);

        shuffle(&mut state, &tracks(), 0, true, &json!({"seed": 5})).unwrap();
        let source = talune_protocol::payloads::QueueSource {
            kind: "album".to_string(),
            title: "Desire".to_string(),
            item_type: Some("album".to_string()),
            item_id: Some("7".to_string()),
        };
        let snapshot = state.snapshot(tracks(), 0, Some(source));
        assert_eq!(snapshot.seed, Some(5));
        assert_eq!(snapshot.shuffled, Some(true));
        assert!(snapshot.source.is_some());
    }

    fn recording(isrc: Option<&str>, title: &str, artist: &str, ms: u64) -> RecordingMeta {
        RecordingMeta {
            isrc: isrc.map(str::to_string),
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            duration_ms: Some(ms),
        }
    }

    #[test]
    fn stash_round_trip_keeps_the_shuffle() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        let shuffled = shuffle(&mut state, &tracks(), 0, true, &json!({"seed": 9})).unwrap();
        let stash = state.snapshot_for_stash(shuffled.tracks.clone(), 2, None);
        assert_eq!(stash.order, shuffled.tracks);
        assert_eq!(stash.original, tracks());
        assert_eq!(stash.seed, Some(9));
        assert_eq!(stash.index, 2);

        state.reset(&[]);
        assert!(state.take_stash().is_none());
        state.store_stash(stash);
        let stash = state.take_stash().expect("stash");
        assert!(state.take_stash().is_none());
        state.restore_stash(&stash);
        assert_eq!(state.seed(), Some(9));
        assert_eq!(state.original(), tracks().as_slice());
        let current = shuffled.tracks[2];
        let back = state.unshuffle(Some(current));
        assert_eq!(back.tracks, tracks());
        assert_eq!(
            back.index,
            tracks().iter().position(|id| *id == current).unwrap()
        );
    }

    #[test]
    fn reset_clears_the_stash() {
        let mut state = QueueState::default();
        state.reset(&tracks());
        let stash = state.snapshot_for_stash(tracks(), 0, None);
        state.store_stash(stash);
        state.reset(&[7, 8]);
        assert!(state.take_stash().is_none());
    }

    #[test]
    fn block_artist_params_validate() {
        let valid = BlockArtistParams::parse(&json!({"artist_id": "42"})).unwrap();
        assert_eq!(valid.artist_id, "42");
        assert_eq!(valid.artist_name, None);
        let named =
            BlockArtistParams::parse(&json!({"artist_id": "42", "artist_name": "X"})).unwrap();
        assert_eq!(named.artist_name.as_deref(), Some("X"));
        for params in [
            json!({}),
            json!({"artist_id": ""}),
            json!({"artist_id": "  "}),
            json!({"artist_id": 42}),
            json!({"artist_id": "42", "artist_name": ""}),
        ] {
            let error = BlockArtistParams::parse(&params).unwrap_err();
            assert_eq!(error.code, error_codes::INVALID_REQUEST);
        }
    }

    #[test]
    fn shuffle_deduped_collapses_a_rerecording() {
        let base = vec![1, 2, 3];
        let lookup = |id: i64| match id {
            1 | 2 => Some(recording(Some("X1"), "Song", "Band", 200_000)),
            _ => Some(recording(Some("X2"), "Other", "Band", 200_000)),
        };
        let mut state = QueueState::default();
        let result = state.shuffle_deduped(&base, 9, None, &lookup, &[]);
        assert_eq!(result.tracks.len(), 2);
        assert!(result.shuffled);
        // A base original segue intacta para o unshuffle.
        assert_eq!(state.original(), base.as_slice());
        assert_eq!(state.unshuffle(None).tracks, base);
    }

    #[test]
    fn shuffle_deduped_plays_the_window_last() {
        let base: Vec<i64> = (1..=8).collect();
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
        let mut state = QueueState::default();
        let result = state.shuffle_deduped(&base, 4, None, &lookup, &recent);
        assert_eq!(result.tracks.len(), 8);
        assert!(![1, 2].contains(&result.tracks[0]));
        let tail = &result.tracks[6..];
        assert!(tail.contains(&1) && tail.contains(&2));
    }

    #[test]
    fn shuffle_deduped_free_fn_honors_a_windowed_pivot() {
        let base: Vec<i64> = (1..=8).collect();
        let lookup = |_: i64| None;
        let recent = vec![WindowEntry {
            track_id: 3,
            meta: RecordingMeta::default(),
        }];
        let mut state = QueueState::default();
        let result = shuffle_deduped(
            &mut state,
            &base,
            0,
            false,
            &json!({"seed": 4, "pivot": 3}),
            &lookup,
            &recent,
        )
        .unwrap();
        assert_eq!(result.tracks[0], 3);
    }

    #[test]
    fn play_shuffled_deduped_starts_outside_the_window() {
        let base: Vec<i64> = (1..=8).collect();
        let lookup = |_: i64| None;
        let recent = vec![WindowEntry {
            track_id: 1,
            meta: RecordingMeta::default(),
        }];
        let mut state = QueueState::default();
        let result = play_shuffled_deduped(&mut state, &base, 4, &lookup, &recent);
        assert_ne!(result.tracks[0], 1);
        assert_eq!(result.tracks.last(), Some(&1));
    }
}
