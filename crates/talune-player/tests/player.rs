#[test]
fn resume_on_stopped_starts_current_track_when_queue_exists() {
    let mut harness = harness(vec![(1, tone(1, 400, RATE), 0)], false);
    harness.player.set_queue(vec![1], 0, None);
    assert_eq!(harness.player.snapshot().status, "Stopped");
    harness.player.resume();
    let events = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(event, PlayerEvent::TrackStarted(_))
    });
    assert!(!events.is_empty(), "deve emitir TrackStarted");
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
}

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use talune_player::limiter::Limiter;
use talune_player::{
    AudioFormat, Decoded, DecodedSource, Fallback, LoadFuture, OpenFuture, Output, OutputError,
    OutputFactory, OutputMode, PlayRequest, Player, PlayerEvent, Pull, Repeat, Resolver, Source,
    SourceError, TrackMeta, TrackMetadata,
};
use talune_protocol::payloads::{DeviceInfo, NegotiatedFormat, OutputFallback};
use talune_protocol::{error_codes, output_modes, playback_states, Message};
use tokio::runtime::Runtime;
use tokio::sync::broadcast::Receiver;

const RATE: u32 = 8_000;
const CAPACITY_FRAMES: u64 = 256;

#[derive(Default)]
struct FakeState {
    opens: Vec<(AudioFormat, OutputMode)>,
    streams: Vec<Vec<u8>>,
    busy: bool,
    fail_opens: bool,
    disconnect_at: Option<u64>,
    flushes: usize,
    frozen: Arc<AtomicBool>,
    negotiated: Option<NegotiatedFormat>,
    capacity_frames: Option<u64>,
    peak_lead_frames: u64,
    heard_frames: Arc<AtomicU64>,
}

struct FakeOutput {
    state: Arc<Mutex<FakeState>>,
    stream: usize,
    format: AudioFormat,
    mode: OutputMode,
    written: u64,
    played_base: u64,
    running_since: Option<Instant>,
    frozen: Arc<AtomicBool>,
    heard_frames: Arc<AtomicU64>,
}

impl FakeOutput {
    fn frame_bytes(&self) -> usize {
        usize::from(self.format.channels) * usize::from(self.format.bits / 8)
    }
}

impl Output for FakeOutput {
    fn format(&self) -> AudioFormat {
        self.format
    }

    fn mode(&self) -> OutputMode {
        self.mode
    }

    fn bit_perfect(&self) -> bool {
        self.mode == OutputMode::Exclusive
    }

    fn device_id(&self) -> Option<String> {
        Some("fake-dac".to_string())
    }

    fn device_name(&self) -> Option<String> {
        Some("Fake DAC".to_string())
    }

    fn fallback(&self) -> Option<Fallback> {
        None
    }

    fn negotiated_format(&self) -> Option<NegotiatedFormat> {
        self.state.lock().unwrap().negotiated.clone()
    }

    fn write(&mut self, pcm: &[u8]) -> Result<usize, OutputError> {
        let mut state = self.state.lock().unwrap();
        if let Some(limit) = state.disconnect_at {
            if self.written >= limit {
                state.disconnect_at = None;
                return Err(OutputError::Disconnected("device removido".to_string()));
            }
        }
        let capacity = state.capacity_frames.unwrap_or(CAPACITY_FRAMES);
        let free = capacity.saturating_sub(self.written - self.played_frames());
        if free == 0 {
            drop(state);
            std::thread::sleep(Duration::from_millis(1));
            return Ok(0);
        }
        let frames = ((pcm.len() / self.frame_bytes()) as u64).min(free) as usize;
        state.streams[self.stream].extend_from_slice(&pcm[..frames * self.frame_bytes()]);
        self.written += frames as u64;
        if self.running_since.is_none() && self.played_base == 0 {
            self.running_since = Some(Instant::now());
        }
        let lead = self.written - self.played_frames();
        state.peak_lead_frames = state.peak_lead_frames.max(lead);
        Ok(frames)
    }

    fn flush(&mut self) -> Result<(), OutputError> {
        self.state.lock().unwrap().flushes += 1;
        Ok(())
    }

    fn played_frames(&self) -> u64 {
        if self.frozen.load(Ordering::SeqCst) {
            return self.played_base;
        }
        let running = self
            .running_since
            .map(|since| {
                (since.elapsed().as_secs_f64() * f64::from(self.format.sample_rate)) as u64
            })
            .unwrap_or(0);
        let played = (self.played_base + running).min(self.written);
        self.heard_frames.store(played, Ordering::SeqCst);
        played
    }

    fn pause(&mut self) -> Result<(), OutputError> {
        self.played_base = self.played_frames();
        self.running_since = None;
        Ok(())
    }

    fn resume(&mut self) -> Result<(), OutputError> {
        self.running_since = Some(Instant::now());
        Ok(())
    }

    fn drain(&mut self) {}
}

struct FakeFactory {
    state: Arc<Mutex<FakeState>>,
}

impl OutputFactory for FakeFactory {
    fn open(
        &mut self,
        format: AudioFormat,
        _device: Option<&str>,
        mode: OutputMode,
    ) -> Result<Box<dyn Output>, OutputError> {
        let mut state = self.state.lock().unwrap();
        if state.fail_opens {
            return Err(OutputError::Other("device indisponível".to_string()));
        }
        if mode == OutputMode::Exclusive && state.busy {
            return Err(OutputError::Busy("device ocupado".to_string()));
        }
        state.opens.push((format, mode));
        state.streams.push(Vec::new());
        Ok(Box::new(FakeOutput {
            state: self.state.clone(),
            stream: state.streams.len() - 1,
            format,
            mode,
            written: 0,
            played_base: 0,
            running_since: None,
            frozen: state.frozen.clone(),
            heard_frames: state.heard_frames.clone(),
        }))
    }

    fn devices(&self) -> Result<Vec<DeviceInfo>, OutputError> {
        Ok(vec![DeviceInfo {
            id: "fake-dac".to_string(),
            name: "Fake DAC".to_string(),
            is_default: true,
        }])
    }
}

#[derive(Default)]
struct FakeResolver {
    tracks: HashMap<i64, (Decoded, Duration)>,
    openings: Arc<AtomicUsize>,
}

impl Resolver for FakeResolver {
    fn load(&self, track_id: i64, _quality: &str) -> LoadFuture {
        let entry = self.tracks.get(&track_id).cloned();
        Box::pin(async move {
            let (decoded, delay) = entry.ok_or_else(|| anyhow::anyhow!("faixa ausente"))?;
            tokio::time::sleep(delay).await;
            Ok(decoded)
        })
    }

    fn open(&self, track_id: i64, quality: &str) -> OpenFuture {
        self.openings.fetch_add(1, Ordering::SeqCst);
        let future = self.load(track_id, quality);
        Box::pin(async move {
            let decoded = future.await?;
            Ok(Box::new(DecodedSource::new(Arc::new(decoded))) as Box<dyn Source>)
        })
    }
}

struct MemorySource {
    decoded: Decoded,
    cursor: usize,
    pending_once: bool,
    unknown_total: bool,
    seeks: Arc<Mutex<Vec<u64>>>,
}

impl MemorySource {
    fn new(decoded: Decoded, pending_once: bool, seeks: Arc<Mutex<Vec<u64>>>) -> Self {
        Self {
            decoded,
            cursor: 0,
            pending_once,
            unknown_total: false,
            seeks,
        }
    }
}

impl Source for MemorySource {
    fn format(&self) -> AudioFormat {
        self.decoded.format()
    }

    fn total_frames(&self) -> Option<u64> {
        if self.unknown_total {
            return None;
        }
        Some(self.decoded.frames() as u64)
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        if self.pending_once {
            self.pending_once = false;
            return Pull::Pending;
        }
        let frame_bytes = self.decoded.frame_bytes();
        let remaining = self.decoded.frames().saturating_sub(self.cursor);
        if remaining == 0 {
            return Pull::End;
        }
        let frames = max_frames.min(out.len() / frame_bytes).min(remaining);
        let start = self.cursor * frame_bytes;
        let end = start + frames * frame_bytes;
        out[..frames * frame_bytes].copy_from_slice(&self.decoded.pcm[start..end]);
        self.cursor += frames;
        Pull::Frames(frames)
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        let frame = usize::try_from(frame).unwrap_or(usize::MAX);
        self.cursor = frame.min(self.decoded.frames());
        self.seeks.lock().unwrap().push(frame as u64);
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.decoded.frames().saturating_sub(self.cursor)
    }
}

struct SourceResolver {
    decoded: Decoded,
    pending_once: bool,
    unknown_total: bool,
    seeks: Arc<Mutex<Vec<u64>>>,
    openings: Arc<AtomicUsize>,
}

impl SourceResolver {
    fn new(decoded: Decoded) -> Self {
        Self {
            decoded,
            pending_once: false,
            unknown_total: false,
            seeks: Arc::new(Mutex::new(Vec::new())),
            openings: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl Resolver for SourceResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, _quality: &str) -> OpenFuture {
        self.openings.fetch_add(1, Ordering::SeqCst);
        let mut source =
            MemorySource::new(self.decoded.clone(), self.pending_once, self.seeks.clone());
        source.unknown_total = self.unknown_total;
        Box::pin(async move { Ok(Box::new(source) as Box<dyn Source>) })
    }
}

type SeekLog = Arc<Mutex<Vec<u64>>>;

struct TrackSeekResolver {
    tracks: HashMap<i64, (Decoded, SeekLog)>,
}

impl Resolver for TrackSeekResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, track_id: i64, _quality: &str) -> OpenFuture {
        let entry = self.tracks.get(&track_id).cloned();
        Box::pin(async move {
            let (decoded, seeks) = entry.ok_or_else(|| anyhow::anyhow!("faixa ausente"))?;
            Ok(Box::new(MemorySource::new(decoded, false, seeks)) as Box<dyn Source>)
        })
    }
}

struct FailAfterSource {
    decoded: Decoded,
    fail_at: usize,
    cursor: usize,
}

impl Source for FailAfterSource {
    fn format(&self) -> AudioFormat {
        self.decoded.format()
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.decoded.frames() as u64)
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        if self.cursor >= self.fail_at {
            std::thread::sleep(Duration::from_millis(50));
            return Pull::Failed(SourceError::Network("stream caiu".to_string()));
        }
        let frame_bytes = self.decoded.frame_bytes();
        let remaining = self.fail_at.saturating_sub(self.cursor);
        if remaining == 0 {
            return Pull::End;
        }
        let frames = max_frames.min(64).min(remaining);
        let start = self.cursor * frame_bytes;
        let end = start + frames * frame_bytes;
        out[..frames * frame_bytes].copy_from_slice(&self.decoded.pcm[start..end]);
        self.cursor += frames;
        Pull::Frames(frames)
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        self.cursor = usize::try_from(frame)
            .unwrap_or(usize::MAX)
            .min(self.decoded.frames());
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.decoded.frames().saturating_sub(self.cursor)
    }
}

