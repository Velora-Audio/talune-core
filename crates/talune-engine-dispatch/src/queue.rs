use talune_protocol::payloads::{QueueSnapshot, QueueSource};

#[derive(Debug, Default)]
#[allow(dead_code)]
pub struct QueueState {
    original: Vec<i64>,
    order: Vec<i64>,
    seed: Option<u32>,
}

impl QueueState {
    #[allow(dead_code)]
    pub fn reset(&mut self, tracks: &[i64]) {
        self.original = tracks.to_vec();
        self.order = tracks.to_vec();
        self.seed = None;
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
        }
    }
}
