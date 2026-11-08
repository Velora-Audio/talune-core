use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use talune_protocol::payloads::{VideoGetParams, VideoGetResult};
use talune_protocol::video_limits;

use crate::images::{
    build_http_client, digest_hex, download_bytes, encode, extension_in, normalize_mime,
    DownloadPolicy, FetchFuture, FetchedImage, Formats, ImageCache, ImageError, ImageFetcher,
};

pub const VIDEO_CACHE_BUDGET_BYTES: u64 = 50 * 1024 * 1024 * 1024;
pub const VIDEO_CACHE_DIR: &str = "video";
const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
const HOST: &str = "resources.tidal.com";
const PATH_PREFIX: &str = "/videos/";
const TEMPLATE_URL: &str = "https://resources.tidal.com/videos/{id}/{size}x{size}.mp4";
const VIDEO_MIME: &str = "video/mp4";

pub(crate) const VIDEO_FORMATS: Formats = &[(VIDEO_MIME, "mp4")];

pub type VideoError = ImageError;

pub fn size_for_quality(_quality: &str) -> u32 {
    1280
}

pub fn is_allowed_video_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some(HOST)
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path().starts_with(PATH_PREFIX)
        && url.path().ends_with(".mp4")
}

const VIDEO_POLICY: DownloadPolicy = DownloadPolicy {
    formats: VIDEO_FORMATS,
    max_bytes: video_limits::MAX_BYTES,
    unsupported_type: "tipo de vídeo não suportado",
    over_limit: "vídeo acima do limite",
    network: "falha de rede no vídeo",
    unavailable: "origem de vídeo indisponível",
};

pub struct HttpVideoFetcher {
    http: reqwest::Client,
}

impl HttpVideoFetcher {
    pub fn new() -> Self {
        Self {
            http: build_http_client(TOTAL_TIMEOUT),
        }
    }

    async fn download(&self, url: &str) -> Result<FetchedImage, ImageError> {
        if !is_allowed_video_url(url) {
            return Err(ImageError::Invalid("origem de vídeo inválida"));
        }
        download_bytes(&self.http, url, &VIDEO_POLICY).await
    }
}

impl Default for HttpVideoFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageFetcher for HttpVideoFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> FetchFuture<'a> {
        Box::pin(self.download(url))
    }
}

#[derive(Clone)]
pub struct VideoService {
    fetcher: Arc<dyn ImageFetcher>,
    cache: Arc<ImageCache>,
}

impl VideoService {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self::with_parts(
            Arc::new(HttpVideoFetcher::new()),
            Self::cache_at(cache_dir, VIDEO_CACHE_BUDGET_BYTES),
        )
    }

    pub fn cache_at(dir: PathBuf, budget_bytes: u64) -> ImageCache {
        ImageCache::with_formats(
            dir,
            budget_bytes,
            VIDEO_FORMATS,
            video_limits::MAX_BYTES as u64,
        )
    }

    pub fn with_parts(fetcher: Arc<dyn ImageFetcher>, cache: ImageCache) -> Self {
        Self {
            fetcher,
            cache: Arc::new(cache),
        }
    }

    pub fn cache(&self) -> &ImageCache {
        &self.cache
    }

    pub async fn get(
        &self,
        params: &VideoGetParams,
        size: u32,
    ) -> Result<VideoGetResult, VideoError> {
        if !video_limits::is_size(size) {
            return Err(ImageError::InvalidRequest("size inválido"));
        }
        let video_id = params.video_id.as_str();
        if !video_limits::is_video_id(video_id) {
            return Err(ImageError::InvalidRequest("video_id inválido"));
        }
        let url = TEMPLATE_URL
            .replace("{id}", video_id)
            .replace("{size}", &size.to_string());
        let name = digest_hex(&format!("video:{video_id}:{size}"));
        if let Some((mime, bytes)) = self.cache.read(&name) {
            return Ok(to_video(encode(mime, &bytes)));
        }
        let fetched = self
            .fetcher
            .fetch(&url)
            .await
            .map_err(|error| match error {
                ImageError::Rejected => ImageError::NotFound,
                other => other,
            })?;
        let mime = normalize_mime(&fetched.content_type);
        if extension_in(VIDEO_FORMATS, &mime).is_none() {
            return Err(ImageError::Invalid("tipo de vídeo não suportado"));
        }
        if fetched.bytes.is_empty() || fetched.bytes.len() > video_limits::MAX_BYTES {
            return Err(ImageError::Invalid("vídeo fora do limite"));
        }
        self.cache.store(&name, &mime, &fetched.bytes);
        Ok(to_video(encode(&mime, &fetched.bytes)))
    }
}

