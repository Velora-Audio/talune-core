use serde_json::Value;
use talune_player::shuffle_tracks;
use talune_protocol::payloads::{
    QueueShuffleParams, QueueShuffleResult, QueueShuffleScope, QueueSnapshot, QueueSource,
    QueueUnshuffleResult,
};
use talune_protocol::{error_codes, ProtocolError};

#[derive(Debug, Default)]
pub struct QueueState {
    original: Vec<i64>,
    order: Vec<i64>,
    seed: Option<u32>,
    scope: Option<QueueShuffleScope>,
}

impl QueueState {
    pub fn reset(&mut self, tracks: &[i64]) {
        self.original = tracks.to_vec();
        self.order = tracks.to_vec();
        self.seed = None;
        self.scope = None;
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

    pub fn shuffle(
        &mut self,
        current: &[i64],
        seed: u32,
        pivot: Option<i64>,
    ) -> QueueShuffleResult {
        if self.seed.is_none() || current != self.order.as_slice() {
            self.reset(current);
        }
        self.order = shuffle_tracks(&self.original, seed, pivot);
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

    pub fn shuffle_scoped(
        &mut self,
        base: &[i64],
        seed: u32,
        pivot: Option<i64>,
        scope: QueueShuffleScope,
    ) -> QueueShuffleResult {
        self.original = base.to_vec();
        self.order = shuffle_tracks(base, seed, pivot);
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

pub fn shuffle(
    state: &mut QueueState,
    current: &[i64],
    index: usize,
    is_playing: bool,
    params: &Value,
) -> Result<QueueShuffleResult, ProtocolError> {
    let params = parse_params(params)?;
    let seed = params.seed.unwrap_or_else(rand::random::<u32>);
    let pivot = match params.pivot {
        Some(explicit) => explicit,
        None if is_playing => current.get(index).copied(),
        None => None,
    };
    Ok(state.shuffle(current, seed, pivot))
}

pub fn play_shuffled(state: &mut QueueState, tracks: &[i64], seed: u32) -> QueueShuffleResult {
    state.reset(tracks);
    state.shuffle(tracks, seed, None)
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
    use super::{play_shuffled, shuffle, QueueState};
    use serde_json::json;
    use talune_protocol::error_codes;
    use talune_protocol::payloads::QueueShuffleScope;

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
        let result = state.shuffle_scoped(&tracks(), 9, None, scope());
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
        state.shuffle_scoped(&tracks(), 9, None, scope());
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
}
