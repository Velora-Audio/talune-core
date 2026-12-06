use crate::adaptive::Meter;
use crate::cache::{self, PartWriter};
use crate::stream::decode::{spawn_decoder, PcmDecoder, PcmRing};
use crate::stream::fetch::{
    fetch_bytes, fetch_bytes_observed, FetchError, FetchPlan, SegmentFetcher,
};
use crate::stream::file::FileSource;
use crate::stream::mp4;
use crate::stream::reader::SegmentReader;
use crate::{dash::DashManifest, ensure_full_track};
use anyhow::{anyhow, Result};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle as ThreadHandle;
use std::time::Duration;
use talune_api::{PlaybackError, PlaybackInfo, V1Client};
use talune_player::{AudioFormat, Pull, Source, SourceError};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle as TaskHandle;

enum Inner {
    File(Box<FileSource>),
    Stream(Box<StreamInner>),
}

pub struct StreamSource {
    inner: Inner,
    served_quality: Option<String>,
}

struct StreamSetup {
    client: V1Client,
    track_id: i64,
    plan: FetchPlan,
    init: Vec<u8>,
    format: AudioFormat,
    total_frames: Option<u64>,
    bounds: StreamBounds,
}

struct StreamPrepared {
    plan: FetchPlan,
    init: Vec<u8>,
    first: Vec<u8>,
    format: AudioFormat,
    total_frames: Option<u64>,
    bounds: StreamBounds,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StreamBounds {
    delay: u64,
    length: Option<u64>,
}

enum Reload {
    Idle,
    Loading {
        rx: oneshot::Receiver<Result<ReloadPlan, SourceError>>,
        task: TaskHandle<()>,
    },
    Failed(SourceError),
}

struct ReloadPlan {
    init: Vec<u8>,
    prefix: Vec<u8>,
    segment: usize,
    skip: u64,
    limit: Option<u64>,
    plan: FetchPlan,
    total_frames: Option<u64>,
    bounds: StreamBounds,
}

struct StreamInner {
    runtime: Handle,
    client: V1Client,
    track_id: i64,
    plan: FetchPlan,
    init: Vec<u8>,
    format: AudioFormat,
    total_frames: Option<u64>,
    bounds: StreamBounds,
    ring: Arc<PcmRing>,
    cancel: Arc<AtomicBool>,
    fetcher: Option<TaskHandle<()>>,
    decoder: Option<ThreadHandle<()>>,
    writer: Option<Arc<Mutex<Option<PartWriter>>>>,
    error_slot: Arc<Mutex<Option<FetchError>>>,
    reload: Reload,
    refetched: bool,
    delivered: u64,
    #[cfg(test)]
    feed: Option<Arc<Vec<Vec<u8>>>>,
}

impl StreamSource {
    pub async fn open(
        client: V1Client,
        track_id: i64,
        quality: &str,
        legacy: bool,
    ) -> Result<Self> {
        let mut meter = Meter::new();
        Self::open_with_meter(client, track_id, quality, legacy, &mut meter).await
    }

    pub async fn open_with_meter(
        client: V1Client,
        track_id: i64,
        quality: &str,
        legacy: bool,
        meter: &mut Meter,
    ) -> Result<Self> {
        if legacy {
            return Err(anyhow::Error::new(PlaybackError::Encrypted));
        }
        let _ =
            tokio::task::spawn_blocking(|| cache::cleanup_parts(Duration::from_secs(24 * 60 * 60)))
                .await;
        if let Some(path) = cache::find(track_id, quality)? {
            if let Ok(source) = Self::from_file(&path) {
                return Ok(source.serving(quality));
            }
        }

        let mut refetched = false;
        let mut expected_format = None;
        let (actual_quality, prepared) = loop {
            let info = crate::playback_manifest(&client, track_id, quality).await?;
            info.ensure_clear()?;
            ensure_full_track(&info)?;
            let actual_quality = info.audio_quality.as_deref().unwrap_or(quality).to_string();
            if actual_quality != quality {
                if let Some(path) = cache::find(track_id, &actual_quality)? {
                    if let Ok(source) = Self::from_file(&path) {
                        return Ok(source.serving(&actual_quality));
                    }
                }
            }
            match prepare_stream(&info, &actual_quality, &mut expected_format, meter).await {
                Ok(prepared) => break (actual_quality, prepared),
                Err(error) if !refetched && should_refetch(&error) => {
                    refetched = true;
                }
                Err(error) => return Err(error),
            }
        };
        let StreamPrepared {
            plan,
            init,
            first,
            format,
            total_frames,
            bounds,
        } = prepared;
        let mut prefix = init.clone();
        prefix.extend_from_slice(&first);
        let writer = PartWriter::new(track_id, &actual_quality, plan.segment_urls.len() + 1)
            .ok()
            .map(|mut writer| {
                let _ = writer.append(&init);
                let _ = writer.append(&first);
                Arc::new(Mutex::new(Some(writer)))
            });
        let runtime = Handle::current();
        let mut inner = StreamInner::new(
            runtime,
            StreamSetup {
                client,
                track_id,
                plan,
                init,
                format,
                total_frames,
                bounds,
            },
        );
        let (skip, limit) = (inner.bounds.delay, inner.bounds.length);
        inner
            .start(1, prefix, skip, limit, writer)
            .map_err(|error| anyhow!(error.to_string()))?;
        Ok(Self {
            inner: Inner::Stream(Box::new(inner)),
            served_quality: Some(actual_quality),
        })
    }

    pub fn from_file(path: &std::path::Path) -> Result<Self> {
        let source = FileSource::open(path)?;
        Ok(Self {
            inner: Inner::File(Box::new(source)),
            served_quality: None,
        })
    }

    fn serving(mut self, quality: impl Into<String>) -> Self {
        self.served_quality = Some(quality.into());
        self
    }