struct FlakyResolver {
    decoded: Decoded,
    opens: Arc<AtomicUsize>,
    buffered_opens: Arc<AtomicUsize>,
}

impl Resolver for FlakyResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, _quality: &str) -> OpenFuture {
        self.opens.fetch_add(1, Ordering::SeqCst);
        let decoded = self.decoded.clone();
        Box::pin(async move {
            Ok(Box::new(FailAfterSource {
                decoded,
                fail_at: 200,
                cursor: 0,
            }) as Box<dyn Source>)
        })
    }

    fn open_buffered(&self, _track_id: i64, _quality: &str) -> OpenFuture {
        self.buffered_opens.fetch_add(1, Ordering::SeqCst);
        let decoded = self.decoded.clone();
        Box::pin(
            async move { Ok(Box::new(DecodedSource::new(Arc::new(decoded))) as Box<dyn Source>) },
        )
    }
}

struct StallingSource {
    decoded: Decoded,
    cursor: usize,
    buffering: Arc<AtomicBool>,
}

impl Source for StallingSource {
    fn format(&self) -> AudioFormat {
        self.decoded.format()
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.decoded.frames() as u64)
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        if self.buffering.load(Ordering::SeqCst) {
            return Pull::Pending;
        }
        let frame_bytes = self.decoded.frame_bytes();
        let remaining = self.decoded.frames().saturating_sub(self.cursor);
        if remaining == 0 {
            return Pull::End;
        }
        let frames = max_frames.min(out.len() / frame_bytes).min(remaining);
        let start = self.cursor * frame_bytes;
        let end = start + frames * frame_bytes;
        out[..frames * frame_bytes].copy_from_slice(&self.decoded.pcm[start..end]);
        self.cursor += frames;
        Pull::Frames(frames)
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        self.cursor = usize::try_from(frame)
            .unwrap_or(usize::MAX)
            .min(self.decoded.frames());
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.decoded.frames().saturating_sub(self.cursor)
    }

    fn is_buffering(&self) -> bool {
        self.buffering.load(Ordering::SeqCst)
    }
}

struct StallingResolver {
    decoded: Decoded,
    buffering: Arc<AtomicBool>,
}

impl Resolver for StallingResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, _quality: &str) -> OpenFuture {
        let source = StallingSource {
            decoded: self.decoded.clone(),
            cursor: 0,
            buffering: self.buffering.clone(),
        };
        Box::pin(async move { Ok(Box::new(source) as Box<dyn Source>) })
    }
}

struct EndingSource {
    decoded: Decoded,
    cursor: usize,
    buffering: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl Source for EndingSource {
    fn format(&self) -> AudioFormat {
        self.decoded.format()
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.decoded.frames() as u64)
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        if self.ended.load(Ordering::SeqCst) {
            return Pull::End;
        }
        if self.buffering.load(Ordering::SeqCst) {
            return Pull::Pending;
        }
        let frame_bytes = self.decoded.frame_bytes();
        let remaining = self.decoded.frames().saturating_sub(self.cursor);
        if remaining == 0 {
            return Pull::End;
        }
        let frames = max_frames.min(out.len() / frame_bytes).min(remaining);
        let start = self.cursor * frame_bytes;
        let end = start + frames * frame_bytes;
        out[..frames * frame_bytes].copy_from_slice(&self.decoded.pcm[start..end]);
        self.cursor += frames;
        Pull::Frames(frames)
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        self.cursor = usize::try_from(frame)
            .unwrap_or(usize::MAX)
            .min(self.decoded.frames());
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.decoded.frames().saturating_sub(self.cursor)
    }

    fn is_buffering(&self) -> bool {
        self.buffering.load(Ordering::SeqCst)
    }
}

struct EndingResolver {
    decoded: Decoded,
    buffering: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl Resolver for EndingResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, _quality: &str) -> OpenFuture {
        let source = EndingSource {
            decoded: self.decoded.clone(),
            cursor: 0,
            buffering: self.buffering.clone(),
            ended: self.ended.clone(),
        };
        Box::pin(async move { Ok(Box::new(source) as Box<dyn Source>) })
    }
}

struct ReportingSource {
    decoded: Decoded,
    cursor: usize,
    buffering: Arc<AtomicBool>,
}

impl Source for ReportingSource {
    fn format(&self) -> AudioFormat {
        self.decoded.format()
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.decoded.frames() as u64)
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        let frame_bytes = self.decoded.frame_bytes();
        let remaining = self.decoded.frames().saturating_sub(self.cursor);
        if remaining == 0 {
            return Pull::End;
        }
        let frames = max_frames.min(out.len() / frame_bytes).min(remaining);
        let start = self.cursor * frame_bytes;
        let end = start + frames * frame_bytes;
        out[..frames * frame_bytes].copy_from_slice(&self.decoded.pcm[start..end]);
        self.cursor += frames;
        Pull::Frames(frames)
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        self.cursor = usize::try_from(frame)
            .unwrap_or(usize::MAX)
            .min(self.decoded.frames());
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.decoded.frames().saturating_sub(self.cursor)
    }

    fn is_buffering(&self) -> bool {
        self.buffering.load(Ordering::SeqCst)
    }
}

struct ReportingResolver {
    decoded: Decoded,
    buffering: Arc<AtomicBool>,
}

impl Resolver for ReportingResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, _quality: &str) -> OpenFuture {
        let source = ReportingSource {
            decoded: self.decoded.clone(),
            cursor: 0,
            buffering: self.buffering.clone(),
        };
        Box::pin(async move { Ok(Box::new(source) as Box<dyn Source>) })
    }
}

struct SwitchResolver {
    first: Decoded,
    second: Decoded,
    buffering: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl Resolver for SwitchResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, track_id: i64, _quality: &str) -> OpenFuture {
        let first = self.first.clone();
        let second = self.second.clone();
        let buffering = self.buffering.clone();
        let ended = self.ended.clone();
        Box::pin(async move {
            let source: Box<dyn Source> = if track_id == 1 {
                Box::new(EndingSource {
                    decoded: first,
                    cursor: 0,
                    buffering,
                    ended,
                })
            } else {
                Box::new(DecodedSource::new(Arc::new(second)))
            };
            Ok(source)
        })
    }
}

struct ServedResolver {
    decoded: Decoded,
    served: Option<String>,
}

impl Resolver for ServedResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, _quality: &str) -> OpenFuture {
        let decoded = Arc::new(self.decoded.clone());
        let served = self.served.clone();
        Box::pin(async move {
            let source: Box<dyn Source> = match served {
                Some(quality) => Box::new(DecodedSource::with_quality(decoded, quality)),
                None => Box::new(DecodedSource::new(decoded)),
            };
            Ok(source)
        })
    }
}

struct QualityResolver {
    decoded: Decoded,
    qualities: Arc<Mutex<Vec<String>>>,
}

impl Resolver for QualityResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, quality: &str) -> OpenFuture {
        self.qualities.lock().unwrap().push(quality.to_string());
        let mut decoded = self.decoded.clone();
        if quality.eq_ignore_ascii_case("HI_RES_LOSSLESS") {
            decoded.sample_rate = 192_000;
        }
        Box::pin(
            async move { Ok(Box::new(DecodedSource::new(Arc::new(decoded))) as Box<dyn Source>) },
        )
    }
}

struct FailingQualityResolver {
    decoded: Decoded,
}

impl Resolver for FailingQualityResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("use open")) })
    }

    fn open(&self, _track_id: i64, quality: &str) -> OpenFuture {
        if quality.eq_ignore_ascii_case("HI_RES_LOSSLESS") {
            return Box::pin(async { Err(anyhow::anyhow!("hi-res indisponível")) });
        }
        let decoded = self.decoded.clone();
        Box::pin(
            async move { Ok(Box::new(DecodedSource::new(Arc::new(decoded))) as Box<dyn Source>) },
        )
    }
}

fn tone(value: i16, frames: usize, sample_rate: u32) -> Decoded {
    let mut pcm = Vec::with_capacity(frames * 2);
    for _ in 0..frames {
        pcm.extend_from_slice(&value.to_le_bytes());
    }
    Decoded {
        sample_rate,
        channels: 1,
        bits: 16,
        valid_bits: 16,
        pcm,
    }
}

fn ramp(frames: usize, sample_rate: u32) -> Decoded {
    let mut pcm = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        pcm.extend_from_slice(&(frame as i16).to_le_bytes());
    }
    Decoded {
        sample_rate,
        channels: 1,
        bits: 16,
        valid_bits: 16,
        pcm,
    }
}

struct Harness {
    _runtime: Runtime,
    state: Arc<Mutex<FakeState>>,
    player: Player,
    events: Receiver<PlayerEvent>,
}

fn harness(tracks: Vec<(i64, Decoded, u64)>, busy: bool) -> Harness {
    let mut resolver = FakeResolver::default();
    for (id, decoded, delay) in tracks {
        resolver
            .tracks
            .insert(id, (decoded, Duration::from_millis(delay)));
    }
    harness_resolver(Arc::new(resolver), busy)
}

fn harness_resolver(resolver: Arc<dyn Resolver>, busy: bool) -> Harness {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let state = Arc::new(Mutex::new(FakeState {
        busy,
        ..FakeState::default()
    }));
    let player = Player::new(
        Box::new(FakeFactory {
            state: state.clone(),
        }),
        resolver,
        runtime.handle().clone(),
    )
    .unwrap();
    let events = player.subscribe();
    Harness {
        _runtime: runtime,
        state,
        player,
        events,
    }
}

fn request(tracks: Vec<i64>, exclusive: bool) -> PlayRequest {
    PlayRequest {
        tracks,
        index: 0,
        quality: Some("LOSSLESS".to_string()),
        device: None,
        autoplay: false,
        exclusive,
        start_seconds: 0.0,
        max_seconds: None,
        source: None,
    }
}

fn collect_until(
    events: &mut Receiver<PlayerEvent>,
    timeout: Duration,
    done: impl Fn(&PlayerEvent) -> bool,
) -> Vec<PlayerEvent> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        match events.try_recv() {
            Ok(event) => {
                let finished = done(&event);
                seen.push(event);
                if finished {
                    return seen;
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    panic!("evento esperado não chegou; recebidos: {seen:?}");
}

fn stopped(event: &PlayerEvent) -> bool {
    matches!(event, PlayerEvent::State(state) if state.status == playback_states::STOPPED)
}

fn drain_events(events: &mut Receiver<PlayerEvent>, window: Duration) -> Vec<PlayerEvent> {
    let deadline = Instant::now() + window;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        while let Ok(event) = events.try_recv() {
            seen.push(event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    seen
}

fn buffering_count(events: &[PlayerEvent], expected: Option<bool>) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, PlayerEvent::State(state) if state.buffering == expected))
        .count()
}

fn state_status_count(events: &[PlayerEvent], status: &str) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, PlayerEvent::State(state) if state.status == status))
        .count()
}

