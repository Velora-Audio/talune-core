use anyhow::{anyhow, Result};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;

#[derive(Debug, Clone)]
pub struct Queue {
    tracks: Vec<i64>,
    order: Vec<usize>,
    position: usize,
    seed: Option<u32>,
}

pub fn shuffle_tracks(tracks: &[i64], seed: u32, pivot: Option<i64>) -> Vec<i64> {
    if tracks.is_empty() {
        return Vec::new();
    }
    let pivot = pivot
        .and_then(|pivot| tracks.iter().position(|track| *track == pivot))
        .unwrap_or(0);
    shuffled_indices(tracks.len(), pivot, seed)
        .into_iter()
        .map(|index| tracks[index])
        .collect()
}

fn shuffled_indices(len: usize, pivot: usize, seed: u32) -> Vec<usize> {
    let mut rest: Vec<usize> = (0..len).filter(|index| *index != pivot).collect();
    let mut rng = StdRng::seed_from_u64(u64::from(seed));
    rest.shuffle(&mut rng);
    std::iter::once(pivot).chain(rest).collect()
}

impl Queue {
    pub fn new(tracks: Vec<i64>) -> Result<Self> {
        if tracks.is_empty() {
            return Err(anyhow!("fila vazia"));
        }
        let len = tracks.len();
        Ok(Self {
            tracks,
            order: (0..len).collect(),
            position: 0,
            seed: None,
        })
    }

    pub fn shuffle(&mut self, seed: u32) {
        let current = self.order[self.position];
        self.order = shuffled_indices(self.tracks.len(), current, seed);
        self.position = 0;
        self.seed = Some(seed);
    }

    pub fn unshuffle(&mut self) {
        let current = self.order[self.position];
        self.order = (0..self.tracks.len()).collect();
        self.position = self
            .order
            .iter()
            .position(|index| *index == current)
            .unwrap_or(0);
        self.seed = None;
    }

    pub fn ordered(&self) -> Vec<i64> {
        self.order.iter().map(|index| self.tracks[*index]).collect()
    }

    pub fn seed(&self) -> Option<u32> {
        self.seed
    }
}

#[cfg(test)]
mod tests {
    use super::{shuffle_tracks, Queue};

    fn ids() -> Vec<i64> {
        (1..=10).collect()
    }

    #[test]
    fn same_seed_same_order() {
        let mut first = Queue::new(ids()).unwrap();
        let mut second = Queue::new(ids()).unwrap();
        first.shuffle(42);
        second.shuffle(42);
        assert_eq!(first.ordered(), second.ordered());
    }

    #[test]
    fn keeps_current_track_as_pivot() {
        let tracks = ids();
        let mut queue = Queue::new(tracks.clone()).unwrap();
        queue.shuffle(7);
        assert_eq!(queue.ordered()[0], tracks[0]);
    }

    #[test]
    fn keeps_every_track_once() {
        let tracks = ids();
        let mut queue = Queue::new(tracks.clone()).unwrap();
        queue.shuffle(99);
        let mut ordered = queue.ordered();
        ordered.sort();
        assert_eq!(ordered, tracks);
    }

    #[test]
    fn unshuffle_restores_album_order() {
        let tracks = ids();
        let mut queue = Queue::new(tracks.clone()).unwrap();
        queue.shuffle(5);
        queue.unshuffle();
        assert_eq!(queue.ordered(), tracks);
        assert!(queue.seed().is_none());
    }

    #[test]
    fn helper_matches_queue_order() {
        let tracks = ids();
        let mut queue = Queue::new(tracks.clone()).unwrap();
        queue.shuffle(42);
        assert_eq!(
            shuffle_tracks(&tracks, 42, Some(tracks[0])),
            queue.ordered()
        );
    }

    #[test]
    fn helper_puts_the_pivot_first() {
        let tracks = ids();
        assert_eq!(shuffle_tracks(&tracks, 7, Some(4))[0], 4);
        assert_eq!(shuffle_tracks(&tracks, 7, None)[0], tracks[0]);
        assert_eq!(shuffle_tracks(&tracks, 7, Some(999))[0], tracks[0]);
    }

    #[test]
    fn helper_is_deterministic_with_seed_zero() {
        let tracks = ids();
        let first = shuffle_tracks(&tracks, 0, Some(3));
        let second = shuffle_tracks(&tracks, 0, Some(3));
        assert_eq!(first, second);
        assert_eq!(first[0], 3);
    }

    #[test]
    fn helper_keeps_every_track_once() {
        let tracks = ids();
        let mut ordered = shuffle_tracks(&tracks, 11, Some(6));
        ordered.sort();
        assert_eq!(ordered, tracks);
    }

    #[test]
    fn helper_handles_empty_and_single_track() {
        assert!(shuffle_tracks(&[], 1, None).is_empty());
        assert!(shuffle_tracks(&[], 1, Some(1)).is_empty());
        assert_eq!(shuffle_tracks(&[9], 1, None), vec![9]);
        assert_eq!(shuffle_tracks(&[9], 1, Some(9)), vec![9]);
    }
}
