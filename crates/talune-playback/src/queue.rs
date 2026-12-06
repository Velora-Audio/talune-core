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
    blocked: std::collections::HashSet<i64>,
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
            blocked: std::collections::HashSet::new(),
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

    /// Bloqueia/desbloqueia uma faixa: bloqueadas somem de `upcoming`.
    pub fn set_blocked(&mut self, track: i64, blocked: bool) {
        if blocked {
            self.blocked.insert(track);
        } else {
            self.blocked.remove(&track);
        }
    }

    pub fn is_blocked(&self, track: i64) -> bool {
        self.blocked.contains(&track)
    }

    /// As próximas faixas a tocar (depois da atual), sem as bloqueadas.
    pub fn upcoming(&self) -> Vec<i64> {
        self.order
            .iter()
            .skip(self.position + 1)
            .map(|index| self.tracks[*index])
            .filter(|track| !self.blocked.contains(track))
            .collect()
    }

    /// Insere uma faixa logo depois da atual (toca a seguir).
    pub fn insert_next(&mut self, track: i64) {
        self.tracks.push(track);
        let at = (self.position + 1).min(self.order.len());
        self.order.insert(at, self.tracks.len() - 1);
    }

    /// Remove a ocorrência na posição `pos` da ordem (0 = primeira).
    /// A atual nunca é removida por aqui; devolve a faixa removida.
    pub fn remove_at(&mut self, pos: usize) -> Option<i64> {
        if pos == self.position || pos >= self.order.len() {
            return None;
        }
        let removed = self.order.remove(pos);
        if pos < self.position {
            self.position -= 1;
        }
        Some(self.tracks[removed])
    }

    /// Move a ocorrência de `from` para `to` na ordem.
    pub fn move_at(&mut self, from: usize, to: usize) -> bool {
        if from >= self.order.len() || to >= self.order.len() || from == to {
            return false;
        }
        let current = self.order[self.position];
        let item = self.order.remove(from);
        self.order.insert(to, item);
        self.position = self
            .order
            .iter()
            .position(|index| *index == current)
            .unwrap_or(0);
        true
    }

    /// Avança para a próxima faixa não bloqueada; `None` no fim da fila.
    pub fn advance(&mut self) -> Option<i64> {
        let mut next = self.position + 1;
        while next < self.order.len() {
            let track = self.tracks[self.order[next]];
            if !self.blocked.contains(&track) {
                self.position = next;
                return Some(track);
            }
            next += 1;
        }
        None
    }

    pub fn current(&self) -> Option<i64> {
        self.order
            .get(self.position)
            .map(|index| self.tracks[*index])
    }
}

#[cfg(test)]
mod tests {
    use super::Queue;
    use talune_player::shuffle_tracks;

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
        assert_eq!(shuffle_tracks(&tracks, 7, Some(999))[0], tracks[0]);
        let no_pivot = shuffle_tracks(&tracks, 7, None);
        assert_eq!(no_pivot.len(), tracks.len());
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
    fn rich_queue_operations() {
        let mut queue = Queue::new(ids()).expect("fila");
        assert_eq!(queue.current(), Some(1));
        queue.insert_next(99);
        assert_eq!(queue.ordered()[1], 99);
        assert_eq!(queue.advance(), Some(99));
        queue.set_blocked(3, true);
        assert!(!queue.upcoming().contains(&3));
        assert_eq!(queue.advance(), Some(2));
        assert_eq!(queue.advance(), Some(4), "bloqueada deve ser pulada");
        assert!(queue.move_at(0, 2));
        assert_eq!(queue.remove_at(0), Some(99));
        assert_eq!(queue.remove_at(usize::MAX), None);
    }

    #[test]
    fn helper_handles_empty_and_single_track() {
        assert!(shuffle_tracks(&[], 1, None).is_empty());
        assert!(shuffle_tracks(&[], 1, Some(1)).is_empty());
        assert_eq!(shuffle_tracks(&[9], 1, None), vec![9]);
        assert_eq!(shuffle_tracks(&[9], 1, Some(9)), vec![9]);
    }
}