fn wait_buffering(player: &Player, expected: Option<bool>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let current = player.snapshot().buffering;
        if current == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "snapshot buffering={current:?}, esperado {expected:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_output_bytes(state: &Arc<Mutex<FakeState>>, bytes: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let filled = state
            .lock()
            .unwrap()
            .streams
            .first()
            .map(|stream| stream.len())
            .unwrap_or(0);
        if filled >= bytes {
            return;
        }
        assert!(Instant::now() < deadline, "saída encheu {filled} bytes");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn started_ids(events: &[PlayerEvent]) -> Vec<i64> {
    events
        .iter()
        .filter_map(|event| match event {
            PlayerEvent::TrackStarted(started) => Some(started.track_id),
            _ => None,
        })
        .collect()
}

#[test]
fn slow_resolver_does_not_stall_the_current_track() {
    let first = tone(1, 800, RATE);
    let mut harness = harness(
        vec![(1, first.clone(), 0), (2, tone(2, 800, RATE), 400)],
        false,
    );
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    std::thread::sleep(Duration::from_millis(200));
    let state = harness.state.lock().unwrap();
    assert_eq!(state.streams[0], first.pcm);
}

#[test]
fn source_failure_restarts_in_buffered_mode_from_the_heard_position() {
    let decoded = ramp(1600, RATE);
    let opens = Arc::new(AtomicUsize::new(0));
    let buffered_opens = Arc::new(AtomicUsize::new(0));
    let resolver = Arc::new(FlakyResolver {
        decoded: decoded.clone(),
        opens: opens.clone(),
        buffered_opens: buffered_opens.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    let events = collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    assert_eq!(started_ids(&events), vec![1, 1], "{events:?}");
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    assert_eq!(buffered_opens.load(Ordering::SeqCst), 1);
    let state = harness.state.lock().unwrap();
    assert_eq!(state.streams.len(), 2);
    let second = &state.streams[1];
    assert!(second.len() >= 2, "fallback sem áudio");
    let first_frame = i16::from_le_bytes([second[0], second[1]]);
    assert!(first_frame > 0, "fallback reiniciou no zero");
    assert!(first_frame < decoded.frames() as i16);
}

#[test]
fn same_format_tracks_play_gapless_on_one_output() {
    let first = tone(1, 800, RATE);
    let second = tone(2, 800, RATE);
    let mut harness = harness(vec![(1, first.clone(), 0), (2, second.clone(), 0)], true);
    harness.player.play(request(vec![1, 2], false));
    let events = collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    assert_eq!(started_ids(&events), vec![1, 2]);
    let state = harness.state.lock().unwrap();
    assert_eq!(state.opens.len(), 1);
    assert!(state.flushes > 0);
    let mut expected = first.pcm.clone();
    expected.extend_from_slice(&second.pcm);
    assert_eq!(state.streams[0], expected);
}

#[test]
fn format_change_reopens_the_output() {
    let first = tone(1, 800, RATE);
    let second = tone(2, 1600, RATE * 2);
    let mut harness = harness(vec![(1, first.clone(), 0), (2, second.clone(), 0)], false);
    harness.player.play(request(vec![1, 2], false));
    let events = collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    assert_eq!(started_ids(&events), vec![1, 2]);
    let state = harness.state.lock().unwrap();
    assert_eq!(state.opens.len(), 2);
    assert_eq!(state.opens[1].0.sample_rate, RATE * 2);
    assert_eq!(state.streams[0], first.pcm);
    assert_eq!(state.streams[1], second.pcm);
}

#[test]
fn disconnect_recovers_from_the_heard_position() {
    let track = tone(1, 2400, RATE);
    let mut harness = harness(vec![(1, track.clone(), 0)], false);
    harness.state.lock().unwrap().disconnect_at = Some(1200);
    harness.player.play(request(vec![1], false));
    let events = collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    let lost = events
        .iter()
        .position(|event| matches!(event, PlayerEvent::DeviceLost(_)));
    let recovered = events
        .iter()
        .position(|event| matches!(event, PlayerEvent::DeviceRecovered(_)));
    assert!(lost.is_some() && recovered > lost, "{events:?}");
    let state = harness.state.lock().unwrap();
    assert_eq!(state.opens.len(), 2);
    let total: usize = state.streams.iter().map(Vec::len).sum();
    assert!(total >= track.pcm.len());
    assert!(state.streams[1].len() < track.pcm.len());
}

#[test]
fn queue_change_cancels_the_stale_preload() {
    let mut harness = harness(
        vec![
            (1, tone(1, 1600, RATE), 0),
            (2, tone(2, 800, RATE), 300),
            (3, tone(3, 800, RATE), 0),
        ],
        false,
    );
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.set_queue(vec![1, 3], 0, None);
    let events = collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    assert_eq!(started_ids(&events), vec![3]);
}

#[test]
fn max_seconds_counts_only_heard_audio() {
    let mut harness = harness(vec![(1, tone(1, RATE as usize * 3, RATE), 0)], false);
    let started = Instant::now();
    harness.player.play(PlayRequest {
        max_seconds: Some(1),
        ..request(vec![1], false)
    });
    std::thread::sleep(Duration::from_millis(300));
    harness.player.pause();
    std::thread::sleep(Duration::from_millis(500));
    harness.player.resume();
    collect_until(&mut harness.events, Duration::from_secs(4), stopped);
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(1400), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(2500), "{elapsed:?}");
}

#[test]
fn busy_exclusive_device_falls_back_to_shared() {
    let mut harness = harness(vec![(1, tone(1, 400, RATE), 0)], true);
    harness.player.play(request(vec![1], true));
    let events = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(event, PlayerEvent::OutputFallback(_))
    });
    let Some(PlayerEvent::OutputFallback(fallback)) = events.last() else {
        panic!("fallback ausente");
    };
    assert_eq!(fallback.code, error_codes::DEVICE_BUSY);
    assert_eq!(fallback.mode, output_modes::SHARED);
    assert_eq!(harness.state.lock().unwrap().opens[0].1, OutputMode::Shared);
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    assert!(!harness.player.snapshot().bit_perfect);
}

#[test]
fn preload_waits_until_last_30_seconds() {
    let mut resolver = FakeResolver::default();
    resolver
        .tracks
        .insert(1, (tone(1, 120 * RATE as usize, RATE), Duration::ZERO));
    resolver
        .tracks
        .insert(2, (tone(2, 400, RATE), Duration::ZERO));
    let openings = resolver.openings.clone();
    let mut harness = harness_resolver(Arc::new(resolver), false);
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(openings.load(Ordering::SeqCst), 1);
    harness.player.seek(91.0);
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        openings.load(Ordering::SeqCst) >= 2,
        "preload não disparou: {}",
        openings.load(Ordering::SeqCst)
    );
    harness.player.stop();
}

#[test]
fn three_track_queue_preloads_one_ahead_lazily() {
    let mut resolver = FakeResolver::default();
    resolver
        .tracks
        .insert(1, (tone(1, 120 * RATE as usize, RATE), Duration::ZERO));
    resolver
        .tracks
        .insert(2, (tone(2, 60 * RATE as usize, RATE), Duration::ZERO));
    resolver
        .tracks
        .insert(3, (tone(3, 2 * RATE as usize, RATE), Duration::ZERO));
    let openings = resolver.openings.clone();
    let mut harness = harness_resolver(Arc::new(resolver), false);
    harness.player.play(request(vec![1, 2, 3], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.seek(118.0);
    collect_until(
        &mut harness.events,
        Duration::from_secs(4),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 2),
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        openings.load(Ordering::SeqCst),
        2,
        "faixa 3 aberta antes dos últimos 30 s da faixa 2"
    );
    harness.player.seek(55.0);
    let deadline = Instant::now() + Duration::from_secs(2);
    while openings.load(Ordering::SeqCst) < 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        openings.load(Ordering::SeqCst),
        3,
        "preload da faixa 3 não disparou no fim da faixa 2"
    );
    harness.player.stop();
}

#[test]
fn track_ends_when_source_returns_end() {
    let source = SourceResolver::new(tone(1, 10, RATE));
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1], false));
    let events = collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    let ended = events
        .iter()
        .find_map(|event| match event {
            PlayerEvent::TrackEnded(ended) => Some(ended),
            _ => None,
        })
        .expect("TrackEnded");
    assert!(ended.completed);
    let expected = 10.0 / f64::from(RATE);
    assert!((ended.seconds - expected).abs() < 0.001, "{ended:?}");
}

#[test]
fn pending_source_retries_without_losing_frames() {
    let track = tone(1, 800, RATE);
    let mut source = SourceResolver::new(track.clone());
    source.pending_once = true;
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1], false));
    collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    let state = harness.state.lock().unwrap();
    assert_eq!(state.streams[0], track.pcm);
}

#[test]
fn rebase_moves_source_cursor() {
    let track = tone(1, 2400, RATE);
    let source = SourceResolver::new(track);
    let seeks = source.seeks.clone();
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1], true));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    std::thread::sleep(Duration::from_millis(120));
    harness.player.pause();
    std::thread::sleep(Duration::from_millis(30));
    harness.player.resume();
    std::thread::sleep(Duration::from_millis(60));
    harness.player.stop();
    let seeks = seeks.lock().unwrap();
    assert!(seeks.iter().any(|frame| *frame > 0), "{seeks:?}");
}

#[test]
fn rebase_resets_the_partially_buffered_next_track() {
    let first = tone(1, 200, RATE);
    let second = tone(2, 800, RATE);
    let second_seeks = Arc::new(Mutex::new(Vec::new()));
    let mut tracks = HashMap::new();
    tracks.insert(1, (first.clone(), Arc::new(Mutex::new(Vec::new()))));
    tracks.insert(2, (second.clone(), second_seeks.clone()));
    let resolver = TrackSeekResolver { tracks };
    let mut harness = harness_resolver(Arc::new(resolver), false);
    let frozen = harness.state.lock().unwrap().frozen.clone();
    frozen.store(true, Ordering::SeqCst);
    harness.player.play(request(vec![1, 2], true));
    wait_output_bytes(&harness.state, CAPACITY_FRAMES as usize * 2);
    harness.player.pause();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        *second_seeks.lock().unwrap(),
        vec![0],
        "faixa 2 não voltou ao frame 0"
    );
    frozen.store(false, Ordering::SeqCst);
    harness.player.resume();
    collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    let mut expected = first.pcm.clone();
    expected.extend_from_slice(&second.pcm);
    let state = harness.state.lock().unwrap();
    assert_eq!(state.streams.last(), Some(&expected));
}