    #[cfg(test)]
    fn from_segments(
        init: Vec<u8>,
        segments: Arc<Vec<Vec<u8>>>,
        starts: Vec<f64>,
        format: AudioFormat,
        total_frames: Option<u64>,
    ) -> Self {
        let bounds = bounds_from_trim(mp4::trim_from_init(&init), format.sample_rate);
        let total_frames = total_frames.or(bounds.length);
        let mut inner = StreamInner::new(
            Handle::current(),
            StreamSetup {
                client: V1Client::new("token".to_string(), "BR"),
                track_id: 1,
                plan: FetchPlan {
                    init_url: "mem://init".to_string(),
                    segment_urls: (0..segments.len())
                        .map(|index| format!("mem://{index}"))
                        .collect(),
                    segment_starts: starts,
                    total_seconds: None,
                    actual_quality: "LOSSLESS".to_string(),
                },
                init: init.clone(),
                format,
                total_frames,
                bounds,
            },
        );
        inner.feed = Some(segments.clone());
        let mut prefix = init;
        if let Some(first) = segments.first() {
            prefix.extend_from_slice(first);
        }
        inner
            .start(1, prefix, bounds.delay, bounds.length, None)
            .expect("start");
        Self {
            inner: Inner::Stream(Box::new(inner)),
            served_quality: Some("LOSSLESS".to_string()),
        }
    }
}

impl Source for StreamSource {
    fn format(&self) -> AudioFormat {
        match &self.inner {
            Inner::File(source) => source.format(),
            Inner::Stream(source) => source.format,
        }
    }

    fn total_frames(&self) -> Option<u64> {
        match &self.inner {
            Inner::File(source) => source.total_frames(),
            Inner::Stream(source) => source.total_frames,
        }
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        match &mut self.inner {
            Inner::File(source) => source.pull(out, max_frames),
            Inner::Stream(source) => source.pull(out, max_frames),
        }
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        match &mut self.inner {
            Inner::File(source) => source.seek(frame),
            Inner::Stream(source) => source.seek(frame),
        }
    }

    fn buffered_frames(&self) -> usize {
        match &self.inner {
            Inner::File(source) => source.buffered_frames(),
            Inner::Stream(source) => source.buffered_frames(),
        }
    }

    fn is_buffering(&self) -> bool {
        match &self.inner {
            Inner::File(_) => false,
            Inner::Stream(source) => source.is_buffering(),
        }
    }

    fn served_quality(&self) -> Option<&str> {
        self.served_quality.as_deref()
    }
}

impl StreamInner {
    fn new(runtime: Handle, setup: StreamSetup) -> Self {
        Self {
            runtime,
            client: setup.client,
            track_id: setup.track_id,
            plan: setup.plan,
            init: setup.init,
            format: setup.format,
            total_frames: setup.total_frames,
            bounds: setup.bounds,
            ring: PcmRing::new(1),
            cancel: Arc::new(AtomicBool::new(false)),
            fetcher: None,
            decoder: None,
            writer: None,
            error_slot: Arc::new(Mutex::new(None)),
            reload: Reload::Idle,
            refetched: false,
            delivered: 0,
            #[cfg(test)]
            feed: None,
        }
    }

    fn start(
        &mut self,
        segment: usize,
        prefix: Vec<u8>,
        skip_frames: u64,
        limit_frames: Option<u64>,
        writer: Option<Arc<Mutex<Option<PartWriter>>>>,
    ) -> Result<(), SourceError> {
        self.stop();
        self.writer = writer;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.error_slot = Arc::new(Mutex::new(None));
        let (rx, task) = self.spawn_fetcher(segment);
        let reader = SegmentReader::new(prefix, rx, self.cancel.clone())
            .with_error_slot(self.error_slot.clone());
        let ring = PcmRing::new(3 * self.format.sample_rate as usize);
        let decoder = spawn_decoder(
            reader,
            "mp4",
            skip_frames,
            limit_frames,
            ring.clone(),
            self.cancel.clone(),
        );
        self.ring = ring;
        self.fetcher = Some(task);
        self.decoder = Some(decoder);
        Ok(())
    }

    #[cfg(not(test))]
    fn spawn_fetcher(
        &self,
        segment: usize,
    ) -> (mpsc::Receiver<Result<Vec<u8>, FetchError>>, TaskHandle<()>) {
        SegmentFetcher::spawn(
            &self.runtime,
            self.plan.clone(),
            segment,
            self.writer.clone(),
            self.cancel.clone(),
        )
    }

    #[cfg(test)]
    fn spawn_fetcher(
        &self,
        segment: usize,
    ) -> (mpsc::Receiver<Result<Vec<u8>, FetchError>>, TaskHandle<()>) {
        match &self.feed {
            Some(feed) => SegmentFetcher::spawn_memory(
                &self.runtime,
                self.plan.clone(),
                segment,
                self.cancel.clone(),
                feed.clone(),
            ),
            None => SegmentFetcher::spawn(
                &self.runtime,
                self.plan.clone(),
                segment,
                self.writer.clone(),
                self.cancel.clone(),
            ),
        }
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.abort_reload();
        if let Some(task) = self.fetcher.take() {
            task.abort();
        }
        if let Some(writer) = self.writer.take() {
            if let Ok(mut guard) = writer.lock() {
                if let Some(mut writer) = guard.take() {
                    writer.invalidate();
                }
            }
        }
        self.ring.close();
        if let Some(decoder) = self.decoder.take() {
            let _ = decoder.join();
        }
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        if let Some(pending) = self.poll_reload() {
            return pending;
        }
        match self.ring.pull(out, max_frames) {
            Pull::Frames(frames) => {
                self.delivered = self.delivered.saturating_add(frames as u64);
                Pull::Frames(frames)
            }
            Pull::Failed(error) => {
                if self.begin_reload() {
                    return Pull::Pending;
                }
                Pull::Failed(error)
            }
            other => other,
        }
    }

    fn poll_reload(&mut self) -> Option<Pull> {
        match std::mem::replace(&mut self.reload, Reload::Idle) {
            Reload::Loading { mut rx, task } => match rx.try_recv() {
                Ok(Ok(plan)) => {
                    task.abort();
                    match self.apply_reload(plan) {
                        Ok(()) => Some(Pull::Pending),
                        Err(error) => {
                            self.reload = Reload::Failed(error.clone());
                            Some(Pull::Failed(error))
                        }
                    }
                }
                Ok(Err(error)) => {
                    task.abort();
                    self.reload = Reload::Failed(error.clone());
                    Some(Pull::Failed(error))
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    self.reload = Reload::Loading { rx, task };
                    Some(Pull::Pending)
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    task.abort();
                    let error = SourceError::Network("refetch encerrado".to_string());
                    self.reload = Reload::Failed(error.clone());
                    Some(Pull::Failed(error))
                }
            },
            Reload::Failed(error) => {
                self.reload = Reload::Failed(error.clone());
                Some(Pull::Failed(error))
            }
            Reload::Idle => None,
        }
    }

