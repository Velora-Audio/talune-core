use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;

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