#[test]
fn repeat_one_reopens_the_same_track() {
    let source = SourceResolver::new(tone(1, 400, RATE));
    let openings = source.openings.clone();
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.set_repeat(Repeat::One);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    std::thread::sleep(Duration::from_millis(400));
    harness.player.stop();
    assert!(
        openings.load(Ordering::SeqCst) >= 2,
        "abriu {} vezes",
        openings.load(Ordering::SeqCst)
    );
}

#[test]
fn natural_end_with_unknown_duration_is_completed() {
    let mut source = SourceResolver::new(tone(1, 10, RATE));
    source.unknown_total = true;
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1], false));
    let events = collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    let ended = ended_event(&events);
    assert!(ended.completed, "{ended:?}");
}

#[test]
fn user_stop_with_unknown_duration_is_not_completed() {
    let mut source = SourceResolver::new(tone(1, RATE as usize * 8, RATE));
    source.unknown_total = true;
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    std::thread::sleep(Duration::from_millis(80));
    harness.player.stop();
    let events = collect_until(&mut harness.events, Duration::from_secs(1), |event| {
        matches!(event, PlayerEvent::TrackEnded(_))
    });
    let ended = ended_event(&events);
    assert!(!ended.completed, "{ended:?}");
    assert!(ended.seconds > 0.0, "{ended:?}");
}

#[test]
fn user_stop_after_playing_is_not_completed() {
    let mut harness = harness(vec![(1, tone(1, RATE as usize * 8, RATE), 0)], false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    std::thread::sleep(Duration::from_millis(80));
    harness.player.stop();
    let events = collect_until(&mut harness.events, Duration::from_secs(1), |event| {
        matches!(event, PlayerEvent::TrackEnded(_))
    });
    assert!(!ended_event(&events).completed);
}

fn ended_event(events: &[PlayerEvent]) -> &talune_protocol::payloads::TrackEnded {
    events
        .iter()
        .find_map(|event| match event {
            PlayerEvent::TrackEnded(ended) => Some(ended),
            _ => None,
        })
        .expect("TrackEnded")
}

#[test]
fn buffering_waits_250_ms_and_emits_one_transition_each_way() {
    let decoded = tone(1, RATE as usize * 10, RATE);
    let buffering = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(StallingResolver {
        decoded,
        buffering: buffering.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING),
    );

    buffering.store(true, Ordering::SeqCst);
    let early = drain_events(&mut harness.events, Duration::from_millis(220));
    assert_eq!(buffering_count(&early, Some(true)), 0, "{early:?}");

    let stalled = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    assert_eq!(buffering_count(&stalled, Some(true)), 1, "{stalled:?}");
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    let duplicates = drain_events(&mut harness.events, Duration::from_millis(150));
    assert_eq!(
        buffering_count(&duplicates, Some(true)),
        0,
        "{duplicates:?}"
    );

    buffering.store(false, Ordering::SeqCst);
    let resumed = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(false)),
    );
    assert_eq!(buffering_count(&resumed, Some(false)), 1, "{resumed:?}");
    wait_buffering(&harness.player, Some(false), Duration::from_secs(2));

    let duplicates = drain_events(&mut harness.events, Duration::from_millis(150));
    assert_eq!(
        buffering_count(&duplicates, Some(false)),
        0,
        "{duplicates:?}"
    );
    harness.player.stop();
}

#[test]
fn pause_clears_visible_buffering() {
    let decoded = tone(1, RATE as usize * 10, RATE);
    let buffering = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(StallingResolver {
        decoded,
        buffering: buffering.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING),
    );
    buffering.store(true, Ordering::SeqCst);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    harness.player.pause();
    let paused = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PAUSED),
    );
    assert_eq!(
        state_status_count(&paused, playback_states::PAUSED),
        1,
        "{paused:?}"
    );
    let state = paused
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::State(state) => Some(state),
            _ => None,
        })
        .unwrap();
    assert_eq!(state.buffering, None);
    wait_buffering(&harness.player, None, Duration::from_secs(2));

    let extra = drain_events(&mut harness.events, Duration::from_millis(100));
    assert_eq!(buffering_count(&extra, Some(true)), 0, "{extra:?}");
    harness.player.stop();
}

#[test]
fn seek_clears_visible_buffering_once() {
    let decoded = tone(1, RATE as usize * 10, RATE);
    let buffering = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(StallingResolver {
        decoded,
        buffering: buffering.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING),
    );
    buffering.store(true, Ordering::SeqCst);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    harness.player.seek(2.0);
    let cleared = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::State(state)
                if state.status == playback_states::PLAYING && state.buffering.is_none()
        )
    });
    assert_eq!(buffering_count(&cleared, None), 1, "{cleared:?}");
    wait_buffering(&harness.player, None, Duration::from_secs(2));

    let extra = drain_events(&mut harness.events, Duration::from_millis(100));
    assert_eq!(buffering_count(&extra, None), 0, "{extra:?}");
    harness.player.stop();
}

#[test]
fn skip_clears_visible_buffering_once() {
    let decoded = tone(1, RATE as usize * 10, RATE);
    let buffering = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(StallingResolver {
        decoded,
        buffering: buffering.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    buffering.store(true, Ordering::SeqCst);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    harness.player.next();
    let cleared = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::State(state)
                if state.status == playback_states::PLAYING && state.buffering.is_none()
        )
    });
    assert_eq!(buffering_count(&cleared, None), 1, "{cleared:?}");
    assert!(started_ids(&cleared).contains(&2), "{cleared:?}");
    wait_buffering(&harness.player, None, Duration::from_secs(2));

    let extra = drain_events(&mut harness.events, Duration::from_millis(100));
    assert_eq!(buffering_count(&extra, None), 0, "{extra:?}");
    harness.player.stop();
}

#[test]
fn play_while_playing_clears_visible_buffering_once() {
    let decoded = tone(1, RATE as usize * 10, RATE);
    let buffering = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(StallingResolver {
        decoded,
        buffering: buffering.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING),
    );
    buffering.store(true, Ordering::SeqCst);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    harness.player.play(request(vec![2], false));
    let cleared = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::State(state)
                if state.status == playback_states::PLAYING && state.buffering.is_none()
        )
    });
    assert_eq!(buffering_count(&cleared, None), 1, "{cleared:?}");
    assert_eq!(buffering_count(&cleared, Some(true)), 0, "{cleared:?}");
    wait_buffering(&harness.player, None, Duration::from_secs(2));

    let extra = drain_events(&mut harness.events, Duration::from_millis(100));
    assert_eq!(buffering_count(&extra, None), 0, "{extra:?}");
    harness.player.stop();
}

#[test]
fn recovery_exhaustion_clears_buffering_before_paused() {
    let decoded = tone(1, RATE as usize * 30, RATE);
    let buffering = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(ReportingResolver {
        decoded,
        buffering: buffering.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING),
    );
    buffering.store(true, Ordering::SeqCst);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    {
        let mut state = harness.state.lock().unwrap();
        state.fail_opens = true;
        state.disconnect_at = Some(0);
    }
    let paused = collect_until(
        &mut harness.events,
        Duration::from_secs(8),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PAUSED),
    );
    assert_eq!(buffering_count(&paused, Some(true)), 0, "{paused:?}");
    let state = paused
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::State(state) => Some(state),
            _ => None,
        })
        .unwrap();
    assert_eq!(state.status, playback_states::PAUSED);
    assert_eq!(state.buffering, None);
    wait_buffering(&harness.player, None, Duration::from_secs(2));
    harness.player.stop();
}

#[test]
fn natural_end_clears_buffering_before_stopped() {
    let decoded = tone(1, RATE as usize * 10, RATE);
    let buffering = Arc::new(AtomicBool::new(false));
    let ended = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(EndingResolver {
        decoded,
        buffering: buffering.clone(),
        ended: ended.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING),
    );
    buffering.store(true, Ordering::SeqCst);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    ended.store(true, Ordering::SeqCst);
    let events = collect_until(&mut harness.events, Duration::from_secs(3), stopped);
    assert_eq!(buffering_count(&events, Some(true)), 0, "{events:?}");
    let state = events
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::State(state) => Some(state),
            _ => None,
        })
        .unwrap();
    assert_eq!(state.status, playback_states::STOPPED);
    assert_eq!(state.buffering, None);
    wait_buffering(&harness.player, None, Duration::from_secs(2));
}

#[test]
fn gapless_switch_clears_stale_buffering() {
    let buffering = Arc::new(AtomicBool::new(false));
    let ended = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(SwitchResolver {
        first: tone(1, RATE as usize * 10, RATE),
        second: tone(2, RATE as usize * 10, RATE),
        buffering: buffering.clone(),
        ended: ended.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    buffering.store(true, Ordering::SeqCst);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));

    ended.store(true, Ordering::SeqCst);
    let mut switched = collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 2),
    );
    switched.extend(drain_events(
        &mut harness.events,
        Duration::from_millis(200),
    ));
    assert_eq!(buffering_count(&switched, Some(true)), 0, "{switched:?}");
    assert_eq!(buffering_count(&switched, None), 1, "{switched:?}");
    assert_eq!(buffering_count(&switched, Some(false)), 0, "{switched:?}");
    wait_buffering(&harness.player, None, Duration::from_secs(2));
    harness.player.stop();
}

#[test]
fn stop_resets_buffering_state() {
    let decoded = tone(1, RATE as usize * 10, RATE);
    let buffering = Arc::new(AtomicBool::new(true));
    let resolver = Arc::new(StallingResolver { decoded, buffering });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.buffering == Some(true)),
    );
    harness.player.stop();
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    wait_buffering(&harness.player, None, Duration::from_secs(2));
}

#[test]
fn transport_state_carries_position_and_duration() {
    let decoded = tone(1, RATE as usize * 4, RATE);
    let mut harness = harness(vec![(1, decoded, 0)], false);
    harness.player.play(request(vec![1], false));
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING && state.duration_ms == Some(4_000)),
    );
    let playing = events
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::State(state) => Some(state),
            _ => None,
        })
        .expect("estado");
    assert!(playing.position_ms.is_some());
    assert_eq!(playing.duration_ms, Some(4_000));

    harness.player.pause();
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PAUSED),
    );
    let paused = events
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::State(state) => Some(state),
            _ => None,
        })
        .expect("pausa");
    assert_eq!(paused.duration_ms, Some(4_000));
    assert!(paused.position_ms.is_some());

    harness.player.resume();
    collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING && state.duration_ms == Some(4_000)),
    );

    harness.player.seek(2.0);
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::State(state) if state.position_ms.is_some_and(|position| position >= 1_900)),
    );
    let sought = events
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::State(state) => Some(state),
            _ => None,
        })
        .expect("seek");
    assert_eq!(sought.duration_ms, Some(4_000));

    harness.player.stop();
    collect_until(&mut harness.events, Duration::from_secs(3), stopped);
}