    fn abort_reload(&mut self) {
        if let Reload::Loading { task, .. } = std::mem::replace(&mut self.reload, Reload::Idle) {
            task.abort();
        }
    }

    fn begin_reload(&mut self) -> bool {
        if self.refetched {
            return false;
        }
        let Some(error) = self.error_slot.lock().ok().and_then(|mut slot| slot.take()) else {
            return false;
        };
        if !matches!(error, FetchError::Expired | FetchError::RateLimited(_)) {
            return false;
        }
        self.refetched = true;
        let (tx, rx) = oneshot::channel();
        let client = self.client.clone();
        let track_id = self.track_id;
        let quality = self.plan.actual_quality.clone();
        let delivered = self.delivered;
        let rate = f64::from(self.format.sample_rate.max(1));
        let format = self.format;
        let task = self.runtime.spawn(async move {
            let result = reload_plan(client, track_id, &quality, delivered, rate, format).await;
            let _ = tx.send(result);
        });
        self.reload = Reload::Loading { rx, task };
        true
    }

    fn apply_reload(&mut self, plan: ReloadPlan) -> Result<(), SourceError> {
        self.abort_reload();
        self.plan = plan.plan;
        self.init = plan.init;
        self.bounds = plan.bounds;
        if let Some(total_frames) = plan.total_frames {
            self.total_frames = Some(total_frames);
        }
        self.start(plan.segment, plan.prefix, plan.skip, plan.limit, None)
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        self.refetched = false;
        self.abort_reload();
        let frame = self
            .total_frames
            .map(|total| frame.min(total))
            .unwrap_or(frame);
        let buffered_end = self
            .delivered
            .saturating_add(self.ring.buffered_frames() as u64);
        if frame >= self.delivered && frame <= buffered_end {
            let mut remaining = frame - self.delivered;
            let frame_bytes = usize::from(self.format.channels) * usize::from(self.format.bits / 8);
            if frame_bytes == 0 {
                return Err(SourceError::Decode("formato sem frames".to_string()));
            }
            let mut scratch = vec![0u8; frame_bytes * 4096];
            while remaining > 0 {
                let request = (remaining as usize).min(4096);
                match self.ring.pull(&mut scratch, request) {
                    Pull::Frames(0) | Pull::Pending => std::thread::sleep(Duration::from_millis(5)),
                    Pull::Frames(frames) => {
                        remaining = remaining.saturating_sub(frames as u64);
                        self.delivered = self.delivered.saturating_add(frames as u64);
                    }
                    Pull::End => {
                        return Err(SourceError::Decode(
                            "fim antes do ponto de seek".to_string(),
                        ))
                    }
                    Pull::Failed(error) => return Err(error),
                }
            }
            return Ok(());
        }

        let rate = f64::from(self.format.sample_rate.max(1));
        let seconds = frame as f64 / rate;
        let mut segment = 0usize;
        for (index, start) in self.plan.segment_starts.iter().enumerate() {
            if seconds >= *start {
                segment = index;
            } else {
                break;
            }
        }
        if segment >= self.plan.segment_urls.len() {
            return Err(SourceError::Decode("seek fora da faixa".to_string()));
        }
        let start_frame = frames_for_seconds(
            self.plan
                .segment_starts
                .get(segment)
                .copied()
                .unwrap_or(0.0),
            self.format.sample_rate,
        );
        let skip = frame
            .saturating_add(self.bounds.delay)
            .saturating_sub(start_frame);
        let limit = self.bounds.length.map(|total| total.saturating_sub(frame));
        self.start(segment, self.init.clone(), skip, limit, None)?;
        self.delivered = frame;
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.ring.buffered_frames()
    }

    fn is_buffering(&self) -> bool {
        self.ring.is_buffering()
    }
}

impl Drop for StreamInner {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug)]
pub struct StreamUnsupported(pub String);

impl std::fmt::Display for StreamUnsupported {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for StreamUnsupported {}

async fn prepare_stream(
    info: &PlaybackInfo,
    actual_quality: &str,
    expected_format: &mut Option<AudioFormat>,
    meter: &mut Meter,
) -> Result<StreamPrepared> {
    info.ensure_clear()?;
    if !info.is_dash() {
        return Err(StreamUnsupported("manifesto não é DASH".to_string()).into());
    }
    let xml = String::from_utf8(info.manifest_bytes()?).map_err(anyhow::Error::from)?;
    let dash = DashManifest::parse(&xml)?;
    let codecs = dash.codecs.as_deref();
    if !streamable_codec(codecs) {
        return Err(StreamUnsupported("codec não suportado no streaming".to_string()).into());
    }
    let urls = dash.segment_urls();
    if urls.is_empty() {
        return Err(anyhow!("MPD sem segmentos"));
    }
    let starts = dash.segment_starts();
    let total_seconds = dash.total_seconds();
    let init = fetch_bytes_observed(&dash.init_url, meter).await?;
    if let Ok(init_format) = probe_format(init.clone()) {
        set_or_require_format(expected_format, init_format)?;
    }
    let first = fetch_bytes_observed(&urls[0], meter).await?;
    let mut prefix = init.clone();
    prefix.extend_from_slice(&first);
    let format = probe_format(prefix)?;
    set_or_require_format(expected_format, format)?;
    let trim = mp4::trim_from_init(&init);
    if trim.is_none() && is_aac(codecs) {
        return Err(StreamUnsupported("init AAC sem trim no streaming".to_string()).into());
    }
    let bounds = bounds_from_trim(trim, format.sample_rate);
    let total_frames = bounds
        .length
        .or_else(|| total_seconds.map(|seconds| frames_for_seconds(seconds, format.sample_rate)));
    Ok(StreamPrepared {
        plan: FetchPlan {
            init_url: dash.init_url,
            segment_urls: urls,
            segment_starts: starts,
            total_seconds,
            actual_quality: actual_quality.to_string(),
        },
        init,
        first,
        format,
        total_frames,
        bounds,
    })
}

fn streamable_codec(codecs: Option<&str>) -> bool {
    codecs
        .map(|codecs| {
            let codecs = codecs.to_ascii_lowercase();
            codecs.contains("flac") || codecs.contains("mp4a")
        })
        .unwrap_or(false)
}

fn is_aac(codecs: Option<&str>) -> bool {
    codecs
        .map(|codecs| codecs.to_ascii_lowercase().contains("mp4a"))
        .unwrap_or(false)
}

fn bounds_from_trim(trim: Option<mp4::Trim>, sample_rate: u32) -> StreamBounds {
    trim.map(|trim| trim.frames(sample_rate))
        .map(|frames| StreamBounds {
            delay: frames.offset,
            length: frames.length,
        })
        .unwrap_or_default()
}

fn should_refetch(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<FetchError>(),
        Some(FetchError::Expired | FetchError::Status { status: 404, .. } | FetchError::Network(_))
    )
}

