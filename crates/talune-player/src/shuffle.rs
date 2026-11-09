use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;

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

#[cfg(test)]
mod tests {
    use super::shuffle_tracks;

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
}
