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
        let mut rest: Vec<usize> = (0..self.tracks.len())
            .filter(|index| *index != current)
            .collect();
        let mut rng = StdRng::seed_from_u64(seed as u64);
        rest.shuffle(&mut rng);
        self.order = std::iter::once(current).chain(rest).collect();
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
    use super::Queue;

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
}