#[test]
fn next_and_previous_emit_track_started_and_state() {
    let mut harness = harness(
        vec![
            (1, tone(1, RATE as usize, RATE), 0),
            (2, tone(2, RATE as usize, RATE), 0),
        ],
        false,
    );
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING && state.duration_ms == Some(1_000)),
    );
    harness.player.next();
    collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 2),
    );
    collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING && state.duration_ms == Some(1_000)),
    );
    harness.player.previous();
    collect_until(
        &mut harness.events,
        Duration::from_secs(3),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.stop();
    collect_until(&mut harness.events, Duration::from_secs(3), stopped);
}

#[test]
fn player_events_match_the_protocol_fixture() {
    let fixture = include_str!("fixtures/event-output-fallback.json");
    let Message::Event(expected) = Message::parse(fixture).unwrap() else {
        panic!("fixture não é evento");
    };
    let event = PlayerEvent::OutputFallback(OutputFallback {
        requested_mode: output_modes::EXCLUSIVE.to_string(),
        mode: output_modes::SHARED.to_string(),
        code: error_codes::DEVICE_BUSY.to_string(),
        message: "device em uso exclusivo por outro processo".to_string(),
    })
    .to_event()
    .unwrap();
    assert_eq!(event, expected);
}

#[test]
fn play_reports_source_and_quality_in_snapshot_and_events() {
    let mut harness = harness(vec![(1, tone(1, RATE as usize * 30, RATE), 0)], false);
    let source = talune_protocol::payloads::QueueSource {
        kind: "album".to_string(),
        title: "Desire".to_string(),
        item_type: Some("album".to_string()),
        item_id: Some("7".to_string()),
    };
    harness.player.play(PlayRequest {
        source: Some(source.clone()),
        ..request(vec![1], false)
    });
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    let Some(PlayerEvent::TrackStarted(started)) = events.last() else {
        panic!("track.started ausente");
    };
    assert_eq!(started.quality_tier.as_deref(), Some("lossless"));
    assert_eq!(started.quality_label.as_deref(), Some("16-BIT 8KHZ"));

    let state = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(event, PlayerEvent::State(_))
    });
    assert!(state.iter().any(|event| matches!(
        event,
        PlayerEvent::State(state) if state.source == Some(source.clone())
    )));

    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.source, Some(source.clone()));
    assert_eq!(snapshot.quality_tier.as_deref(), Some("lossless"));
    assert_eq!(snapshot.quality_label.as_deref(), Some("16-BIT 8KHZ"));
    assert_eq!(snapshot.volume_forced, Some(false));
    assert_eq!(harness.player.queue().source, Some(source));
}

#[test]
fn served_quality_from_source_drives_tier_and_codec_label() {
    let resolver = Arc::new(ServedResolver {
        decoded: tone(1, 44_100 * 30, 44_100),
        served: Some("HIGH".to_string()),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(PlayRequest {
        quality: Some("HI_RES_LOSSLESS".to_string()),
        ..request(vec![1], false)
    });
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    let Some(PlayerEvent::TrackStarted(started)) = events.last() else {
        panic!("track.started ausente");
    };
    assert_eq!(started.quality_tier.as_deref(), Some("lossy"));
    assert_eq!(started.quality_label.as_deref(), Some("AAC 320 kbps"));

    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.quality_tier.as_deref(), Some("lossy"));
    assert_eq!(snapshot.quality_label.as_deref(), Some("AAC 320 kbps"));
}

#[test]
fn missing_served_quality_keeps_request_and_format_tier() {
    let resolver = Arc::new(ServedResolver {
        decoded: tone(1, 44_100 * 30, 44_100),
        served: None,
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(PlayRequest {
        quality: Some("HI_RES_LOSSLESS".to_string()),
        ..request(vec![1], false)
    });
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    let Some(PlayerEvent::TrackStarted(started)) = events.last() else {
        panic!("track.started ausente");
    };
    assert_eq!(started.quality_tier.as_deref(), Some("lossless"));
    assert_eq!(started.quality_label.as_deref(), Some("16-BIT 44.1KHZ"));
}

#[test]
fn quality_set_reloads_the_current_track_at_the_same_position() {
    let qualities = Arc::new(Mutex::new(Vec::new()));
    let resolver = Arc::new(QualityResolver {
        decoded: tone(1, 44_100 * 4, 44_100),
        qualities: qualities.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::TrackStarted(started)
                if started.track_id == 1 && started.format.sample_rate == 44_100
        )
    });
    harness.player.seek(0.3);
    std::thread::sleep(Duration::from_millis(50));

    harness.player.set_quality("HI_RES_LOSSLESS");
    let events = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::TrackStarted(started)
                if started.track_id == 1 && started.format.sample_rate == 192_000
        )
    });
    let Some(PlayerEvent::TrackStarted(started)) = events.last() else {
        panic!("track.started ausente");
    };
    assert_eq!(started.index, 0);
    assert_eq!(started.quality_tier.as_deref(), Some("hi_res"));

    std::thread::sleep(Duration::from_millis(60));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.format.sample_rate, 192_000);
    assert_eq!(snapshot.quality_tier.as_deref(), Some("hi_res"));
    assert!(snapshot.position_ms >= 300);

    let qualities = qualities.lock().unwrap();
    assert!(qualities.iter().any(|quality| quality == "LOSSLESS"));
    assert!(qualities.iter().any(|quality| quality == "HI_RES_LOSSLESS"));
}

#[test]
fn quality_set_failure_keeps_the_previous_stream() {
    let resolver = Arc::new(FailingQualityResolver {
        decoded: tone(1, 44_100 * 4, 44_100),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.set_quality("HI_RES_LOSSLESS");
    collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(event, PlayerEvent::Error(_))
    });
    std::thread::sleep(Duration::from_millis(60));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.status, playback_states::PLAYING);
    assert_eq!(snapshot.format.sample_rate, 44_100);
    assert_eq!(snapshot.quality_tier.as_deref(), Some("lossless"));
}

#[test]
fn queue_set_replaces_and_clears_source() {
    let mut harness = harness(vec![(1, tone(1, RATE as usize * 30, RATE), 0)], false);
    let album = talune_protocol::payloads::QueueSource {
        kind: "album".to_string(),
        title: "Desire".to_string(),
        item_type: Some("album".to_string()),
        item_id: Some("7".to_string()),
    };
    harness.player.play(PlayRequest {
        source: Some(album.clone()),
        ..request(vec![1], false)
    });
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );

    let search = talune_protocol::payloads::QueueSource {
        kind: "search".to_string(),
        title: "Busca".to_string(),
        item_type: None,
        item_id: None,
    };
    harness.player.set_queue(vec![1], 0, Some(search.clone()));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(harness.player.queue().source, Some(search.clone()));
    assert_eq!(harness.player.snapshot().source, Some(search));

    harness.player.set_queue(vec![1], 0, None);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(harness.player.queue().source, None);
    assert_eq!(harness.player.snapshot().source, None);
}

#[test]
fn set_queue_with_the_same_track_keeps_the_position() {
    let mut harness = harness(
        vec![
            (1, tone(1, RATE as usize * 30, RATE), 0),
            (2, tone(2, RATE as usize * 30, RATE), 0),
            (3, tone(3, RATE as usize * 30, RATE), 0),
        ],
        false,
    );
    harness.player.play(request(vec![1, 2, 3], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.seek(0.5);
    std::thread::sleep(Duration::from_millis(50));
    let before = harness.player.snapshot();
    assert_eq!(before.track_id, Some(1));
    assert!(before.position_ms >= 400, "{before:?}");

    harness.player.set_queue(vec![3, 2, 1], 2, None);
    let view = harness.player.queue();
    assert_eq!(view.tracks, vec![3, 2, 1]);
    assert_eq!(view.index, 2);

    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        if let Ok(event) = harness.events.try_recv() {
            assert!(
                !matches!(event, PlayerEvent::TrackStarted(_)),
                "troca de ordem reiniciou a faixa: {event:?}"
            );
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let after = harness.player.snapshot();
    assert_eq!(after.track_id, Some(1));
    assert!(
        after.position_ms >= before.position_ms,
        "{after:?} {before:?}"
    );
}

#[test]
fn queue_view_reflects_changes_after_state_and_position_events() {
    let mut harness = harness(
        vec![
            (1, tone(1, RATE as usize * 30, RATE), 0),
            (2, tone(2, RATE as usize * 30, RATE), 0),
        ],
        false,
    );
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(event, PlayerEvent::Position(_))
    });
    let queue = harness.player.queue();
    assert_eq!(queue.tracks, vec![1, 2]);
    assert_eq!(queue.index, 0);
    assert_eq!(harness.player.snapshot().index, 0);

    harness.player.append(vec![2]);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::QueueChanged(changed) if changed.length == 3),
    );
    let queue = harness.player.queue();
    assert_eq!(queue.tracks, vec![1, 2, 2]);
    assert_eq!(queue.index, 0);
    assert_eq!(harness.player.snapshot().index, 0);

    harness.player.next();
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::QueueChanged(changed) if changed.index == 1),
    );
    assert_eq!(harness.player.queue().index, 1);
    assert_eq!(harness.player.snapshot().index, 1);

    harness.player.set_queue(Vec::new(), 0, None);
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    assert!(harness.player.queue().tracks.is_empty());
    assert_eq!(harness.player.snapshot().index, 0);
}

#[test]
fn forced_volume_locks_shared_output_at_full_scale() {
    let harness = harness(vec![(1, tone(1, 800, RATE), 0)], false);
    harness.player.set_volume(0.5, true);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(true));
    assert!((snapshot.volume - 1.0).abs() < f32::EPSILON);

    harness.player.set_volume(0.3, true);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(true));
    assert!((snapshot.volume - 1.0).abs() < f32::EPSILON);

    harness.player.set_volume(0.5, false);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(false));
    assert!((snapshot.volume - 0.5).abs() < f32::EPSILON);
}

#[test]
fn exclusive_keeps_full_scale_without_force() {
    let harness = harness(vec![(1, tone(1, 800, RATE), 0)], false);
    harness.player.set_volume(0.5, false);
    harness.player.set_exclusive(true);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(false));
    assert!((snapshot.volume - 1.0).abs() < f32::EPSILON);

    harness.player.set_volume(0.5, false);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(false));
    assert!((snapshot.volume - 1.0).abs() < f32::EPSILON);
}

