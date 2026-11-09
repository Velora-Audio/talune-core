use std::time::{SystemTime, UNIX_EPOCH};

use crate::images::ImageCache;

const IMAGE_SHARE: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverCacheUsage {
    pub files: u64,
    pub bytes: u64,
    pub max_bytes: u64,
    pub oldest: Option<u64>,
    pub newest: Option<u64>,
}

pub fn split_budget(max_bytes: u64) -> (u64, u64) {
    let images = max_bytes / IMAGE_SHARE;
    (images, max_bytes - images)
}

pub fn stats(images: &ImageCache, videos: &ImageCache, max_bytes: u64) -> CoverCacheUsage {
    let images = images.usage();
    let videos = videos.usage();
    CoverCacheUsage {
        files: images.files + videos.files,
        bytes: images.bytes + videos.bytes,
        max_bytes,
        oldest: unix_seconds(earliest(images.oldest, videos.oldest)),
        newest: unix_seconds(latest(images.newest, videos.newest)),
    }
}

pub fn prune(images: &ImageCache, videos: &ImageCache, max_bytes: u64) -> (u64, u64) {
    let (image_budget, video_budget) = split_budget(max_bytes);
    let (image_removed, image_freed) = images.prune_to(image_budget);
    let (video_removed, video_freed) = videos.prune_to(video_budget);
    (image_removed + video_removed, image_freed + video_freed)
}

pub fn clear(images: &ImageCache, videos: &ImageCache) -> u64 {
    images.clear() + videos.clear()
}

fn earliest(left: Option<SystemTime>, right: Option<SystemTime>) -> Option<SystemTime> {
    match (left, right) {
        (Some(left), Some(right)) if left <= right => Some(left),
        (Some(_), Some(right)) => Some(right),
        (Some(left), None) => Some(left),
        (None, right) => right,
    }
}

fn latest(left: Option<SystemTime>, right: Option<SystemTime>) -> Option<SystemTime> {
    match (left, right) {
        (Some(left), Some(right)) if left >= right => Some(left),
        (Some(_), Some(right)) => Some(right),
        (Some(left), None) => Some(left),
        (None, right) => right,
    }
}

fn unix_seconds(time: Option<SystemTime>) -> Option<u64> {
    time.map(|value| {
        value
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::{ImageCache, IMAGE_FORMATS};
    use crate::videos::VideoService;
    use std::path::PathBuf;
    use std::time::Duration;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let id = rand::random::<u64>();
            Self(std::env::temp_dir().join(format!("talune-cover-cache-{id:016x}")))
        }

        fn images(&self, budget: u64) -> ImageCache {
            ImageCache::with_formats(
                self.0.join("images"),
                budget,
                IMAGE_FORMATS,
                talune_protocol::image_limits::MAX_BYTES as u64,
            )
        }

        fn videos(&self, budget: u64) -> ImageCache {
            VideoService::cache_at(self.0.join("video"), budget)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_budget_splits_into_third_and_two_thirds() {
        assert_eq!(split_budget(0), (0, 0));
        assert_eq!(split_budget(3), (1, 2));
        assert_eq!(split_budget(1024), (341, 683));
        assert_eq!(split_budget(1024 * 1024), (349_525, 699_051));
    }

    #[test]
    fn stats_join_images_and_clips_under_the_effective_budget() {
        let scratch = Scratch::new();
        let images = scratch.images(1024);
        let videos = scratch.videos(1024);
        let empty = stats(&images, &videos, 1024);
        assert_eq!(empty.files, 0);
        assert_eq!(empty.oldest, None);
        assert_eq!(empty.newest, None);

        images.store("aa", "image/png", &[1u8; 10]);
        videos.store("bb", "video/mp4", &[2u8; 20]);
        let usage = stats(&images, &videos, 1024);
        assert_eq!(usage.files, 2);
        assert_eq!(usage.bytes, 30);
        assert_eq!(usage.max_bytes, 1024);
        assert!(usage.oldest.is_some() && usage.newest.is_some());
        assert!(usage.oldest <= usage.newest);
    }

    #[test]
    fn prune_applies_each_side_of_the_budget() {
        let scratch = Scratch::new();
        let images = scratch.images(1024);
        let videos = scratch.videos(1024);
        for name in ["aa", "bb", "cc", "dd"] {
            images.store(name, "image/png", &[1u8; 10]);
            std::thread::sleep(Duration::from_millis(20));
        }
        for name in ["va", "vb"] {
            videos.store(name, "video/mp4", &[2u8; 10]);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(images.usage().bytes, 40);
        assert_eq!(videos.usage().bytes, 20);

        let (removed, freed) = prune(&images, &videos, 30);
        assert_eq!(images.usage().bytes, 10);
        assert_eq!(videos.usage().bytes, 20);
        assert_eq!(removed, 3);
        assert_eq!(freed, 30);
        assert_eq!(prune(&images, &videos, 30).0, 0);
    }

    #[test]
    fn clear_removes_both_sides_and_counts_files() {
        let scratch = Scratch::new();
        let images = scratch.images(1024);
        let videos = scratch.videos(1024);
        images.store("aa", "image/png", &[1u8; 10]);
        videos.store("bb", "video/mp4", &[2u8; 10]);
        assert_eq!(clear(&images, &videos), 2);
        assert_eq!(stats(&images, &videos, 1024).files, 0);
        assert_eq!(clear(&images, &videos), 0);
    }
}