fn to_video(encoded: talune_protocol::payloads::ImageGetResult) -> VideoGetResult {
    VideoGetResult {
        mime: encoded.mime,
        data_base64: encoded.data_base64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use talune_protocol::cover_settings;

    const CLIP: &[u8] = b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00isommp41-synthetic";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let id = rand::random::<u64>();
            Self(std::env::temp_dir().join(format!("talune-videos-{id:016x}")))
        }

        fn cache(&self, budget: u64) -> ImageCache {
            VideoService::cache_at(self.0.clone(), budget)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Scripted {
        calls: AtomicUsize,
        urls: Mutex<Vec<String>>,
        reply: Mutex<Result<(String, Vec<u8>), ImageError>>,
    }

    impl Scripted {
        fn ok(content_type: &str, bytes: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                urls: Mutex::new(Vec::new()),
                reply: Mutex::new(Ok((content_type.to_owned(), bytes.to_vec()))),
            })
        }

        fn failing(error: ImageError) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                urls: Mutex::new(Vec::new()),
                reply: Mutex::new(Err(error)),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl ImageFetcher for Scripted {
        fn fetch<'a>(&'a self, url: &'a str) -> FetchFuture<'a> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.urls.lock().unwrap().push(url.to_owned());
            let reply = self.reply.lock().unwrap().clone();
            Box::pin(async move {
                reply.map(|(content_type, bytes)| FetchedImage {
                    content_type,
                    bytes,
                })
            })
        }
    }

    fn service(scratch: &Scratch, fetcher: Arc<Scripted>) -> VideoService {
        VideoService::with_parts(fetcher, scratch.cache(VIDEO_CACHE_BUDGET_BYTES))
    }

    fn params(video_id: &str) -> VideoGetParams {
        VideoGetParams {
            video_id: video_id.to_owned(),
        }
    }

    #[test]
    fn quality_maps_to_the_approved_sizes() {
        assert_eq!(size_for_quality("maximum"), 1280);
        for quality in cover_settings::QUALITIES {
            assert_eq!(size_for_quality(quality), 1280);
        }
    }

    #[test]
    fn allowed_urls_are_exact_host_https_and_mp4_under_videos() {
        assert!(is_allowed_video_url(
            "https://resources.tidal.com/videos/aa/bb/cc/640x640.mp4"
        ));
        for url in [
            "http://resources.tidal.com/videos/aa/640x640.mp4",
            "https://images.tidal.com/videos/aa/640x640.mp4",
            "https://resources.tidal.com.evil.example/videos/aa/640x640.mp4",
            "https://user:pass@resources.tidal.com/videos/aa/640x640.mp4",
            "https://resources.tidal.com:8443/videos/aa/640x640.mp4",
            "https://resources.tidal.com/videos/aa/640x640.mp4?token=x",
            "https://resources.tidal.com/videos/aa/640x640.mp4#frag",
            "https://resources.tidal.com/images/aa/640x640.jpg",
            "https://resources.tidal.com/videos/aa/640x640.jpg",
            "file:///videos/aa/640x640.mp4",
            "not a url",
        ] {
            assert!(!is_allowed_video_url(url), "{url}");
        }
    }

    #[tokio::test]
    async fn fetches_the_template_url_for_id_and_size_and_returns_bytes() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("video/mp4", CLIP);
        let service = service(&scratch, fetcher.clone());
        let result = service.get(&params("aa/bb/cc"), 640).await.unwrap();
        assert_eq!(result.mime, "video/mp4");
        assert_eq!(STANDARD.decode(result.data_base64).unwrap(), CLIP);
        assert_eq!(
            fetcher.urls.lock().unwrap().as_slice(),
            ["https://resources.tidal.com/videos/aa/bb/cc/640x640.mp4"]
        );
    }

    #[tokio::test]
    async fn cache_hit_skips_the_network_and_each_size_is_cached_apart() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("video/mp4", CLIP);
        let first = service(&scratch, fetcher.clone());
        first.get(&params("aa/bb"), 640).await.unwrap();
        first.get(&params("aa/bb"), 640).await.unwrap();
        assert_eq!(fetcher.calls(), 1);
        first.get(&params("aa/bb"), 1280).await.unwrap();
        assert_eq!(fetcher.calls(), 2);

        let second = service(&scratch, fetcher.clone());
        let hit = second.get(&params("aa/bb"), 640).await.unwrap();
        assert_eq!(hit.mime, "video/mp4");
        assert_eq!(fetcher.calls(), 2);
    }

    #[tokio::test]
    async fn invalid_ids_and_sizes_never_reach_the_fetcher() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("video/mp4", CLIP);
        let service = service(&scratch, fetcher.clone());
        for size in [0, 1, 100, 480, 1080, 1500] {
            let error = service.get(&params("aa/bb"), size).await.unwrap_err();
            assert_eq!(error.code(), "invalid_request", "{size}");
        }
        for id in [
            "",
            "aa//bb",
            "../etc/passwd",
            "aa/bb.mp4",
            "t:00112233445566778899aabbccddeeff",
            "https://resources.tidal.com/videos/a/b/640x640.mp4",
            "aa/bb?token=x",
        ] {
            let error = service.get(&params(id), 640).await.unwrap_err();
            assert_eq!(error.code(), "invalid_request", "{id}");
        }
        assert_eq!(fetcher.calls(), 0);
    }

    #[tokio::test]
    async fn origin_rejection_and_upstream_failures_keep_their_class() {
        let scratch = Scratch::new();
        for (error, expected, code, retryable) in [
            (
                ImageError::Rejected,
                ImageError::NotFound,
                "not_found",
                false,
            ),
            (
                ImageError::NotFound,
                ImageError::NotFound,
                "not_found",
                false,
            ),
            (
                ImageError::RateLimited(Some(7)),
                ImageError::RateLimited(Some(7)),
                "rate_limited",
                true,
            ),
            (
                ImageError::Upstream("falha"),
                ImageError::Upstream("falha"),
                "internal",
                true,
            ),
        ] {
            let service = service(&scratch, Scripted::failing(error));
            let got = service.get(&params("aa/bb"), 640).await.unwrap_err();
            assert_eq!(got, expected);
            assert_eq!(got.code(), code);
            assert_eq!(got.retryable(), retryable);
        }
    }

    #[tokio::test]
    async fn oversize_empty_and_wrong_type_are_refused_and_not_cached() {
        let scratch = Scratch::new();
        let oversize = vec![7u8; video_limits::MAX_BYTES + 1];
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("video/mp4", oversize),
            ("video/mp4", Vec::new()),
            ("image/jpeg", b"jpeg".to_vec()),
            ("text/html", b"<html></html>".to_vec()),
            ("", CLIP.to_vec()),
        ];
        for (content_type, bytes) in cases {
            let service = service(&scratch, Scripted::ok(content_type, &bytes));
            let error = service.get(&params("aa/bb"), 640).await.unwrap_err();
            assert_eq!(error.code(), "internal", "{content_type}");
            assert!(!error.retryable());
        }
        assert_eq!(scratch.cache(1).total_bytes(), 0);
    }

    #[tokio::test]
    async fn content_type_parameters_and_case_are_normalized() {
        let scratch = Scratch::new();
        let service = service(&scratch, Scripted::ok("Video/MP4; codecs=avc1", CLIP));
        let result = service.get(&params("aa/bb"), 640).await.unwrap();
        assert_eq!(result.mime, "video/mp4");
    }

    #[tokio::test]
    async fn disk_holds_only_bytes_under_hashed_mp4_names() {
        let scratch = Scratch::new();
        let service = service(&scratch, Scripted::ok("video/mp4", CLIP));
        service.get(&params("aa/bb"), 640).await.unwrap();
        let files: Vec<_> = std::fs::read_dir(&scratch.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let name = files[0].file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.ends_with(".mp4"));
        let stem = name.trim_end_matches(".mp4");
        assert_eq!(stem.len(), 64);
        assert!(stem.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(!name.contains("tidal") && !name.contains("aa"));
        assert_eq!(std::fs::read(&files[0]).unwrap(), CLIP);
    }

    #[test]
    fn cache_prunes_least_recently_used_over_budget_and_ignores_other_files() {
        let scratch = Scratch::new();
        let cache = scratch.cache(25);
        cache.store("aa", "video/mp4", &[1u8; 10]);
        std::thread::sleep(Duration::from_millis(30));
        cache.store("bb", "video/mp4", &[2u8; 10]);
        std::thread::sleep(Duration::from_millis(30));
        assert!(cache.read("aa").is_some());
        std::thread::sleep(Duration::from_millis(30));
        cache.store("cc", "video/mp4", &[3u8; 10]);
        assert!(cache.total_bytes() <= 25);
        assert!(cache.read("aa").is_some());
        assert!(cache.read("bb").is_none());
        assert!(cache.read("cc").is_some());

        std::fs::write(scratch.0.join("note.txt"), b"keep").unwrap();
        std::fs::write(scratch.0.join("image.jpg"), b"keep").unwrap();
        cache.store("dd", "video/mp4", &[4u8; 10]);
        assert!(scratch.0.join("note.txt").exists());
        assert!(scratch.0.join("image.jpg").exists());
        cache.store("ee", "image/jpeg", &[5u8; 10]);
        assert!(cache.read("ee").is_none());
    }

    #[test]
    fn error_messages_never_carry_urls_or_tokens() {
        for error in [
            ImageError::InvalidRequest("video_id inválido"),
            ImageError::NotFound,
            ImageError::Rejected,
            ImageError::RateLimited(None),
            ImageError::Upstream("falha de rede no vídeo"),
            ImageError::Invalid("vídeo acima do limite"),
            ImageError::Invalid("origem de vídeo inválida"),
        ] {
            let text = format!("{error} {error:?}");
            assert!(!text.contains("http"));
            assert!(!text.contains("token"));
        }
    }

    #[tokio::test]
    async fn real_fetcher_refuses_origins_outside_the_allowlist_before_any_io() {
        let fetcher = HttpVideoFetcher::new();
        for url in [
            "http://resources.tidal.com/videos/aa/640x640.mp4",
            "https://evil.example/videos/aa/640x640.mp4",
            "https://images.tidal.com/videos/aa/640x640.mp4",
            "https://127.0.0.1:1/videos/aa/640x640.mp4",
            "file:///etc/passwd",
        ] {
            let error = fetcher.fetch(url).await.err().expect(url);
            assert_eq!(error, ImageError::Invalid("origem de vídeo inválida"));
        }
    }

    #[test]
    fn video_and_image_caches_do_not_see_each_others_files() {
        let scratch = Scratch::new();
        let video = scratch.cache(VIDEO_CACHE_BUDGET_BYTES);
        let image = ImageCache::new(scratch.0.clone(), VIDEO_CACHE_BUDGET_BYTES);
        video.store("aa", "video/mp4", &[1u8; 8]);
        image.store("bb", "image/png", &[2u8; 8]);
        assert_eq!(video.total_bytes(), 8);
        assert_eq!(image.total_bytes(), 8);
        assert!(video.read("bb").is_none());
        assert!(image.read("aa").is_none());
    }
}