#[test]
fn forced_volume_survives_exclusive_mode() {
    let harness = harness(vec![(1, tone(1, 800, RATE), 0)], false);
    harness.player.set_volume(0.5, true);
    harness.player.set_exclusive(true);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(true));
    assert!((snapshot.volume - 1.0).abs() < f32::EPSILON);

    harness.player.set_volume(0.5, false);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(false));
    assert!((snapshot.volume - 1.0).abs() < f32::EPSILON);
}

#[test]
fn shared_output_applies_the_requested_volume() {
    let harness = harness(vec![(1, tone(1, 800, RATE), 0)], false);
    harness.player.set_volume(0.5, false);
    std::thread::sleep(Duration::from_millis(50));
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.volume_forced, Some(false));
    assert!((snapshot.volume - 0.5).abs() < f32::EPSILON);
}

const DEEP_RING_FRAMES: u64 = RATE as u64 * 2;
const SHARED_LEAD_FRAMES: u64 = RATE as u64 * 150 / 1000;
const AUDIBLE_DEADLINE: Duration = Duration::from_millis(600);
const FULL_SCALE_SAMPLE: i16 = 10_000;

fn deep_ring_harness() -> Harness {
    let harness = harness(
        vec![(1, tone(FULL_SCALE_SAMPLE, RATE as usize * 10, RATE), 0)],
        false,
    );
    harness.state.lock().unwrap().capacity_frames = Some(DEEP_RING_FRAMES);
    harness
}

fn heard_frames(harness: &Harness) -> u64 {
    let heard = harness.state.lock().unwrap().heard_frames.clone();
    heard.load(Ordering::SeqCst)
}

fn heard_sample(harness: &Harness) -> Option<i16> {
    let heard = heard_frames(harness) as usize;
    let state = harness.state.lock().unwrap();
    let stream = state.streams.first()?;
    let bytes = stream.get(heard * 2..heard * 2 + 2)?;
    Some(i16::from_le_bytes([bytes[0], bytes[1]]))
}

fn wait_until(timeout: Duration, condition: impl Fn() -> bool) -> Option<Duration> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if condition() {
            return Some(started.elapsed());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}

#[test]
fn shared_output_keeps_the_unheard_lead_short_on_a_deep_ring() {
    let harness = deep_ring_harness();
    harness.player.play(request(vec![1], false));
    std::thread::sleep(Duration::from_millis(400));
    let peak = harness.state.lock().unwrap().peak_lead_frames;
    assert!(peak > 0, "nada foi escrito");
    assert!(
        peak <= SHARED_LEAD_FRAMES,
        "avanço de {peak} frames passa de {SHARED_LEAD_FRAMES}"
    );
}

#[test]
fn exclusive_output_keeps_filling_its_buffer() {
    let harness = deep_ring_harness();
    harness.player.play(request(vec![1], true));
    std::thread::sleep(Duration::from_millis(400));
    let peak = harness.state.lock().unwrap().peak_lead_frames;
    assert!(
        peak > SHARED_LEAD_FRAMES * 2,
        "exclusivo foi limitado a {peak} frames"
    );
}

#[test]
fn volume_change_is_heard_within_the_lead_on_a_deep_ring() {
    let harness = deep_ring_harness();
    harness.player.play(request(vec![1], false));
    assert!(
        wait_until(Duration::from_secs(2), || heard_frames(&harness) > 800).is_some(),
        "a faixa não começou a tocar"
    );
    assert_eq!(heard_sample(&harness), Some(FULL_SCALE_SAMPLE));

    harness.player.set_volume(0.5, false);

    let elapsed = wait_until(Duration::from_secs(3), || {
        heard_sample(&harness) == Some(FULL_SCALE_SAMPLE / 2)
    });
    let elapsed = elapsed.expect("o volume novo nunca foi ouvido");
    assert!(
        elapsed < AUDIBLE_DEADLINE,
        "volume ouvido só após {elapsed:?}"
    );
}

#[test]
fn burst_of_volume_changes_ends_audible_at_the_last_value() {
    let harness = deep_ring_harness();
    harness.player.play(request(vec![1], false));
    assert!(
        wait_until(Duration::from_secs(2), || heard_frames(&harness) > 800).is_some(),
        "a faixa não começou a tocar"
    );

    let mut last = None;
    for step in 1..=40 {
        last = Some(harness.player.set_volume(step as f32 / 100.0, false));
    }

    let snapshot = last.expect("rajada vazia");
    assert!((snapshot.volume - 0.4).abs() < f32::EPSILON);
    assert!((harness.player.snapshot().volume - 0.4).abs() < f32::EPSILON);
    let target = (f32::from(FULL_SCALE_SAMPLE) * 0.4) as i16;
    let elapsed = wait_until(Duration::from_secs(3), || {
        heard_sample(&harness).is_some_and(|sample| (sample - target).abs() <= 1)
    });
    let elapsed = elapsed.expect("o último valor da rajada nunca foi ouvido");
    assert!(
        elapsed < AUDIBLE_DEADLINE,
        "último valor ouvido só após {elapsed:?}"
    );
}

struct FixedMeta;

impl TrackMetadata for FixedMeta {
    fn lookup(&self, track_id: i64) -> Option<TrackMeta> {
        if track_id != 1 {
            return None;
        }
        Some(TrackMeta {
            title: Some("Faixa".to_string()),
            artist: Some("Artista".to_string()),
            album: Some("Álbum".to_string()),
            image_id: Some("https://images.example/aa".to_string()),
            duration_ms: Some(1_000),
            isrc: None,
            explicit: None,
            artist_id: None,
        })
    }
}

fn wait_snapshot(
    player: &Player,
    timeout: Duration,
    ready: impl Fn(&talune_protocol::payloads::StatusSnapshot) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = player.snapshot();
        if ready(&snapshot) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "snapshot não convergiu: {snapshot:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn repeat_change_emits_playback_state_and_updates_snapshot() {
    let mut harness = harness(vec![], false);
    harness.player.set_repeat(Repeat::All);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.repeat.as_deref() == Some("All")),
    );
    assert_eq!(harness.player.snapshot().repeat, "All");
    harness.player.set_repeat(Repeat::All);
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.repeat.as_deref() == Some("All")),
    );
}

#[test]
fn previous_above_3s_restarts_the_same_track_without_ending_it() {
    let source = SourceResolver::new(tone(1, RATE as usize * 20, RATE));
    let seeks = source.seeks.clone();
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.seek(4.0);
    wait_snapshot(&harness.player, Duration::from_secs(2), |snapshot| {
        snapshot.position_ms > 3_000
    });
    let _ = drain_events(&mut harness.events, Duration::from_millis(20));
    harness.player.previous();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let seen = seeks.lock().unwrap().clone();
        let restarted = seen
            .windows(2)
            .any(|pair| pair[0] >= 4 * u64::from(RATE) && pair[1] == 0);
        if restarted {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "seek de restart ausente: {seen:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let events = drain_events(&mut harness.events, Duration::from_millis(80));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PlayerEvent::TrackEnded(_))),
        "{events:?}"
    );
    assert_eq!(harness.player.snapshot().index, 0);
}

#[test]
fn previous_at_3s_goes_back_one_track() {
    let mut harness = harness(
        vec![
            (1, tone(1, RATE as usize * 10, RATE), 0),
            (2, tone(2, RATE as usize * 10, RATE), 0),
        ],
        false,
    );
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.next();
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 2),
    );
    harness.player.pause();
    wait_snapshot(&harness.player, Duration::from_secs(2), |snapshot| {
        snapshot.status == playback_states::PAUSED
    });
    harness.player.seek(3.0);
    wait_snapshot(&harness.player, Duration::from_secs(2), |snapshot| {
        snapshot.position_ms == 3_000 && snapshot.index == 1
    });
    let _ = drain_events(&mut harness.events, Duration::from_millis(20));
    harness.player.previous();
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    let ended = events.iter().find_map(|event| match event {
        PlayerEvent::TrackEnded(ended) => Some(ended),
        _ => None,
    });
    let ended = ended.expect("track.ended");
    assert!(!ended.completed);
    assert_eq!(harness.player.snapshot().index, 0);
}

#[test]
fn previous_on_the_first_track_seeks_zero() {
    let source = SourceResolver::new(tone(1, RATE as usize * 10, RATE));
    let seeks = source.seeks.clone();
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.pause();
    wait_snapshot(&harness.player, Duration::from_secs(2), |snapshot| {
        snapshot.status == playback_states::PAUSED
    });
    harness.player.seek(1.0);
    wait_snapshot(&harness.player, Duration::from_secs(2), |snapshot| {
        snapshot.position_ms == 1_000
    });
    harness.player.previous();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let seen = seeks.lock().unwrap().clone();
        if seen.last() == Some(&0) && seen.iter().any(|frame| *frame == u64::from(RATE)) {
            break;
        }
        assert!(Instant::now() < deadline, "seek 0 ausente: {seen:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(harness.player.snapshot().index, 0);
}

#[test]
fn manual_next_with_repeat_one_advances() {
    let mut harness = harness(
        vec![
            (1, tone(1, RATE as usize * 10, RATE), 0),
            (2, tone(2, RATE as usize * 10, RATE), 0),
        ],
        false,
    );
    harness.player.set_repeat(Repeat::One);
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.next();
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 2),
    );
    assert_eq!(harness.player.snapshot().index, 1);
}

#[test]
fn unknown_duration_publishes_zero() {
    let mut source = SourceResolver::new(tone(1, RATE as usize * 8, RATE));
    source.unknown_total = true;
    let mut harness = harness_resolver(Arc::new(source), false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    wait_snapshot(&harness.player, Duration::from_secs(2), |snapshot| {
        snapshot.position_ms > 0 && snapshot.duration_ms == 0
    });
}

#[test]
fn natural_queue_end_keeps_the_final_position() {
    let mut harness = harness(vec![(1, tone(1, 400, RATE), 0)], false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackEnded(ended) if ended.completed),
    );
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.status, playback_states::STOPPED);
    assert_eq!(snapshot.duration_ms, 50);
    assert!(snapshot.position_ms > 0, "{snapshot:?}");
}

#[test]
fn position_is_silent_while_buffering_and_emitted_when_it_clears() {
    let buffering = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(StallingResolver {
        decoded: tone(1, RATE as usize * 10, RATE),
        buffering: buffering.clone(),
    });
    let mut harness = harness_resolver(resolver, false);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.status == playback_states::PLAYING),
    );
    let _ = drain_events(&mut harness.events, Duration::from_millis(20));
    buffering.store(true, Ordering::SeqCst);
    wait_buffering(&harness.player, Some(true), Duration::from_secs(2));
    let _ = drain_events(&mut harness.events, Duration::from_millis(20));
    let held = drain_events(&mut harness.events, Duration::from_millis(1_200));
    assert!(
        !held
            .iter()
            .any(|event| matches!(event, PlayerEvent::Position(_))),
        "{held:?}"
    );
    buffering.store(false, Ordering::SeqCst);
    let cleared = collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(event, PlayerEvent::Position(_))
    });
    assert!(cleared.iter().any(|event| {
        matches!(event, PlayerEvent::State(state) if state.buffering == Some(false))
    }));
}