fn set_or_require_format(
    expected: &mut Option<AudioFormat>,
    actual: AudioFormat,
) -> Result<(), SourceError> {
    match *expected {
        Some(expected) => require_same_format(actual, expected),
        None => {
            *expected = Some(actual);
            Ok(())
        }
    }
}

async fn reload_plan(
    client: V1Client,
    track_id: i64,
    quality: &str,
    delivered: u64,
    rate: f64,
    format: AudioFormat,
) -> Result<ReloadPlan, SourceError> {
    let info = crate::playback_manifest(&client, track_id, quality)
        .await
        .map_err(|error| match error.downcast::<PlaybackError>() {
            Ok(playback) => playback_error(playback),
            Err(error) => SourceError::Network(error.to_string()),
        })?;
    info.ensure_clear().map_err(playback_error)?;
    ensure_full_track(&info).map_err(network_error)?;
    if !info.is_dash() {
        return Err(SourceError::Decode("manifesto não é DASH".to_string()));
    }
    let xml = String::from_utf8(info.manifest_bytes().map_err(network_error)?)
        .map_err(|error| SourceError::Decode(error.to_string()))?;
    let dash = DashManifest::parse(&xml).map_err(decode_error)?;
    let codecs = dash.codecs.as_deref();
    if !streamable_codec(codecs) {
        return Err(SourceError::Decode(
            "codec não suportado no streaming".to_string(),
        ));
    }
    let urls = dash.segment_urls();
    if urls.is_empty() {
        return Err(SourceError::Decode("MPD sem segmentos".to_string()));
    }
    let starts = dash.segment_starts();
    let seconds = delivered as f64 / rate;
    let mut segment = 0usize;
    for (index, start) in starts.iter().enumerate() {
        if seconds >= *start {
            segment = index;
        } else {
            break;
        }
    }
    if segment >= urls.len() {
        return Err(SourceError::Decode("seek fora da faixa".to_string()));
    }
    let init = fetch_bytes(&dash.init_url)
        .await
        .map_err(|error| SourceError::Network(error.to_string()))?;
    let trim = mp4::trim_from_init(&init);
    if trim.is_none() && is_aac(codecs) {
        return Err(SourceError::Decode(
            "init AAC sem trim no streaming".to_string(),
        ));
    }
    let bounds = bounds_from_trim(trim, format.sample_rate);
    let segment_url = urls
        .get(segment)
        .cloned()
        .ok_or_else(|| SourceError::Decode("seek fora da faixa".to_string()))?;
    let first = fetch_bytes(&segment_url)
        .await
        .map_err(|error| SourceError::Network(error.to_string()))?;
    let mut prefix = init.clone();
    prefix.extend_from_slice(&first);
    let probed = probe_format(prefix.clone())?;
    require_same_format(probed, format)?;
    let total_seconds = dash.total_seconds();
    let total_frames = bounds
        .length
        .or_else(|| total_seconds.map(|seconds| frames_for_seconds(seconds, format.sample_rate)));
    if total_frames.is_some_and(|total| total < delivered) {
        return Err(SourceError::Decode("duração mudou no refetch".to_string()));
    }
    let start_frame = frames_for_seconds(
        starts.get(segment).copied().unwrap_or(0.0),
        format.sample_rate,
    );
    Ok(ReloadPlan {
        init,
        prefix,
        segment: segment + 1,
        skip: delivered
            .saturating_add(bounds.delay)
            .saturating_sub(start_frame),
        limit: bounds.length.map(|total| total.saturating_sub(delivered)),
        plan: FetchPlan {
            init_url: dash.init_url,
            segment_urls: urls,
            segment_starts: starts,
            total_seconds,
            actual_quality: info.audio_quality.unwrap_or_else(|| quality.to_string()),
        },
        total_frames,
        bounds,
    })
}

fn frames_for_seconds(seconds: f64, sample_rate: u32) -> u64 {
    (seconds * f64::from(sample_rate.max(1))).round() as u64
}

fn network_error(error: impl std::fmt::Display) -> SourceError {
    SourceError::Network(error.to_string())
}

fn playback_error(error: PlaybackError) -> SourceError {
    match error {
        PlaybackError::CredentialRevoked => SourceError::Network("unauthorized".to_string()),
        other => SourceError::Network(other.to_string()),
    }
}

fn decode_error(error: impl std::fmt::Display) -> SourceError {
    SourceError::Decode(error.to_string())
}

fn probe_format(prefix: Vec<u8>) -> Result<AudioFormat, SourceError> {
    PcmDecoder::open(Cursor::new(prefix), Some("mp4"))
        .map(|probe| probe.format())
        .map_err(decode_error)
}

