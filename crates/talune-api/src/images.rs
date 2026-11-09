use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sha2::{Digest, Sha256};
use talune_protocol::image_limits;
use talune_protocol::payloads::{ImageGetParams, ImageGetResult};

use crate::image_ticket::{self, TicketRegistry};

pub const DEFAULT_CACHE_BUDGET_BYTES: u64 = 256 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RETRY_AFTER_SECS: u64 = 30;
const TEMPLATE_URL: &str = "https://resources.tidal.com/images/{id}/{size}x{size}.jpg";

pub(crate) type Formats = &'static [(&'static str, &'static str)];

pub(crate) const IMAGE_FORMATS: Formats = &[
    ("image/jpeg", "jpg"),
    ("image/png", "png"),
    ("image/webp", "webp"),
    ("image/avif", "avif"),
    ("image/gif", "gif"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    InvalidRequest(&'static str),
    TicketExpired,
    NotFound,
    Rejected,
    RateLimited(Option<u64>),
    Upstream(&'static str),
    Invalid(&'static str),
}

impl ImageError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::TicketExpired | Self::NotFound => "not_found",
            Self::RateLimited(_) => "rate_limited",
            Self::Rejected | Self::Upstream(_) | Self::Invalid(_) => "internal",
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(self, Self::RateLimited(_) | Self::Upstream(_))
    }

    pub fn retry_after_seconds(&self) -> Option<u64> {
        match self {
            Self::RateLimited(value) => *value,
            _ => None,
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::InvalidRequest(text) | Self::Upstream(text) | Self::Invalid(text) => text,
            Self::TicketExpired => "ticket de imagem expirado",
            Self::NotFound => "imagem não encontrada",
            Self::RateLimited(_) => "limite do serviço",
            Self::Rejected => "origem recusou a imagem",
        }
    }
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ImageError {}

pub struct FetchedImage {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

pub type FetchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<FetchedImage, ImageError>> + Send + 'a>>;

pub trait ImageFetcher: Send + Sync {
    fn fetch<'a>(&'a self, url: &'a str) -> FetchFuture<'a>;
}

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

pub(crate) fn build_http_client(total_timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(total_timeout)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub(crate) struct DownloadPolicy {
    pub formats: Formats,
    pub max_bytes: usize,
    pub unsupported_type: &'static str,
    pub over_limit: &'static str,
    pub network: &'static str,
    pub unavailable: &'static str,
}

pub(crate) async fn download_bytes(
    http: &reqwest::Client,
    url: &str,
    policy: &DownloadPolicy,
) -> Result<FetchedImage, ImageError> {
    let mut response = http
        .get(url)
        .send()
        .await
        .map_err(|_| ImageError::Upstream(policy.network))?;
    let status = response.status().as_u16();
    match status {
        200..=299 => {}
        401 | 403 => return Err(ImageError::Rejected),
        404 => return Err(ImageError::NotFound),
        429 => {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(|value| value.min(MAX_RETRY_AFTER_SECS));
            return Err(ImageError::RateLimited(retry_after));
        }
        _ => return Err(ImageError::Upstream(policy.unavailable)),
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(normalize_mime)
        .unwrap_or_default();
    if extension_in(policy.formats, &content_type).is_none() {
        return Err(ImageError::Invalid(policy.unsupported_type));
    }
    if response
        .content_length()
        .is_some_and(|length| length > policy.max_bytes as u64)
    {
        return Err(ImageError::Invalid(policy.over_limit));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ImageError::Upstream(policy.network))?
    {
        if bytes.len() + chunk.len() > policy.max_bytes {
            return Err(ImageError::Invalid(policy.over_limit));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(FetchedImage {
        content_type,
        bytes,
    })
}

const IMAGE_POLICY: DownloadPolicy = DownloadPolicy {
    formats: IMAGE_FORMATS,
    max_bytes: image_limits::MAX_BYTES,
    unsupported_type: "tipo de imagem não suportado",
    over_limit: "imagem acima do limite",
    network: "falha de rede na imagem",
    unavailable: "origem de imagem indisponível",
};

pub struct HttpImageFetcher {
    http: reqwest::Client,
}

impl HttpImageFetcher {
    pub fn new() -> Self {
        Self {
            http: build_http_client(TOTAL_TIMEOUT),
        }
    }

    async fn download(&self, url: &str) -> Result<FetchedImage, ImageError> {
        if image_ticket::allowed_source_url(url).is_none() {
            return Err(ImageError::Invalid("origem de imagem inválida"));
        }
        download_bytes(&self.http, url, &IMAGE_POLICY).await
    }
}

impl Default for HttpImageFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageFetcher for HttpImageFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> FetchFuture<'a> {
        Box::pin(self.download(url))
    }
}

pub(crate) fn normalize_mime(raw: &str) -> String {
    raw.split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

pub(crate) fn extension_in(formats: Formats, mime: &str) -> Option<&'static str> {
    formats
        .iter()
        .find(|(known, _)| *known == mime)
        .map(|(_, extension)| *extension)
}

fn extension_for(mime: &str) -> Option<&'static str> {
    extension_in(IMAGE_FORMATS, mime)
}

fn mime_in(formats: Formats, extension: &str) -> Option<&'static str> {
    formats
        .iter()
        .find(|(_, known)| *known == extension)
        .map(|(mime, _)| *mime)
}

pub(crate) fn digest_hex(key: &str) -> String {
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheUsage {
    pub files: u64,
    pub bytes: u64,
    pub oldest: Option<SystemTime>,
    pub newest: Option<SystemTime>,
}

pub struct ImageCache {
    dir: PathBuf,
    budget_bytes: AtomicU64,
    formats: Formats,
    max_entry_bytes: u64,
    gate: Mutex<()>,
}

impl ImageCache {
    pub fn new(dir: PathBuf, budget_bytes: u64) -> Self {
        Self::with_formats(
            dir,
            budget_bytes,
            IMAGE_FORMATS,
            image_limits::MAX_BYTES as u64,
        )
    }

    pub(crate) fn with_formats(
        dir: PathBuf,
        budget_bytes: u64,
        formats: Formats,
        max_entry_bytes: u64,
    ) -> Self {
        Self {
            dir,
            budget_bytes: AtomicU64::new(budget_bytes),
            formats,
            max_entry_bytes,
            gate: Mutex::new(()),
        }
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes.load(Ordering::SeqCst)
    }

    pub fn set_budget(&self, budget_bytes: u64) {
        self.budget_bytes.store(budget_bytes, Ordering::SeqCst);
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn read(&self, name: &str) -> Option<(&'static str, Vec<u8>)> {
        let _gate = self.gate.lock().unwrap_or_else(|error| error.into_inner());
        for (mime, extension) in self.formats.iter().copied() {
            let path = self.dir.join(format!("{name}.{extension}"));
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if metadata.len() == 0 || metadata.len() > self.max_entry_bytes {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) {
                let _ = file.set_modified(SystemTime::now());
            }
            return Some((mime, bytes));
        }
        None
    }

    pub fn store(&self, name: &str, mime: &str, bytes: &[u8]) {
        let Some(extension) = extension_in(self.formats, mime) else {
            return;
        };
        let _gate = self.gate.lock().unwrap_or_else(|error| error.into_inner());
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let temporary = self.dir.join(format!("{name}.part"));
        let target = self.dir.join(format!("{name}.{extension}"));
        if std::fs::write(&temporary, bytes).is_err()
            || std::fs::rename(&temporary, &target).is_err()
        {
            let _ = std::fs::remove_file(&temporary);
            return;
        }
        self.evict(self.budget_bytes(), Some(&target));
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries().iter().map(|entry| entry.1).sum()
    }

    pub fn usage(&self) -> CacheUsage {
        let entries = self.entries();
        let mut usage = CacheUsage {
            files: entries.len() as u64,
            ..CacheUsage::default()
        };
        for (_, length, modified) in entries {
            usage.bytes += length;
            usage.oldest = Some(match usage.oldest {
                Some(current) if current <= modified => current,
                _ => modified,
            });
            usage.newest = Some(match usage.newest {
                Some(current) if current >= modified => current,
                _ => modified,
            });
        }
        usage
    }

    pub fn prune_to(&self, budget_bytes: u64) -> (u64, u64) {
        let _gate = self.gate.lock().unwrap_or_else(|error| error.into_inner());
        self.evict(budget_bytes, None)
    }

    pub fn clear(&self) -> u64 {
        let _gate = self.gate.lock().unwrap_or_else(|error| error.into_inner());
        let mut removed = 0;
        for (path, _, _) in self.entries() {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    fn entries(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let Ok(read) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        read.filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                let extension = path.extension()?.to_str()?;
                mime_in(self.formats, extension)?;
                let metadata = entry.metadata().ok()?;
                let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                Some((path, metadata.len(), modified))
            })
            .collect()
    }

    fn evict(&self, budget_bytes: u64, keep: Option<&Path>) -> (u64, u64) {
        let mut entries = self.entries();
        let mut total: u64 = entries.iter().map(|entry| entry.1).sum();
        if total <= budget_bytes {
            return (0, 0);
        }
        entries.sort_by_key(|entry| entry.2);
        let mut removed = 0;
        let mut freed = 0;
        for (path, length, _) in entries {
            if total <= budget_bytes {
                break;
            }
            if keep == Some(path.as_path()) {
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(length);
                removed += 1;
                freed += length;
            }
        }
        (removed, freed)
    }
}

#[derive(Clone)]
pub struct ImageService {
    fetcher: Arc<dyn ImageFetcher>,
    tickets: Arc<TicketRegistry>,
    cache: Arc<ImageCache>,
}

impl ImageService {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self::with_parts(
            Arc::new(HttpImageFetcher::new()),
            image_ticket::global(),
            ImageCache::new(cache_dir, DEFAULT_CACHE_BUDGET_BYTES),
        )
    }

    pub fn with_parts(
        fetcher: Arc<dyn ImageFetcher>,
        tickets: Arc<TicketRegistry>,
        cache: ImageCache,
    ) -> Self {
        Self {
            fetcher,
            tickets,
            cache: Arc::new(cache),
        }
    }

    pub fn cache(&self) -> &ImageCache {
        &self.cache
    }

    pub fn set_cache_budget(&self, max_bytes: u64) {
        let (image_bytes, _) = crate::cover_cache::split_budget(max_bytes);
        self.cache.set_budget(image_bytes);
    }

    pub async fn get(&self, params: &ImageGetParams) -> Result<ImageGetResult, ImageError> {
        if params.size.is_some_and(|size| !image_limits::is_size(size)) {
            return Err(ImageError::InvalidRequest("size inválido"));
        }
        let image_id = params.image_id.as_str();
        let ticket_url = if image_limits::is_ticket(image_id) {
            Some(
                self.tickets
                    .resolve(image_id)
                    .ok_or(ImageError::TicketExpired)?,
            )
        } else if image_limits::is_template_id(image_id) {
            None
        } else {
            return Err(ImageError::InvalidRequest("image_id inválido"));
        };
        let key = match &ticket_url {
            Some(url) => format!("url:{url}"),
            None => format!("id:{image_id}:max"),
        };
        let name = digest_hex(&key);
        if let Some((mime, bytes)) = self.cache.read(&name) {
            return Ok(encode(mime, &bytes));
        }
        let fetched = match &ticket_url {
            Some(url) => self.fetch_ticket(url).await?,
            None => self.fetch_template(image_id).await?,
        };
        let mime = normalize_mime(&fetched.content_type);
        if extension_for(&mime).is_none() {
            return Err(ImageError::Invalid("tipo de imagem não suportado"));
        }
        if fetched.bytes.is_empty() || fetched.bytes.len() > image_limits::MAX_BYTES {
            return Err(ImageError::Invalid("imagem fora do limite"));
        }
        self.cache.store(&name, &mime, &fetched.bytes);
        Ok(encode(&mime, &fetched.bytes))
    }

    async fn fetch_ticket(&self, url: &str) -> Result<FetchedImage, ImageError> {
        self.fetcher.fetch(url).await.map_err(|error| match error {
            ImageError::Rejected => ImageError::TicketExpired,
            error => error,
        })
    }

    async fn fetch_template(&self, image_id: &str) -> Result<FetchedImage, ImageError> {
        for size in image_limits::SIZES
            .iter()
            .rev()
            .copied()
            .filter(|size| *size <= image_limits::MAX_SIZE)
        {
            let url = TEMPLATE_URL
                .replace("{id}", image_id)
                .replace("{size}", &size.to_string());
            match self.fetcher.fetch(&url).await {
                Ok(fetched) => return Ok(fetched),
                Err(ImageError::Rejected | ImageError::NotFound) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(ImageError::NotFound)
    }
}

pub(crate) fn encode(mime: &str, bytes: &[u8]) -> ImageGetResult {
    ImageGetResult {
        mime: mime.to_owned(),
        data_base64: STANDARD.encode(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SIGNED: &str = "https://images.tidal.com/0/fixture/path.jpg?token=SYNTHETIC-TOKEN";
    const PIXEL: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic-image-bytes";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let id = rand::random::<u64>();
            let dir = std::env::temp_dir().join(format!("talune-images-{id:016x}"));
            Self(dir)
        }

        fn cache(&self, budget: u64) -> ImageCache {
            ImageCache::new(self.0.clone(), budget)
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

    struct Ladder {
        calls: AtomicUsize,
        urls: Mutex<Vec<String>>,
        available: Vec<u32>,
    }

    impl Ladder {
        fn serving(available: &[u32]) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                urls: Mutex::new(Vec::new()),
                available: available.to_vec(),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl ImageFetcher for Ladder {
        fn fetch<'a>(&'a self, url: &'a str) -> FetchFuture<'a> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.urls.lock().unwrap().push(url.to_owned());
            let size = url
                .rsplit('/')
                .next()
                .and_then(|file| file.split('x').next())
                .and_then(|value| value.parse::<u32>().ok());
            let served = size.is_some_and(|size| self.available.contains(&size));
            Box::pin(async move {
                if served {
                    Ok(FetchedImage {
                        content_type: "image/jpeg".to_owned(),
                        bytes: PIXEL.to_vec(),
                    })
                } else {
                    Err(ImageError::Rejected)
                }
            })
        }
    }

    fn registry() -> Arc<TicketRegistry> {
        Arc::new(TicketRegistry::new(Duration::from_secs(600), 16))
    }

    fn service<F>(scratch: &Scratch, fetcher: Arc<F>, tickets: Arc<TicketRegistry>) -> ImageService
    where
        F: ImageFetcher + 'static,
    {
        ImageService::with_parts(fetcher, tickets, scratch.cache(DEFAULT_CACHE_BUDGET_BYTES))
    }

    fn params(image_id: &str, size: Option<u32>) -> ImageGetParams {
        ImageGetParams {
            image_id: image_id.to_owned(),
            size,
        }
    }

    #[tokio::test]
    async fn ticket_fetches_the_registered_url_and_returns_bytes() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/png", PIXEL);
        let tickets = registry();
        let ticket = tickets.issue(SIGNED);
        let service = service(&scratch, fetcher.clone(), tickets);
        let result = service.get(&params(&ticket, None)).await.unwrap();
        assert_eq!(result.mime, "image/png");
        assert_eq!(STANDARD.decode(result.data_base64).unwrap(), PIXEL);
        assert_eq!(fetcher.urls.lock().unwrap().as_slice(), [SIGNED]);
    }

    #[tokio::test]
    async fn cache_hit_does_not_fetch_again_and_survives_a_new_service() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/jpeg", PIXEL);
        let tickets = registry();
        let ticket = tickets.issue(SIGNED);
        let first = service(&scratch, fetcher.clone(), tickets.clone());
        first.get(&params(&ticket, Some(320))).await.unwrap();
        first.get(&params(&ticket, Some(320))).await.unwrap();
        assert_eq!(fetcher.calls(), 1);

        let second = service(&scratch, fetcher.clone(), tickets);
        let hit = second.get(&params(&ticket, Some(640))).await.unwrap();
        assert_eq!(hit.mime, "image/jpeg");
        assert_eq!(fetcher.calls(), 1);
    }

    #[tokio::test]
    async fn template_id_builds_the_max_url_and_ignores_the_requested_size() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/jpeg", PIXEL);
        let service = service(&scratch, fetcher.clone(), registry());
        service.get(&params("aa/bb/cc", Some(320))).await.unwrap();
        service.get(&params("aa/bb/cc", Some(640))).await.unwrap();
        service.get(&params("aa/bb/cc", None)).await.unwrap();
        assert_eq!(
            fetcher.urls.lock().unwrap().as_slice(),
            ["https://resources.tidal.com/images/aa/bb/cc/1280x1280.jpg"]
        );
    }

    #[tokio::test]
    async fn template_id_falls_back_to_the_largest_size_the_origin_serves() {
        let scratch = Scratch::new();
        let fetcher = Ladder::serving(&[750]);
        let service = service(&scratch, fetcher.clone(), registry());
        let result = service.get(&params("aa/bb", None)).await.unwrap();
        assert_eq!(result.mime, "image/jpeg");
        assert_eq!(STANDARD.decode(result.data_base64).unwrap(), PIXEL);
        assert_eq!(
            fetcher.urls.lock().unwrap().as_slice(),
            [
                "https://resources.tidal.com/images/aa/bb/1280x1280.jpg",
                "https://resources.tidal.com/images/aa/bb/1080x1080.jpg",
                "https://resources.tidal.com/images/aa/bb/750x750.jpg",
            ]
        );
        let cached = service.get(&params("aa/bb", Some(320))).await.unwrap();
        assert_eq!(cached.mime, "image/jpeg");
        assert_eq!(fetcher.calls(), 3);
    }

    #[tokio::test]
    async fn template_id_rejected_at_every_size_is_not_found() {
        let scratch = Scratch::new();
        let fetcher = Ladder::serving(&[]);
        let service = service(&scratch, fetcher.clone(), registry());
        let error = service.get(&params("aa/bb", None)).await.unwrap_err();
        assert_eq!(error, ImageError::NotFound);
        assert_eq!(fetcher.calls(), image_limits::SIZES.len());
    }

    #[tokio::test]
    async fn template_id_network_failure_does_not_descend() {
        let scratch = Scratch::new();
        let fetcher = Scripted::failing(ImageError::Upstream("falha de rede na imagem"));
        let service = service(&scratch, fetcher.clone(), registry());
        let error = service.get(&params("aa/bb", None)).await.unwrap_err();
        assert_eq!(error, ImageError::Upstream("falha de rede na imagem"));
        assert_eq!(fetcher.calls(), 1);
    }

    #[tokio::test]
    async fn default_size_is_the_max() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/jpeg", PIXEL);
        let service = service(&scratch, fetcher.clone(), registry());
        service.get(&params("aa/bb", None)).await.unwrap();
        assert_eq!(
            fetcher.urls.lock().unwrap().as_slice(),
            ["https://resources.tidal.com/images/aa/bb/1280x1280.jpg"]
        );
    }

    #[tokio::test]
    async fn invalid_size_and_ids_never_reach_the_fetcher() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/png", PIXEL);
        let tickets = registry();
        let ticket = tickets.issue(SIGNED);
        let service = service(&scratch, fetcher.clone(), tickets);
        for size in [0, 1, 100, 1500, 99999] {
            let error = service.get(&params("aa/bb", Some(size))).await.unwrap_err();
            assert_eq!(error.code(), "invalid_request", "{size}");
            let error = service.get(&params(&ticket, Some(size))).await.unwrap_err();
            assert_eq!(error.code(), "invalid_request", "{size}");
        }
        for id in [
            "",
            "aa//bb",
            "../etc/passwd",
            "aa/bb.jpg",
            "https://resources.tidal.com/images/a/b/1x1.jpg",
            "https://images.tidal.com/0/a.jpg?token=x",
            "t:short",
            "t:ZZ112233445566778899aabbccddeeff",
        ] {
            let error = service.get(&params(id, None)).await.unwrap_err();
            assert_eq!(error.code(), "invalid_request", "{id}");
        }
        assert_eq!(fetcher.calls(), 0);
    }

    #[tokio::test]
    async fn unknown_ticket_is_expired_without_fetching() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/png", PIXEL);
        let service = service(&scratch, fetcher.clone(), registry());
        let error = service
            .get(&params("t:00112233445566778899aabbccddeeff", None))
            .await
            .unwrap_err();
        assert_eq!(error, ImageError::TicketExpired);
        assert_eq!(error.code(), "not_found");
        assert!(!error.retryable());
        assert_eq!(fetcher.calls(), 0);
    }

    #[tokio::test]
    async fn expired_ticket_is_refused_even_with_bytes_on_disk() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/png", PIXEL);
        let tickets = Arc::new(TicketRegistry::new(Duration::ZERO, 16));
        let ticket = tickets.issue(SIGNED);
        let service = service(&scratch, fetcher.clone(), tickets);
        let error = service.get(&params(&ticket, None)).await.unwrap_err();
        assert_eq!(error, ImageError::TicketExpired);
        assert_eq!(fetcher.calls(), 0);
    }

    #[tokio::test]
    async fn origin_rejection_maps_by_kind_of_id() {
        let scratch = Scratch::new();
        let fetcher = Scripted::failing(ImageError::Rejected);
        let tickets = registry();
        let ticket = tickets.issue(SIGNED);
        let service = service(&scratch, fetcher, tickets);
        assert_eq!(
            service.get(&params(&ticket, None)).await.unwrap_err(),
            ImageError::TicketExpired
        );
        assert_eq!(
            service.get(&params("aa/bb", None)).await.unwrap_err(),
            ImageError::NotFound
        );
    }

    #[tokio::test]
    async fn upstream_failures_keep_their_class() {
        let scratch = Scratch::new();
        for (error, code, retryable) in [
            (ImageError::NotFound, "not_found", false),
            (ImageError::RateLimited(Some(7)), "rate_limited", true),
            (ImageError::Upstream("falha"), "internal", true),
        ] {
            let service = service(&scratch, Scripted::failing(error.clone()), registry());
            let got = service.get(&params("aa/bb", None)).await.unwrap_err();
            assert_eq!(got, error);
            assert_eq!(got.code(), code);
            assert_eq!(got.retryable(), retryable);
        }
    }

    #[tokio::test]
    async fn oversize_empty_and_wrong_type_are_refused_and_not_cached() {
        let scratch = Scratch::new();
        let oversize = vec![7u8; image_limits::MAX_BYTES + 1];
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("image/png", oversize),
            ("image/png", Vec::new()),
            ("text/html", b"<html></html>".to_vec()),
            ("image/svg+xml", b"<svg></svg>".to_vec()),
            ("", PIXEL.to_vec()),
        ];
        for (content_type, bytes) in cases {
            let fetcher = Scripted::ok(content_type, &bytes);
            let service = service(&scratch, fetcher, registry());
            let error = service.get(&params("aa/bb", None)).await.unwrap_err();
            assert_eq!(error.code(), "internal", "{content_type}");
            assert!(!error.retryable());
        }
        assert_eq!(scratch.cache(1).total_bytes(), 0);
    }

    #[tokio::test]
    async fn content_type_parameters_and_case_are_normalized() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("Image/JPEG; charset=binary", PIXEL);
        let service = service(&scratch, fetcher, registry());
        let result = service.get(&params("aa/bb", None)).await.unwrap();
        assert_eq!(result.mime, "image/jpeg");
    }

    #[tokio::test]
    async fn disk_holds_only_bytes_under_hashed_names() {
        let scratch = Scratch::new();
        let fetcher = Scripted::ok("image/png", PIXEL);
        let tickets = registry();
        let ticket = tickets.issue(SIGNED);
        let service = service(&scratch, fetcher, tickets);
        service.get(&params(&ticket, None)).await.unwrap();
        let files: Vec<_> = std::fs::read_dir(&scratch.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let name = files[0].file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.ends_with(".png"));
        assert!(!name.contains("tidal") && !name.contains("SYNTHETIC") && !name.contains("token"));
        let stem = name.trim_end_matches(".png");
        assert_eq!(stem.len(), 64);
        assert!(stem.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(std::fs::read(&files[0]).unwrap(), PIXEL);
    }

    #[test]
    fn store_prunes_with_the_effective_service_budget() {
        let scratch = Scratch::new();
        let service = service(&scratch, Scripted::ok("image/png", PIXEL), registry());
        service.set_cache_budget(30);
        assert_eq!(service.cache().budget_bytes(), 10);
        service.cache().store("aa", "image/png", &[1u8; 10]);
        std::thread::sleep(Duration::from_millis(30));
        service.cache().store("bb", "image/png", &[2u8; 10]);
        std::thread::sleep(Duration::from_millis(30));
        service.cache().store("cc", "image/png", &[3u8; 10]);
        assert!(service.cache().total_bytes() <= 10);
        assert!(service.cache().read("cc").is_some());
        assert!(service.cache().read("aa").is_none());
    }

    #[test]
    fn cache_prunes_least_recently_used_over_budget() {
        let scratch = Scratch::new();
        let cache = scratch.cache(25);
        cache.store("aa", "image/png", &[1u8; 10]);
        std::thread::sleep(Duration::from_millis(30));
        cache.store("bb", "image/png", &[2u8; 10]);
        std::thread::sleep(Duration::from_millis(30));
        assert!(cache.read("aa").is_some());
        std::thread::sleep(Duration::from_millis(30));
        cache.store("cc", "image/png", &[3u8; 10]);
        assert!(cache.total_bytes() <= 25);
        assert!(cache.read("aa").is_some());
        assert!(cache.read("bb").is_none());
        assert!(cache.read("cc").is_some());
    }

    #[test]
    fn cache_usage_reports_files_bytes_and_modified_window() {
        let scratch = Scratch::new();
        let cache = scratch.cache(DEFAULT_CACHE_BUDGET_BYTES);
        assert_eq!(cache.usage(), CacheUsage::default());
        cache.store("aa", "image/png", &[1u8; 10]);
        cache.store("bb", "image/png", &[2u8; 20]);
        let usage = cache.usage();
        assert_eq!(usage.files, 2);
        assert_eq!(usage.bytes, 30);
        assert!(usage.oldest.is_some() && usage.newest.is_some());
        assert!(usage.oldest <= usage.newest);
    }

    #[test]
    fn prune_to_the_configured_budget_removes_oldest_entries() {
        let scratch = Scratch::new();
        let cache = scratch.cache(DEFAULT_CACHE_BUDGET_BYTES);
        cache.store("aa", "image/png", &[1u8; 10]);
        std::thread::sleep(Duration::from_millis(30));
        cache.store("bb", "image/png", &[2u8; 10]);
        let (removed, freed) = cache.prune_to(10);
        assert_eq!(removed, 1);
        assert_eq!(freed, 10);
        assert_eq!(cache.usage().files, 1);
        assert!(cache.read("bb").is_some());
        assert_eq!(cache.prune_to(10), (0, 0));
    }

    #[test]
    fn clear_removes_only_known_entries() {
        let scratch = Scratch::new();
        let cache = scratch.cache(DEFAULT_CACHE_BUDGET_BYTES);
        cache.store("aa", "image/png", &[1u8; 10]);
        std::fs::create_dir_all(&scratch.0).unwrap();
        std::fs::write(scratch.0.join("note.txt"), b"keep").unwrap();
        assert_eq!(cache.clear(), 1);
        assert_eq!(cache.usage().files, 0);
        assert!(scratch.0.join("note.txt").exists());
    }

    #[test]
    fn cache_never_evicts_the_entry_it_just_wrote() {
        let scratch = Scratch::new();
        let cache = scratch.cache(1);
        cache.store("aa", "image/png", &[1u8; 10]);
        assert!(cache.read("aa").is_some());
    }

    #[test]
    fn cache_ignores_foreign_files_and_unknown_mime() {
        let scratch = Scratch::new();
        let cache = scratch.cache(DEFAULT_CACHE_BUDGET_BYTES);
        cache.store("aa", "text/html", b"x");
        assert!(cache.read("aa").is_none());
        std::fs::create_dir_all(&scratch.0).unwrap();
        std::fs::write(scratch.0.join("note.txt"), b"keep").unwrap();
        assert_eq!(cache.total_bytes(), 0);
        assert!(scratch.0.join("note.txt").exists());
    }

    #[test]
    fn error_messages_never_carry_urls_or_tokens() {
        for error in [
            ImageError::InvalidRequest("size inválido"),
            ImageError::TicketExpired,
            ImageError::NotFound,
            ImageError::Rejected,
            ImageError::RateLimited(None),
            ImageError::Upstream("falha de rede na imagem"),
            ImageError::Invalid("imagem acima do limite"),
        ] {
            let text = format!("{error} {error:?}");
            assert!(!text.contains("http"));
            assert!(!text.contains("token"));
        }
    }

    #[tokio::test]
    async fn real_fetcher_refuses_origins_outside_the_allowlist_before_any_io() {
        let fetcher = HttpImageFetcher::new();
        for url in [
            "http://images.tidal.com/0/a.jpg?token=x",
            "https://evil.example/a.jpg?token=x",
            "https://127.0.0.1:1/a.jpg",
            "file:///etc/passwd",
        ] {
            let error = fetcher.fetch(url).await.err().expect(url);
            assert_eq!(error, ImageError::Invalid("origem de imagem inválida"));
        }
    }
}