#[test]
fn missing_negotiated_format_hides_output_and_clears_bit_perfect() {
    let mut harness = harness(vec![(1, tone(1, RATE as usize * 30, RATE), 0)], false);
    harness.player.play(request(vec![1], true));
    collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::TrackStarted(started)
                if started.track_id == 1
                    && !started.bit_perfect
                    && started.output.is_none()
                    && started.converted.is_none()
        )
    });
    let snapshot = harness.player.snapshot();
    assert!(!snapshot.bit_perfect);
    assert!(snapshot.output.is_none());
    assert!(snapshot.converted.is_none());
}

#[test]
fn negotiated_format_sets_bit_perfect_only_when_exclusive_and_equal() {
    let mut harness = harness(vec![(1, tone(1, RATE as usize * 8, RATE), 0)], false);
    harness.state.lock().unwrap().negotiated = Some(NegotiatedFormat {
        sample_rate: RATE,
        channels: 1,
        bits: 16,
        valid_bits: 16,
    });
    harness.player.play(request(vec![1], true));
    collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::TrackStarted(started)
                if started.bit_perfect && started.converted == Some(false)
        )
    });
    wait_snapshot(&harness.player, Duration::from_secs(2), |snapshot| {
        snapshot.bit_perfect && snapshot.converted == Some(false)
    });
    let snapshot = harness.player.snapshot();
    assert_eq!(
        snapshot.output.as_ref().map(|format| format.sample_rate),
        Some(RATE)
    );
}

#[test]
fn shared_output_is_never_bit_perfect_even_when_formats_match() {
    let mut harness = harness(vec![(1, tone(1, RATE as usize * 30, RATE), 0)], false);
    harness.state.lock().unwrap().negotiated = Some(NegotiatedFormat {
        sample_rate: RATE,
        channels: 1,
        bits: 16,
        valid_bits: 16,
    });
    harness.player.play(request(vec![1], false));
    collect_until(&mut harness.events, Duration::from_secs(2), |event| {
        matches!(
            event,
            PlayerEvent::TrackStarted(started)
                if !started.bit_perfect && started.converted == Some(false)
        )
    });
}

#[test]
fn track_started_omits_url_image_id_and_keeps_optional_meta() {
    let mut harness = harness(vec![(1, tone(1, 800, RATE), 0)], false);
    harness.player.set_track_metadata(Arc::new(FixedMeta));
    harness.player.play(request(vec![1], false));
    let events = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    let PlayerEvent::TrackStarted(started) = events.last().expect("evento") else {
        panic!("track.started ausente");
    };
    assert_eq!(started.title.as_deref(), Some("Faixa"));
    assert_eq!(started.artist.as_deref(), Some("Artista"));
    assert_eq!(started.album.as_deref(), Some("Álbum"));
    assert_eq!(started.image_id, None);
    assert_eq!(started.duration_ms, Some(1_000));
}

#[test]
fn mute_toggles_and_preserves_volume() {
    let mut harness = harness(vec![(1, tone(1, 44_100 * 2, 44_100), 0)], false);
    harness.player.play(request(vec![1], false));
    harness.player.set_volume(0.7, false);
    std::thread::sleep(Duration::from_millis(50));
    assert!((harness.player.snapshot().volume - 0.7).abs() < f32::EPSILON);
    assert_eq!(harness.player.snapshot().muted, Some(false));

    let snap = harness.player.set_mute(true);
    assert_eq!(snap.muted, Some(true));
    assert!((snap.volume - 0.7).abs() < f32::EPSILON);
    assert_eq!(harness.player.snapshot().muted, Some(true));
    assert!((harness.player.snapshot().volume - 0.7).abs() < f32::EPSILON);

    let event = collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::State(state) if state.muted == Some(true)),
    );
    assert!(!event.is_empty());

    let snap2 = harness.player.set_volume(0.5, false);
    assert_eq!(snap2.muted, Some(true));
    assert!((snap2.volume - 0.5).abs() < f32::EPSILON);
    assert_eq!(harness.player.snapshot().muted, Some(true));

    let snap3 = harness.player.set_mute(false);
    assert_eq!(snap3.muted, Some(false));
    assert!((snap3.volume - 0.5).abs() < f32::EPSILON);
    assert_eq!(harness.player.snapshot().muted, Some(false));
}

#[test]
fn mute_in_exclusive_mode_silences_without_error() {
    let harness = harness(vec![(1, tone(1, 44_100 * 2, 44_100), 0)], false);
    harness.player.set_exclusive(true);
    harness.player.play(request(vec![1], true));
    std::thread::sleep(Duration::from_millis(50));
    let snap = harness.player.snapshot();
    assert_eq!(snap.volume_locked, Some(true));
    assert_eq!(snap.volume_lock_reason.as_deref(), Some("exclusive"));

    let snap_mute = harness.player.set_mute(true);
    assert_eq!(snap_mute.muted, Some(true));
    assert_eq!(snap_mute.volume_locked, Some(true));

    let snap_unmute = harness.player.set_mute(false);
    assert_eq!(snap_unmute.muted, Some(false));
}

#[test]
fn volume_set_immediately_reflects_in_snapshot() {
    let harness = harness(vec![(1, tone(1, 800, RATE), 0)], false);
    let snap = harness.player.set_volume(0.42, false);
    assert!((snap.volume - 0.42).abs() < f32::EPSILON);
    let current = harness.player.snapshot();
    assert!((current.volume - 0.42).abs() < f32::EPSILON);
}

#[test]
fn repeat_all_loops_to_start_at_end_of_queue() {
    let mut harness = harness(
        vec![(1, tone(1, 10, RATE), 0), (2, tone(2, 10, RATE), 0)],
        false,
    );
    harness.player.set_repeat(Repeat::All);
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 2),
    );
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.stop();
}

#[test]
fn repeat_all_with_shuffle_loops_in_shuffled_order() {
    let mut harness = harness(
        vec![(1, tone(1, 400, RATE), 0), (2, tone(2, 400, RATE), 0)],
        false,
    );
    harness.player.set_repeat(Repeat::All);
    harness.player.play(request(vec![1, 2], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.set_shuffle(42);
    std::thread::sleep(Duration::from_millis(50));
    let tracks = harness.player.queue().tracks;
    assert_eq!(tracks.len(), 2);
    let second_track = tracks[1];
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == second_track),
    );
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 1),
    );
    harness.player.stop();
}

#[test]
fn repeat_off_stops_at_end() {
    let mut harness = harness(vec![(1, tone(1, 400, RATE), 0)], false);
    harness.player.set_repeat(Repeat::Off);
    harness.player.play(request(vec![1], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(2),
        |event| matches!(event, PlayerEvent::TrackEnded(ended) if ended.completed),
    );
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    assert_eq!(harness.player.snapshot().status, playback_states::STOPPED);
}

#[test]
fn restore_reports_a_paused_track_without_opening_output() {
    let harness = harness(vec![(1, tone(1, 800, RATE), 0)], false);
    let source = talune_protocol::payloads::QueueSource {
        kind: "album".to_string(),
        title: "Álbum".to_string(),
        item_type: Some("album".to_string()),
        item_id: Some("10".to_string()),
    };
    harness
        .player
        .restore(vec![1, 2], 1, Some(source), 41_200, 200_000, Repeat::All);
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.status, playback_states::PAUSED);
    assert_eq!(snapshot.track_id, Some(2));
    assert_eq!(snapshot.index, 1);
    assert_eq!(snapshot.position_ms, 41_200);
    assert_eq!(snapshot.duration_ms, 200_000);
    assert_eq!(snapshot.repeat, "All");
    assert_eq!(snapshot.source.unwrap().item_id.as_deref(), Some("10"));
    assert!(harness.state.lock().unwrap().opens.is_empty());
    let queue = harness.player.queue();
    assert_eq!(queue.tracks, vec![1, 2]);
    assert_eq!(queue.index, 1);
}

#[test]
fn resume_after_restore_starts_at_the_saved_position() {
    let harness = harness(vec![(1, tone(1, 8_000, RATE), 0)], false);
    harness
        .player
        .restore(vec![1], 0, None, 400, 1_000, Repeat::Off);
    harness.player.resume();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if harness.player.snapshot().position_ms >= 400 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let snapshot = harness.player.snapshot();
    assert_eq!(snapshot.status, playback_states::PLAYING);
    assert_eq!(snapshot.track_id, Some(1));
    assert!(snapshot.position_ms >= 400, "{snapshot:?}");
    assert!(snapshot.position_ms < 1_000, "{snapshot:?}");
    harness.player.stop();
}

#[test]
fn seek_before_play_moves_the_restored_position() {
    let harness = harness(Vec::new(), false);
    harness
        .player
        .restore(vec![1], 0, None, 0, 1_000, Repeat::Off);
    harness.player.seek(0.5);
    assert_eq!(harness.player.snapshot().position_ms, 500);
}

fn samples(bytes: &[u8]) -> Vec<i16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| i16::from_le_bytes(*chunk))
        .collect()
}

#[test]
fn crossfade_overlaps_next_over_outgoing_tail() {
    let first = tone(8_000, 8_000, RATE);
    let second = tone(-8_000, 8_000, RATE);
    let mut harness = harness(vec![(1, first.clone(), 0), (2, second.clone(), 0)], false);
    harness.player.set_volume(0.5, false);
    harness.player.set_crossfade_ms(12_000);
    assert_eq!(harness.player.crossfade_ms(), 12_000);
    while harness.events.try_recv().is_ok() {}
    harness.player.play(request(vec![1, 2], false));
    let events = collect_until(&mut harness.events, Duration::from_secs(8), stopped);

    let delay = Limiter::delay_frames(f64::from(RATE));
    let state = harness.state.lock().unwrap();
    let out = samples(&state.streams[0]);
    // Até o engate a saída é a faixa 1 pura em 0.5; o primeiro desvio é o
    // silêncio do look-ahead, que marca o engate.
    let engaged = out
        .iter()
        .position(|sample| *sample != 4_000)
        .expect("engate");
    assert!(engaged < 8_000, "o engate vem antes do fim: {engaged}");
    assert_eq!(
        out.len(),
        engaged + 8_000 + delay,
        "saída = pré-engate + faixa 2 + cauda do limiter"
    );
    assert!(
        out[engaged..engaged + delay]
            .iter()
            .all(|sample| *sample == 0),
        "look-ahead começa em silêncio"
    );
    let dip = out[3_500..7_900]
        .iter()
        .map(|sample| sample.abs())
        .min()
        .unwrap_or(i16::MAX);
    assert!(
        dip < 300,
        "a sobreposição mistura as duas fontes (cruza o zero): {dip}"
    );
    assert!(
        out[out.len() - delay..]
            .iter()
            .all(|sample| (-4010..=-3900).contains(sample)),
        "cauda drenada é a faixa nova em 0.5"
    );

    let mut sequence = Vec::new();
    for event in &events {
        match event {
            PlayerEvent::TrackStarted(started) => sequence.push(('S', started.track_id, true)),
            PlayerEvent::TrackEnded(ended) => sequence.push(('E', ended.track_id, ended.completed)),
            _ => {}
        }
    }
    assert_eq!(
        sequence,
        vec![
            ('S', 1, true),
            ('E', 1, true),
            ('S', 2, true),
            ('E', 2, true)
        ],
        "{events:?}"
    );
}