fn require_same_format(actual: AudioFormat, expected: AudioFormat) -> Result<(), SourceError> {
    if actual == expected {
        Ok(())
    } else {
        Err(SourceError::Decode("formato mudou no refetch".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    fn refused_openapi_base() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                drop(stream);
            }
        });
        format!("http://127.0.0.1:{port}/v2")
    }

    fn fixture() -> (Vec<u8>, Vec<u8>) {
        (
            include_bytes!("../../tests/fixtures/init.mp4").to_vec(),
            include_bytes!("../../tests/fixtures/seg1.m4s").to_vec(),
        )
    }

    fn fixture_format(init: &[u8], first: &[u8]) -> AudioFormat {
        let mut prefix = init.to_vec();
        prefix.extend_from_slice(first);
        probe_format(prefix).expect("probe")
    }

    fn full_decode(name: &str) -> crate::Decoded {
        let (init, first) = fixture();
        let mut bytes = init;
        bytes.extend_from_slice(&first);
        let path =
            std::env::temp_dir().join(format!("talune-source-{name}-{}.m4a", std::process::id()));
        std::fs::write(&path, &bytes).expect("fixture");
        let decoded = crate::decode(&path).expect("decode");
        let _ = std::fs::remove_file(&path);
        decoded
    }

    fn audio_fixture(name: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name),
        )
        .expect("fixture");
        let mut init_end = None;
        let mut starts = Vec::new();
        let mut at = 0usize;
        while at + 8 <= bytes.len() {
            let size = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("size")) as usize;
            assert!(
                size >= 8 && at + size <= bytes.len(),
                "caixa inválida em {name}"
            );
            if &bytes[at + 4..at + 8] == b"styp" {
                init_end.get_or_insert(at);
                starts.push(at);
            }
            at += size;
        }
        let init_end = init_end.expect("init");
        starts.push(bytes.len());
        let segments = starts
            .windows(2)
            .map(|window| bytes[window[0]..window[1]].to_vec())
            .collect();
        (bytes[..init_end].to_vec(), segments)
    }

    fn audio_decode(name: &str) -> crate::Decoded {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        crate::decode(&path).expect("decode")
    }

    fn audio_stream(name: &str, starts: Vec<f64>, format: AudioFormat) -> StreamSource {
        let (init, segments) = audio_fixture(name);
        StreamSource::from_segments(init, Arc::new(segments), starts, format, None)
    }

    fn audio_format(name: &str) -> AudioFormat {
        let (init, segments) = audio_fixture(name);
        fixture_format(&init, segments.first().expect("segmento"))
    }

    fn pull_all(source: &mut StreamSource, frame_bytes: usize) -> Vec<u8> {
        let mut out = vec![0u8; 65_536];
        let mut pcm = Vec::new();
        for _ in 0..20_000 {
            match source.pull(&mut out, 16_384) {
                Pull::Frames(frames) => {
                    pcm.extend_from_slice(&out[..frames * frame_bytes]);
                }
                Pull::Pending => std::thread::sleep(Duration::from_millis(5)),
                Pull::End => return pcm,
                Pull::Failed(error) => panic!("pull falhou: {error}"),
            }
        }
        panic!("stream não terminou");
    }

    fn pull_some(source: &mut StreamSource, out: &mut [u8], frame_bytes: usize) -> usize {
        for _ in 0..200 {
            match source.pull(out, out.len() / frame_bytes) {
                Pull::Frames(frames) if frames > 0 => return frames,
                Pull::Pending | Pull::Frames(_) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => panic!("pull inesperado: {other:?}"),
            }
        }
        panic!("sem frames");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn seek_rebuilds_decoder_and_drops_wrong_frames() {
        let (init, first) = fixture();
        let full = full_decode("seek");
        let format = fixture_format(&init, &first);
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        let mut source =
            StreamSource::from_segments(init, Arc::new(vec![first]), vec![0.0], format, None);
        let mut out = vec![0u8; 65_536];
        let head = pull_some(&mut source, &mut out, frame_bytes);
        assert_eq!(
            &out[..head * frame_bytes],
            &full.pcm[..head * frame_bytes],
            "primeiro trecho fora de ordem"
        );
        let target = 10_000usize;
        source.seek(target as u64).expect("seek");
        let frames = pull_some(&mut source, &mut out, frame_bytes);
        let start = target * frame_bytes;
        assert_eq!(
            &out[..frames * frame_bytes],
            &full.pcm[start..start + frames * frame_bytes],
            "seek não descartou os frames errados"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_reports_the_served_quality() {
        let (init, first) = fixture();
        let format = fixture_format(&init, &first);
        let source =
            StreamSource::from_segments(init, Arc::new(vec![first]), vec![0.0], format, None);
        assert_eq!(source.served_quality(), Some("LOSSLESS"));
    }

    fn aac_starts() -> Vec<f64> {
        vec![0.0, 15_360.0 / 44_100.0, 30_720.0 / 44_100.0]
    }

    fn he_aac_starts() -> Vec<f64> {
        vec![0.0, 16_384.0 / 44_100.0, 32_768.0 / 44_100.0]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn aac_lc_stream_applies_the_init_trim() {
        let full = audio_decode("aac-lc.mp4");
        let format = audio_format("aac-lc.mp4");
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        let mut source = audio_stream("aac-lc.mp4", aac_starts(), format);
        assert_eq!(source.total_frames(), Some(44_100));
        let pcm = pull_all(&mut source, frame_bytes);
        assert_eq!(pcm, full.pcm);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn he_aac_stream_applies_the_init_trim() {
        let full = audio_decode("he-aac.mp4");
        let format = audio_format("he-aac.mp4");
        assert_eq!(format.sample_rate, 44_100);
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        let mut source = audio_stream("he-aac.mp4", he_aac_starts(), format);
        assert_eq!(source.total_frames(), Some(44_100));
        let pcm = pull_all(&mut source, frame_bytes);
        assert_eq!(pcm, full.pcm);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn aac_lc_seek_matches_the_full_decode() {
        let full = audio_decode("aac-lc.mp4");
        let format = audio_format("aac-lc.mp4");
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        for target in [500u64, 3_000, 19_384, 31_000] {
            let mut source = audio_stream("aac-lc.mp4", aac_starts(), format);
            let _ = pull_all(&mut source, frame_bytes);
            source.seek(target).expect("seek");
            let pcm = pull_all(&mut source, frame_bytes);
            let start = target as usize * frame_bytes;
            assert_eq!(pcm, full.pcm[start..], "alvo {target}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn aac_lc_stream_total_matches_the_full_decode() {
        let format = audio_format("aac-lc.mp4");
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        let full = audio_decode("aac-lc.mp4");
        let source = audio_stream("aac-lc.mp4", aac_starts(), format);
        assert_eq!(
            source.total_frames(),
            Some((full.pcm.len() / frame_bytes) as u64)
        );
    }

    fn max_difference(actual: &[u8], expected: &[u8]) -> (i32, usize) {
        let mut max = 0i32;
        let mut divergent = 0usize;
        for (actual, expected) in actual
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.as_chunks::<4>().0)
        {
            let mut frame_diff = 0i32;
            for at in [0, 2] {
                let left = i16::from_le_bytes([actual[at], actual[at + 1]]) as i32;
                let right = i16::from_le_bytes([expected[at], expected[at + 1]]) as i32;
                frame_diff = frame_diff.max((left - right).abs());
            }
            if frame_diff > 0 {
                divergent += 1;
            }
            max = max.max(frame_diff);
        }
        (max, divergent)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn he_aac_seek_is_close_to_the_full_decode() {
        let full = audio_decode("he-aac.mp4");
        let format = audio_format("he-aac.mp4");
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        for target in [500u64, 16_884, 19_384, 33_268, 35_768] {
            let mut source = audio_stream("he-aac.mp4", he_aac_starts(), format);
            let _ = pull_all(&mut source, frame_bytes);
            source.seek(target).expect("seek");
            let pcm = pull_all(&mut source, frame_bytes);
            let start = target as usize * frame_bytes;
            let expected = &full.pcm[start..];
            assert_eq!(pcm.len(), expected.len(), "alvo {target}");
            let (max, divergent) = max_difference(&pcm, expected);
            assert!(max <= 128, "alvo {target}: diferença de {max} LSB");
            assert!(
                divergent <= 2_000,
                "alvo {target}: {divergent} frames divergentes"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_stops_fetch_and_decode_threads() {
        let (init, first) = fixture();
        let format = fixture_format(&init, &first);
        let source = StreamSource::from_segments(
            init,
            Arc::new(vec![first, Vec::new()]),
            vec![0.0, 2.0],
            format,
            None,
        );
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        drop(source);
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    impl StreamInner {
        fn begin_stalled_reload(&mut self) -> oneshot::Receiver<()> {
            let (tx, rx) = oneshot::channel();
            let (dropped_tx, dropped_rx) = oneshot::channel();
            let task = self.runtime.spawn(async move {
                let _hold = tx;
                let _dropped = dropped_tx;
                std::future::pending::<()>().await;
            });
            self.reload = Reload::Loading { rx, task };
            dropped_rx
        }
    }

    fn stream_fixture() -> StreamSource {
        let (init, first) = fixture();
        let format = fixture_format(&init, &first);
        StreamSource::from_segments(
            init,
            Arc::new(vec![first, Vec::new()]),
            vec![0.0, 2.0],
            format,
            None,
        )
    }

    async fn assert_reload_cancelled(dropped: oneshot::Receiver<()>) {
        let result = tokio::time::timeout(Duration::from_secs(1), dropped).await;
        assert!(result.is_ok(), "reload não abortou");
        assert!(result.expect("timeout").is_err(), "reload ainda vivo");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_aborts_a_stalled_reload() {
        let mut source = stream_fixture();
        let dropped = match &mut source.inner {
            Inner::Stream(inner) => inner.begin_stalled_reload(),
            Inner::File(_) => panic!("fixture de arquivo"),
        };
        match &mut source.inner {
            Inner::Stream(inner) => inner.stop(),
            Inner::File(_) => panic!("fixture de arquivo"),
        }
        assert_reload_cancelled(dropped).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn seek_aborts_a_stalled_reload() {
        let mut source = stream_fixture();
        let dropped = match &mut source.inner {
            Inner::Stream(inner) => inner.begin_stalled_reload(),
            Inner::File(_) => panic!("fixture de arquivo"),
        };
        source.seek(1_000).expect("seek");
        assert_reload_cancelled(dropped).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_aborts_a_stalled_reload() {
        let mut source = stream_fixture();
        let dropped = match &mut source.inner {
            Inner::Stream(inner) => inner.begin_stalled_reload(),
            Inner::File(_) => panic!("fixture de arquivo"),
        };
        drop(source);
        assert_reload_cancelled(dropped).await;
    }

    #[test]
    fn frames_for_seconds_rounds_instead_of_truncating() {
        assert_eq!(frames_for_seconds(2.0, 44_100), 88_200);
        assert_eq!(frames_for_seconds(1.00002, 44_100), 44_101);
        assert_eq!(frames_for_seconds(0.0, 0), 0);
    }

    #[test]
    fn refetch_probe_rejects_a_changed_format() {
        let (init, first) = fixture();
        let mut prefix = init;
        prefix.extend_from_slice(&first);
        let actual = probe_format(prefix.clone()).expect("probe");
        assert_eq!(actual.sample_rate, 44_100);
        assert!(require_same_format(actual, actual).is_ok());
        let mut changed = actual;
        changed.sample_rate = 48_000;
        assert!(require_same_format(actual, changed).is_err());
        changed = actual;
        changed.channels = 1;
        assert!(require_same_format(actual, changed).is_err());
        changed = actual;
        changed.valid_bits = actual.valid_bits.saturating_sub(8);
        assert!(require_same_format(actual, changed).is_err());
        assert!(probe_format(b"nao e audio".to_vec()).is_err());
    }

    fn unauthorized_server() -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 1024];
                let _ = stream.read(&mut buffer);
                let body = r#"{"subStatus":11003}"#;
                let response = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (port, hits)
    }

    #[tokio::test]
    async fn legacy_stream_is_refused() {
        let track_id = i64::from(rand::random::<u32>()) + 1_000_000_000;
        let client = V1Client::new("token".to_string(), "BR");
        let error = match StreamSource::open(client, track_id, "LOSSLESS", true).await {
            Ok(_) => panic!("modo legado deve recusar"),
            Err(error) => error,
        };
        assert!(matches!(
            error.downcast_ref::<PlaybackError>(),
            Some(PlaybackError::Encrypted)
        ));
    }

    #[tokio::test]
    async fn revoked_credential_maps_to_unauthorized() {
        let (port, hits) = unauthorized_server();
        let client = V1Client::with_base_url(
            "token-secreto".to_string(),
            "BR",
            format!("http://127.0.0.1:{port}"),
        )
        .expect("base url")
        .with_openapi_base_url(refused_openapi_base())
        .expect("openapi base");
        let (init, first) = fixture();
        let error = match reload_plan(
            client,
            7,
            "LOSSLESS",
            0,
            44_100.0,
            fixture_format(&init, &first),
        )
        .await
        {
            Ok(_) => panic!("401 virou plano"),
            Err(error) => error,
        };
        assert_eq!(error, SourceError::Network("unauthorized".to_string()));
        let text = error.to_string();
        assert!(!text.contains("http"), "{text}");
        assert!(!text.contains("token-secreto"), "{text}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn segment_status_does_not_start_a_refetch() {
        let mut source = stream_fixture();
        let inner = match &mut source.inner {
            Inner::Stream(inner) => inner,
            Inner::File(_) => panic!("fixture de arquivo"),
        };
        *inner.error_slot.lock().expect("slot") = Some(FetchError::Status {
            status: 404,
            segment: Some(3),
        });
        assert!(!inner.begin_reload());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn expired_segment_starts_one_refetch() {
        let (port, hits) = unauthorized_server();
        let mut source = stream_fixture();
        let inner = match &mut source.inner {
            Inner::Stream(inner) => inner,
            Inner::File(_) => panic!("fixture de arquivo"),
        };
        inner.client = V1Client::with_base_url(
            "token-secreto".to_string(),
            "BR",
            format!("http://127.0.0.1:{port}"),
        )
        .expect("base url")
        .with_openapi_base_url(refused_openapi_base())
        .expect("openapi base");
        *inner.error_slot.lock().expect("slot") = Some(FetchError::Expired);
        assert!(inner.begin_reload());
        assert!(!inner.begin_reload(), "refetch duplicado");
        let mut failed = None;
        for _ in 0..200 {
            match inner.poll_reload() {
                Some(Pull::Pending) => std::thread::sleep(Duration::from_millis(5)),
                Some(Pull::Failed(error)) => {
                    failed = Some(error);
                    break;
                }
                other => panic!("reload inesperado: {other:?}"),
            }
        }
        assert_eq!(
            failed,
            Some(SourceError::Network("unauthorized".to_string()))
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    struct DashServer {
        port: u16,
        info_hits: Arc<AtomicUsize>,
        init_hits: Arc<AtomicUsize>,
        segment_hits: Arc<AtomicUsize>,
    }

    fn http_response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    fn dash_server(track_id: i64, expire_init: bool, expire_segment: bool) -> DashServer {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (init, first) = fixture();
        let xml = format!(
            r#"<MPD mediaPresentationDuration="PT2S"><Period><AdaptationSet><Representation codecs="flac"><SegmentTemplate initialization="http://127.0.0.1:{port}/init.mp4" media="http://127.0.0.1:{port}/$Number$.m4s" timescale="1"><SegmentTimeline><S d="2"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#
        );
        let manifest = STANDARD.encode(xml.as_bytes());
        let body = format!(
            r#"{{"trackId":{track_id},"audioQuality":"LOSSLESS","manifestMimeType":"application/dash+xml","manifest":"{manifest}"}}"#
        );
        let info_hits = Arc::new(AtomicUsize::new(0));
        let init_hits = Arc::new(AtomicUsize::new(0));
        let segment_hits = Arc::new(AtomicUsize::new(0));
        let info_counter = info_hits.clone();
        let init_counter = init_hits.clone();
        let segment_counter = segment_hits.clone();
        std::thread::spawn(move || loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buffer = [0u8; 8192];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]);
            let target = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let response = if target.contains("playbackinfopostpaywall") {
                info_counter.fetch_add(1, Ordering::SeqCst);
                http_response("200 OK", "application/json", body.as_bytes())
            } else if target.starts_with("/init.mp4") {
                let hit = init_counter.fetch_add(1, Ordering::SeqCst) + 1;
                if expire_init && hit == 1 {
                    http_response("403 Forbidden", "text/plain", b"")
                } else {
                    http_response("200 OK", "audio/mp4", &init)
                }
            } else if target.starts_with("/1.m4s") {
                let hit = segment_counter.fetch_add(1, Ordering::SeqCst) + 1;
                if expire_segment && hit == 1 {
                    http_response("403 Forbidden", "text/plain", b"")
                } else {
                    http_response("200 OK", "audio/mp4", &first)
                }
            } else {
                http_response("404 Not Found", "text/plain", b"")
            };
            let _ = stream.write_all(&response);
        });
        DashServer {
            port,
            info_hits,
            init_hits,
            segment_hits,
        }
    }

    fn clear_cache(track_id: i64) {
        clear_quality_cache(track_id, "LOSSLESS");
    }

    fn clear_quality_cache(track_id: i64, quality: &str) {
        if let Ok(Some(path)) = crate::cache::find(track_id, quality) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn aac_dash_server(
        track_id: i64,
        quality: &str,
        codecs: &str,
        fixture_name: &str,
        segment_duration: u64,
    ) -> DashServer {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (init, segments) = audio_fixture(fixture_name);
        let repeat = segments.len().saturating_sub(1);
        let xml = format!(
            r#"<MPD mediaPresentationDuration="PT1S"><Period><AdaptationSet><Representation codecs="{codecs}" bandwidth="320000"><SegmentTemplate initialization="http://127.0.0.1:{port}/init.mp4" media="http://127.0.0.1:{port}/$Number$.m4s" timescale="44100"><SegmentTimeline><S d="{segment_duration}" r="{repeat}"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#
        );
        let manifest = STANDARD.encode(xml.as_bytes());
        let body = format!(
            r#"{{"trackId":{track_id},"audioQuality":"{quality}","manifestMimeType":"application/dash+xml","manifest":"{manifest}"}}"#
        );
        let info_hits = Arc::new(AtomicUsize::new(0));
        let init_hits = Arc::new(AtomicUsize::new(0));
        let segment_hits = Arc::new(AtomicUsize::new(0));
        let info_counter = info_hits.clone();
        let init_counter = init_hits.clone();
        let segment_counter = segment_hits.clone();
        std::thread::spawn(move || loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buffer = [0u8; 8192];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]);
            let target = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let response = if target.contains("playbackinfopostpaywall") {
                info_counter.fetch_add(1, Ordering::SeqCst);
                http_response("200 OK", "application/json", body.as_bytes())
            } else if target.starts_with("/init.mp4") {
                init_counter.fetch_add(1, Ordering::SeqCst);
                http_response("200 OK", "audio/mp4", &init)
            } else {
                let number = target
                    .trim_start_matches('/')
                    .split('.')
                    .next()
                    .and_then(|number| number.parse::<usize>().ok());
                match number.and_then(|number| segments.get(number.saturating_sub(1))) {
                    Some(segment) => {
                        segment_counter.fetch_add(1, Ordering::SeqCst);
                        http_response("200 OK", "audio/mp4", segment)
                    }
                    None => http_response("404 Not Found", "text/plain", b""),
                }
            };
            let _ = stream.write_all(&response);
        });
        DashServer {
            port,
            info_hits,
            init_hits,
            segment_hits,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn aac_lc_stream_open_serves_high_without_fallback() {
        let track_id = 9_200_010;
        clear_quality_cache(track_id, "HIGH");
        let server = aac_dash_server(track_id, "HIGH", "mp4a.40.2", "aac-lc.mp4", 15_360);
        let full = audio_decode("aac-lc.mp4");
        let mut source = StreamSource::open(loopback_client(server.port), track_id, "HIGH", false)
            .await
            .expect("open");
        assert_eq!(source.served_quality(), Some("HIGH"));
        assert_eq!(source.total_frames(), Some(44_100));
        let format = source.format();
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        let pcm = pull_all(&mut source, frame_bytes);
        assert_eq!(pcm, full.pcm);
        assert!(server.segment_hits.load(Ordering::SeqCst) >= 3);
        clear_quality_cache(track_id, "HIGH");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn he_aac_stream_open_serves_low_without_fallback() {
        let track_id = 9_200_011;
        clear_quality_cache(track_id, "LOW");
        let server = aac_dash_server(track_id, "LOW", "mp4a.40.5", "he-aac.mp4", 16_384);
        let full = audio_decode("he-aac.mp4");
        let mut source = StreamSource::open(loopback_client(server.port), track_id, "LOW", false)
            .await
            .expect("open");
        assert_eq!(source.served_quality(), Some("LOW"));
        assert_eq!(source.total_frames(), Some(44_100));
        let format = source.format();
        assert_eq!(format.sample_rate, 44_100);
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        let pcm = pull_all(&mut source, frame_bytes);
        assert_eq!(pcm, full.pcm);
        assert!(server.segment_hits.load(Ordering::SeqCst) >= 3);
        clear_quality_cache(track_id, "LOW");
    }

    fn loopback_client(port: u16) -> V1Client {
        V1Client::with_base_url(
            "token-secreto".to_string(),
            "BR",
            format!("http://127.0.0.1:{port}"),
        )
        .expect("base url")
        .with_openapi_base_url(refused_openapi_base())
        .expect("openapi base")
    }

    async fn open_and_pull(server: &DashServer, track_id: i64) -> usize {
        let mut source =
            StreamSource::open(loopback_client(server.port), track_id, "LOSSLESS", false)
                .await
                .expect("open");
        let (init, first) = fixture();
        let format = fixture_format(&init, &first);
        let frame_bytes = usize::from(format.channels) * usize::from(format.bits / 8);
        let mut out = vec![0u8; 65_536];
        let frames = pull_some(&mut source, &mut out, frame_bytes);
        drop(source);
        frames
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn initial_init_expiry_refetches_before_playback() {
        let track_id = 9_200_001;
        clear_cache(track_id);
        let server = dash_server(track_id, true, false);
        let frames = open_and_pull(&server, track_id).await;
        assert!(frames > 0);
        assert_eq!(server.info_hits.load(Ordering::SeqCst), 2);
        assert_eq!(server.init_hits.load(Ordering::SeqCst), 2);
        assert_eq!(server.segment_hits.load(Ordering::SeqCst), 1);
        clear_cache(track_id);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn initial_segment_expiry_refetches_before_playback() {
        let track_id = 9_200_002;
        clear_cache(track_id);
        let server = dash_server(track_id, false, true);
        let frames = open_and_pull(&server, track_id).await;
        assert!(frames > 0);
        assert_eq!(server.info_hits.load(Ordering::SeqCst), 2);
        assert_eq!(server.init_hits.load(Ordering::SeqCst), 2);
        assert_eq!(server.segment_hits.load(Ordering::SeqCst), 2);
        clear_cache(track_id);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn initial_expiry_refetches_only_once() {
        let track_id = 9_200_003;
        clear_cache(track_id);
        let server = dash_server(track_id, true, true);
        let error = StreamSource::open(loopback_client(server.port), track_id, "LOSSLESS", false)
            .await
            .err()
            .expect("erro");
        let text = error.to_string();
        assert!(text.contains("expirada"), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert_eq!(server.info_hits.load(Ordering::SeqCst), 2);
        assert_eq!(server.init_hits.load(Ordering::SeqCst), 2);
        assert_eq!(server.segment_hits.load(Ordering::SeqCst), 1);
        clear_cache(track_id);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn corrupt_hot_cache_falls_back_to_the_network() {
        let track_id = 9_200_004;
        clear_cache(track_id);
        crate::cache::store(track_id, "LOSSLESS", "m4a", b"not audio").expect("store");
        let server = dash_server(track_id, false, false);
        let frames = open_and_pull(&server, track_id).await;
        assert!(frames > 0);
        clear_cache(track_id);
    }

    #[test]
    fn codec_gate_accepts_flac_and_aac() {
        assert!(streamable_codec(Some("flac")));
        assert!(streamable_codec(Some("mp4a.40.2")));
        assert!(streamable_codec(Some("mp4a.40.5")));
        assert!(!streamable_codec(Some("ec-3")));
        assert!(!streamable_codec(None));
        assert!(is_aac(Some("mp4a.40.2")));
        assert!(!is_aac(Some("flac")));
    }

    #[test]
    fn refetch_covers_expiry_missing_and_network() {
        assert!(should_refetch(&anyhow::Error::new(FetchError::Expired)));
        assert!(should_refetch(&anyhow::Error::new(FetchError::Status {
            status: 404,
            segment: None,
        })));
        assert!(should_refetch(&anyhow::Error::new(FetchError::Network(
            "reset".to_string()
        ))));
        assert!(!should_refetch(&anyhow::Error::new(FetchError::Status {
            status: 500,
            segment: None,
        })));
        assert!(!should_refetch(&anyhow::Error::new(
            FetchError::RateLimited(Some(1))
        )));
        assert!(!should_refetch(&anyhow!("outro")));
    }
}