#[test]
fn manual_skip_drops_outgoing() {
    let mut harness = harness(
        vec![
            (1, tone(8_000, 8_000, RATE), 0),
            (2, tone(-8_000, 8_000, RATE), 0),
            (3, tone(16_000, 8_000, RATE), 0),
        ],
        false,
    );
    harness.player.set_volume(0.5, false);
    harness.player.set_crossfade_ms(12_000);
    while harness.events.try_recv().is_ok() {}
    harness.player.play(request(vec![1, 2, 3], false));
    collect_until(
        &mut harness.events,
        Duration::from_secs(8),
        |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == 2),
    );
    harness.player.next();
    collect_until(&mut harness.events, Duration::from_secs(8), stopped);

    let state = harness.state.lock().unwrap();
    assert_eq!(state.streams.len(), 2);
    let fresh = samples(&state.streams[1]);
    assert_eq!(fresh.len(), 8_000);
    assert!(
        fresh.iter().all(|sample| *sample == 8_000),
        "após o skip a faixa nova toca limpa, sem a antiga por baixo"
    );
}

#[test]
fn bit_perfect_crossfade_stays_gapless_and_untouched() {
    let first = tone(8_000, 4_000, RATE);
    let second = tone(-8_000, 4_000, RATE);
    let mut harness = harness(vec![(1, first.clone(), 0), (2, second.clone(), 0)], false);
    harness.state.lock().unwrap().negotiated = Some(NegotiatedFormat {
        sample_rate: RATE,
        channels: 1,
        bits: 16,
        valid_bits: 16,
    });
    harness.player.set_crossfade_ms(12_000);
    while harness.events.try_recv().is_ok() {}
    harness.player.play(request(vec![1, 2], true));
    collect_until(&mut harness.events, Duration::from_secs(3), |event| {
        matches!(
            event,
            PlayerEvent::TrackStarted(started) if started.bit_perfect
        )
    });
    collect_until(&mut harness.events, Duration::from_secs(10), stopped);

    let state = harness.state.lock().unwrap();
    assert_eq!(state.opens.len(), 1, "gapless sem reabrir");
    let mut expected = first.pcm.clone();
    expected.extend_from_slice(&second.pcm);
    assert_eq!(state.streams[0], expected);
}

struct PolicyMeta {
    metas: HashMap<i64, TrackMeta>,
}

impl PolicyMeta {
    fn track(id: i64, artist: &str, explicit: bool, artist_id: Option<&str>) -> (i64, TrackMeta) {
        (
            id,
            TrackMeta {
                title: Some(format!("Faixa {id}")),
                artist: Some(artist.to_string()),
                album: None,
                image_id: None,
                duration_ms: Some(200_000),
                isrc: None,
                explicit: Some(explicit),
                artist_id: artist_id.map(str::to_string),
            },
        )
    }
}

impl TrackMetadata for PolicyMeta {
    fn lookup(&self, track_id: i64) -> Option<TrackMeta> {
        self.metas.get(&track_id).cloned()
    }
}

fn policy_harness(tracks: Vec<(i64, TrackMeta)>) -> Harness {
    let tones: Vec<(i64, Decoded, u64)> = tracks
        .iter()
        .map(|(id, _)| (*id, tone(*id as i16, 400, RATE), 0))
        .collect();
    let metas: HashMap<i64, TrackMeta> = tracks.into_iter().collect();
    let harness = harness(tones, false);
    harness
        .player
        .set_track_metadata(Arc::new(PolicyMeta { metas }));
    harness
}

fn started(id: i64) -> impl Fn(&PlayerEvent) -> bool {
    move |event| matches!(event, PlayerEvent::TrackStarted(started) if started.track_id == id)
}

#[test]
fn skip_occurrence_removes_only_the_current_copy() {
    let mut harness = policy_harness(vec![
        PolicyMeta::track(1, "A", false, None),
        PolicyMeta::track(2, "B", false, None),
    ]);
    harness.player.play(request(vec![1, 2, 1], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    harness.player.skip_occurrence();
    collect_until(&mut harness.events, Duration::from_secs(2), started(2));
    let queue = harness.player.queue();
    assert_eq!(queue.tracks, vec![2, 1]);
    assert_eq!(queue.index, 0);
    harness.player.stop();
}

#[test]
fn skip_occurrence_on_the_last_track_stops_with_an_empty_queue() {
    let mut harness = policy_harness(vec![PolicyMeta::track(1, "A", false, None)]);
    harness.player.play(request(vec![1], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    harness.player.skip_occurrence();
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    assert!(harness.player.queue().tracks.is_empty());
}

#[test]
fn next_skips_a_blocked_artist() {
    let mut harness = policy_harness(vec![
        PolicyMeta::track(1, "A", false, None),
        PolicyMeta::track(2, "Blocked", false, None),
        PolicyMeta::track(3, "C", false, None),
    ]);
    harness.player.block_artist("blocked".to_string());
    harness.player.play(request(vec![1, 2, 3], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    harness.player.next();
    collect_until(&mut harness.events, Duration::from_secs(2), started(3));
    assert_eq!(harness.player.queue().index, 2);
    harness.player.stop();
}

#[test]
fn next_skips_a_blocked_artist_id() {
    let mut harness = policy_harness(vec![
        PolicyMeta::track(1, "A", false, None),
        PolicyMeta::track(2, "B", false, Some("9")),
        PolicyMeta::track(3, "C", false, None),
    ]);
    harness.player.block_artist("9".to_string());
    harness.player.play(request(vec![1, 2, 3], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    harness.player.next();
    collect_until(&mut harness.events, Duration::from_secs(2), started(3));
    harness.player.stop();
}

#[test]
fn unblock_makes_the_track_playable_again() {
    let mut harness = policy_harness(vec![
        PolicyMeta::track(1, "A", false, None),
        PolicyMeta::track(2, "Blocked", false, None),
        PolicyMeta::track(3, "C", false, None),
    ]);
    harness.player.block_artist("Blocked".to_string());
    harness.player.play(request(vec![1, 2, 3], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    harness.player.next();
    collect_until(&mut harness.events, Duration::from_secs(2), started(3));
    harness.player.unblock_artist("blocked".to_string());
    harness.player.jump(0);
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    harness.player.next();
    collect_until(&mut harness.events, Duration::from_secs(2), started(2));
    harness.player.stop();
}

#[test]
fn named_play_ignores_the_artist_block() {
    let mut harness = policy_harness(vec![
        PolicyMeta::track(1, "Blocked", false, None),
        PolicyMeta::track(2, "B", false, None),
    ]);
    harness.player.block_artist("blocked".to_string());
    let mut play = request(vec![1, 2], false);
    play.index = 0;
    harness.player.play(play);
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    harness.player.stop();
}

#[test]
fn next_skips_explicit_when_disallowed_and_plays_when_allowed() {
    let mut harness = policy_harness(vec![
        PolicyMeta::track(1, "A", false, None),
        PolicyMeta::track(2, "B", true, None),
        PolicyMeta::track(3, "C", false, None),
    ]);
    harness.player.play(request(vec![1, 2, 3], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    // Padrão permite: a explícita toca.
    harness.player.next();
    collect_until(&mut harness.events, Duration::from_secs(2), started(2));
    harness.player.jump(0);
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    // Desligado: a explícita é pulada.
    harness.player.set_allow_explicit(false);
    harness.player.next();
    collect_until(&mut harness.events, Duration::from_secs(2), started(3));
    harness.player.stop();
}

#[test]
fn natural_end_skips_a_blocked_track() {
    let mut harness = harness(
        vec![(1, tone(1, 10, RATE), 0), (2, tone(2, 10, RATE), 0)],
        false,
    );
    harness.player.set_track_metadata(Arc::new(PolicyMeta {
        metas: HashMap::from([
            PolicyMeta::track(1, "A", false, None),
            PolicyMeta::track(2, "Blocked", false, None),
        ]),
    }));
    harness.player.block_artist("blocked".to_string());
    harness.player.play(request(vec![1, 2], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(1));
    // A 2 é bloqueada: o fim natural para em vez de tocá-la.
    collect_until(&mut harness.events, Duration::from_secs(2), stopped);
    assert_eq!(harness.player.snapshot().status, "Stopped");
}

#[test]
fn shuffle_tail_dedupes_recordings_with_metadata() {
    let mut harness = harness(
        vec![
            (1, tone(1, 400, RATE), 0),
            (2, tone(2, 400, RATE), 0),
            (3, tone(3, 400, RATE), 0),
        ],
        false,
    );
    harness.player.set_track_metadata(Arc::new(PolicyMeta {
        metas: HashMap::from([
            (
                1,
                TrackMeta {
                    title: Some("One".to_string()),
                    artist: Some("A".to_string()),
                    album: None,
                    image_id: None,
                    duration_ms: Some(200_000),
                    isrc: Some("X1".to_string()),
                    explicit: Some(false),
                    artist_id: None,
                },
            ),
            (
                2,
                TrackMeta {
                    title: Some("One".to_string()),
                    artist: Some("A".to_string()),
                    album: None,
                    image_id: None,
                    duration_ms: Some(200_000),
                    isrc: Some("X1".to_string()),
                    explicit: Some(false),
                    artist_id: None,
                },
            ),
            (
                3,
                TrackMeta {
                    title: Some("Other".to_string()),
                    artist: Some("A".to_string()),
                    album: None,
                    image_id: None,
                    duration_ms: Some(200_000),
                    isrc: Some("X2".to_string()),
                    explicit: Some(false),
                    artist_id: None,
                },
            ),
        ]),
    }));
    harness.player.play(request(vec![3, 1, 2], false));
    collect_until(&mut harness.events, Duration::from_secs(2), started(3));
    harness.player.set_shuffle(42);
    std::thread::sleep(Duration::from_millis(50));
    // Cauda [1, 2] tem o mesmo ISRC: uma ocorrência sai.
    assert_eq!(harness.player.queue().tracks.len(), 2);
    assert_eq!(harness.player.queue().tracks[0], 3);
    harness.player.stop();
}
