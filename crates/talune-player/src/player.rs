use crate::audio::{apply_volume, frame_bytes, AudioFormat};
use crate::event::PlayerEvent;
use crate::output::{Output, OutputError, OutputFactory, OutputMode};
use crate::quality::{resolved_label, resolved_tier};
use crate::resolver::Resolver;
use crate::source::{Pull, Source, SourceError, SourceHandle};
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use talune_protocol::payloads::{
    DeviceInfo, DeviceLost, DeviceRecovered, ErrorEvent, FallbackInfo, FinishedTrack,
    NegotiatedFormat, OutputFallback, PlaybackState, Position, QueueChanged, QueueSource,
    StatusSnapshot, TrackEnded, TrackStarted,
};
use talune_protocol::{error_codes, playback_states, repeat_modes};
use tokio::runtime::Handle;
use tokio::sync::broadcast;
use tokio::task::JoinHandle as TaskHandle;

const IDLE_WAIT: Duration = Duration::from_millis(20);
const STARVED_WAIT: Duration = Duration::from_millis(5);
const POSITION_INTERVAL: Duration = Duration::from_secs(1);
const OPEN_ATTEMPTS: usize = 3;
const OPEN_RETRY: Duration = Duration::from_millis(80);
const RECOVERY_ATTEMPTS: u32 = 5;
const RECOVERY_BACKOFF: Duration = Duration::from_millis(500);
const WRITE_CHUNK_FRAMES: usize = 4096;
const PRELOAD_REMAINING_SECONDS: f64 = 30.0;
const BUFFERING_DELAY: Duration = Duration::from_millis(250);
const EVENT_CAPACITY: usize = 256;
const PREVIOUS_RESTART_MS: u64 = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn as_str(self) -> &'static str {
        match self {
            Repeat::Off => repeat_modes::OFF,
            Repeat::All => repeat_modes::ALL,
            Repeat::One => repeat_modes::ONE,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            repeat_modes::OFF => Some(Self::Off),
            repeat_modes::ALL => Some(Self::All),
            repeat_modes::ONE => Some(Self::One),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackMeta {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub image_id: Option<String>,
    pub duration_ms: Option<u64>,
    /// ISRC da gravação (chave do dedupe; `None` usa título/artista ±2 s).
    pub isrc: Option<String>,
    /// Faixa marcada como explícita (`None` = desconhecido, toca).
    pub explicit: Option<bool>,
    /// Id do artista principal (chave do bloqueio por artista).
    pub artist_id: Option<String>,
}

pub trait TrackMetadata: Send + Sync {
    fn lookup(&self, track_id: i64) -> Option<TrackMeta>;
}

/// Normaliza chave de bloqueio (id ou nome): minúsculas, espaços colapsados.
fn normalize_block_key(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Stopped,
    Playing,
    Paused,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Stopped => playback_states::STOPPED,
            Status::Playing => playback_states::PLAYING,
            Status::Paused => playback_states::PAUSED,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayRequest {
    pub tracks: Vec<i64>,
    pub index: usize,
    pub quality: Option<String>,
    pub device: Option<String>,
    pub autoplay: bool,
    pub exclusive: bool,
    pub start_seconds: f64,
    pub max_seconds: Option<u64>,
    pub source: Option<QueueSource>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueView {
    pub tracks: Vec<i64>,
    pub index: usize,
    pub source: Option<QueueSource>,
}

enum Command {
    Play {
        request: PlayRequest,
        reply: Option<mpsc::Sender<()>>,
    },
    Pause(Option<mpsc::Sender<()>>),
    Resume(Option<mpsc::Sender<()>>),
    Stop(Option<mpsc::Sender<()>>),
    Seek {
        seconds: f64,
        reply: Option<mpsc::Sender<()>>,
    },
    Next(Option<mpsc::Sender<()>>),
    Previous(Option<mpsc::Sender<()>>),
    SkipOccurrence(Option<mpsc::Sender<()>>),
    Jump(usize),
    Append(Vec<i64>),
    SetQueue {
        tracks: Vec<i64>,
        index: usize,
        source: Option<QueueSource>,
        reply: Option<mpsc::Sender<()>>,
    },
    Restore {
        tracks: Vec<i64>,
        index: usize,
        source: Option<QueueSource>,
        position_ms: u64,
        duration_ms: u64,
        repeat: Repeat,
        reply: Option<mpsc::Sender<()>>,
    },
    SetRepeat {
        repeat: Repeat,
        reply: Option<mpsc::Sender<()>>,
    },
    SetShuffle {
        seed: u32,
        reply: Option<mpsc::Sender<()>>,
    },
    SetQuality {
        quality: String,
        reply: Option<mpsc::Sender<StatusSnapshot>>,
    },
    SetQualityPreference {
        quality: String,
        reply: Option<mpsc::Sender<StatusSnapshot>>,
    },
    SetMute {
        muted: bool,
        reply: Option<mpsc::Sender<StatusSnapshot>>,
    },
    SetVolume {
        volume: f32,
        force: bool,
        reply: Option<mpsc::Sender<StatusSnapshot>>,
    },
    SetDevice(Option<String>),
    SetExclusive(bool),
    SetEq(crate::eq::EqSettings),
    SetCrossfade {
        ms: u32,
        reply: Option<mpsc::Sender<StatusSnapshot>>,
    },
    GetCrossfade {
        reply: mpsc::Sender<u32>,
    },
    SetBufferMs(u32),
    SetTrackMetadata(Arc<dyn TrackMetadata>),
    SetBlockedArtists {
        artists: Vec<String>,
        reply: Option<mpsc::Sender<()>>,
    },
    BlockArtist {
        artist: String,
        reply: Option<mpsc::Sender<()>>,
    },
    UnblockArtist {
        artist: String,
        reply: Option<mpsc::Sender<()>>,
    },
    SetAllowExplicit {
        allowed: bool,
        reply: Option<mpsc::Sender<()>>,
    },
    Shutdown,
}

struct Shared {
    snapshot: Mutex<StatusSnapshot>,
    queue: Mutex<QueueView>,
    finished: Mutex<Vec<FinishedTrack>>,
}

type SharedFactory = Arc<Mutex<Box<dyn OutputFactory>>>;

pub struct Player {
    tx: Sender<Command>,
    shared: Arc<Shared>,
    events: broadcast::Sender<PlayerEvent>,
    factory: SharedFactory,
    join: Option<JoinHandle<()>>,
}

impl Player {
    pub fn new(
        factory: Box<dyn OutputFactory>,
        resolver: Arc<dyn Resolver>,
        runtime: Handle,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(empty_snapshot()),
            queue: Mutex::new(QueueView::default()),
            finished: Mutex::new(Vec::new()),
        });
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let factory: SharedFactory = Arc::new(Mutex::new(factory));
        let engine_factory = factory.clone();
        let engine_shared = shared.clone();
        let engine_events = events.clone();
        let join = std::thread::Builder::new()
            .name("talune-player".to_string())
            .spawn(move || {
                Engine::new(
                    engine_factory,
                    resolver,
                    runtime,
                    engine_shared,
                    engine_events,
                )
                .run(rx)
            })?;
        Ok(Self {
            tx,
            shared,
            events,
            factory,
            join: Some(join),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PlayerEvent> {
        self.events.subscribe()
    }

    pub fn play(&self, request: PlayRequest) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Play {
            request,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn pause(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Pause(Some(tx)));
        let _ = rx.recv();
    }

    pub fn resume(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Resume(Some(tx)));
        let _ = rx.recv();
    }

    pub fn stop(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Stop(Some(tx)));
        let _ = rx.recv();
    }

    pub fn seek(&self, seconds: f64) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Seek {
            seconds,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn next(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Next(Some(tx)));
        let _ = rx.recv();
    }

    pub fn previous(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Previous(Some(tx)));
        let _ = rx.recv();
    }

    /// Pula removendo só a ocorrência atual (outras cópias ficam).
    pub fn skip_occurrence(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SkipOccurrence(Some(tx)));
        let _ = rx.recv();
    }

    pub fn jump(&self, index: usize) {
        self.send(Command::Jump(index));
    }

    pub fn append(&self, tracks: Vec<i64>) {
        self.send(Command::Append(tracks));
    }

    pub fn set_queue(&self, tracks: Vec<i64>, index: usize, source: Option<QueueSource>) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetQueue {
            tracks,
            index,
            source,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn restore(
        &self,
        tracks: Vec<i64>,
        index: usize,
        source: Option<QueueSource>,
        position_ms: u64,
        duration_ms: u64,
        repeat: Repeat,
    ) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::Restore {
            tracks,
            index,
            source,
            position_ms,
            duration_ms,
            repeat,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn set_repeat(&self, repeat: Repeat) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetRepeat {
            repeat,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn set_track_metadata(&self, metadata: Arc<dyn TrackMetadata>) {
        self.send(Command::SetTrackMetadata(metadata));
    }

    /// Substitui o conjunto de artistas bloqueados (ids ou nomes).
    pub fn set_blocked_artists(&self, artists: Vec<String>) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetBlockedArtists {
            artists,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn block_artist(&self, artist: String) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::BlockArtist {
            artist,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn unblock_artist(&self, artist: String) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::UnblockArtist {
            artist,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    /// Com `false`, faixas explícitas são puladas na fila e no aleatório.
    pub fn set_allow_explicit(&self, allowed: bool) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetAllowExplicit {
            allowed,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn set_shuffle(&self, seed: u32) {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetShuffle {
            seed,
            reply: Some(tx),
        });
        let _ = rx.recv();
    }

    pub fn set_quality(&self, quality: impl Into<String>) -> StatusSnapshot {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetQuality {
            quality: quality.into(),
            reply: Some(tx),
        });
        rx.recv().unwrap_or_else(|_| self.snapshot())
    }

    pub fn set_quality_preference(&self, quality: impl Into<String>) -> StatusSnapshot {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetQualityPreference {
            quality: quality.into(),
            reply: Some(tx),
        });
        rx.recv().unwrap_or_else(|_| self.snapshot())
    }

    pub fn set_mute(&self, muted: bool) -> StatusSnapshot {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetMute {
            muted,
            reply: Some(tx),
        });
        rx.recv().unwrap_or_else(|_| self.snapshot())
    }

    pub fn set_volume(&self, volume: f32, force: bool) -> StatusSnapshot {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetVolume {
            volume: volume.clamp(0.0, 1.0),
            force,
            reply: Some(tx),
        });
        rx.recv().unwrap_or_else(|_| self.snapshot())
    }

    pub fn set_device(&self, device: Option<String>) {
        self.send(Command::SetDevice(device));
    }

    pub fn set_exclusive(&self, exclusive: bool) {
        self.send(Command::SetExclusive(exclusive));
    }

    pub fn set_eq(&self, settings: crate::eq::EqSettings) {
        self.send(Command::SetEq(settings));
    }

    pub fn set_crossfade_ms(&self, ms: u32) -> StatusSnapshot {
        let (tx, rx) = mpsc::channel();
        self.send(Command::SetCrossfade {
            ms,
            reply: Some(tx),
        });
        rx.recv().unwrap_or_else(|_| self.snapshot())
    }

    pub fn crossfade_ms(&self) -> u32 {
        let (tx, rx) = mpsc::channel();
        self.send(Command::GetCrossfade { reply: tx });
        rx.recv().unwrap_or(0)
    }

    pub fn set_buffer_ms(&self, ms: u32) {
        self.send(Command::SetBufferMs(ms));
    }

    pub fn snapshot(&self) -> StatusSnapshot {
        self.shared
            .snapshot
            .lock()
            .map(|snapshot| snapshot.clone())
            .unwrap_or_else(|_| empty_snapshot())
    }

    pub fn queue(&self) -> QueueView {
        self.shared
            .queue
            .lock()
            .map(|queue| queue.clone())
            .unwrap_or_default()
    }

    pub fn take_finished(&self) -> Vec<FinishedTrack> {
        self.shared
            .finished
            .lock()
            .map(|mut finished| std::mem::take(&mut *finished))
            .unwrap_or_default()
    }

    pub fn devices(&self) -> Result<Vec<DeviceInfo>, OutputError> {
        let factory = self
            .factory
            .lock()
            .map_err(|_| OutputError::Other("factory indisponível".to_string()))?;
        factory.devices()
    }

    fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn empty_snapshot() -> StatusSnapshot {
    StatusSnapshot {
        status: playback_states::STOPPED.to_string(),
        track_id: None,
        index: 0,
        position_ms: 0,
        duration_ms: 0,
        format: AudioFormat::default(),
        device: None,
        bit_perfect: false,
        autoplay: false,
        repeat: repeat_modes::OFF.to_string(),
        volume: 1.0,
        muted: Some(false),
        error: None,
        finished: Vec::new(),
        device_id: None,
        mode: None,
        fallback_reason: None,
        buffering: None,
        seq: None,
        source: None,
        quality_tier: None,
        quality_label: None,
        quality_requested: Some("LOSSLESS".to_string()),
        volume_locked: Some(false),
        volume_lock_reason: None,
        volume_forced: None,
        output: None,
        converted: None,
        fallback: None,
        saved: None,
    }
}

#[derive(Clone)]
struct Segment {
    index: usize,
    track_id: i64,
    source: SourceHandle,
    format: AudioFormat,
    total_frames: Option<u64>,
    start: u64,
    offset: usize,
    served_quality: Option<String>,
}

struct ReloadBackup {
    segment: Segment,
    position_seconds: f64,
    paused: bool,
}

#[derive(Clone)]
struct Loaded {
    index: usize,
    track_id: i64,
    source: SourceHandle,
    format: AudioFormat,
    total_frames: Option<u64>,
    served_quality: Option<String>,
}

enum NextSlot {
    Idle,
    Loading {
        index: usize,
        track_id: i64,
        task: TaskHandle<()>,
    },
    Ready(Loaded),
}

enum WriteOutcome {
    Wrote(usize),
    Pending,
    Ended,
    Failed(String),
}

enum LoadKind {
    Current { start_seconds: f64 },
    Next,
}

enum Loader {
    Track {
        generation: u64,
        kind: LoadKind,
        index: usize,
        track_id: i64,
        result: anyhow::Result<Box<dyn Source>>,
    },
    Radio {
        generation: u64,
        result: anyhow::Result<Vec<i64>>,
    },
}

struct Recovery {
    frame: usize,
    attempt: u32,
    at: Instant,
}

struct Engine {
    factory: SharedFactory,
    resolver: Arc<dyn Resolver>,
    runtime: Handle,
    shared: Arc<Shared>,
    events: broadcast::Sender<PlayerEvent>,
    loads_tx: Sender<Loader>,
    loads_rx: Receiver<Loader>,
    generation: u64,
    queue: Vec<i64>,
    index: usize,
    quality: String,
    source: Option<QueueSource>,
    device: Option<String>,
    exclusive: bool,
    autoplay: bool,
    radio_loading: bool,
    radio_exhausted: bool,
    skip_after_radio: bool,
    next_failed: bool,
    repeat: Repeat,
    volume: f32,
    volume_forced: bool,
    muted: bool,
    quality_requested: String,
    status: Status,
    output: Option<Box<dyn Output>>,
    segments: VecDeque<Segment>,
    enqueued: u64,
    write_frame: usize,
    loading_current: bool,
    next: NextSlot,
    paused_frame: Option<usize>,
    recovery: Option<Recovery>,
    reload: Option<ReloadBackup>,
    limit_ms: Option<u64>,
    heard_ms: u64,
    last_played: u64,
    error: Option<String>,
    bit_perfect: bool,
    device_id: Option<String>,
    device_name: Option<String>,
    mode: Option<OutputMode>,
    fallback_reason: Option<String>,
    fallback: Option<FallbackInfo>,
    negotiated: Option<NegotiatedFormat>,
    converted: Option<bool>,
    retained: Option<Position>,
    metadata: Option<Arc<dyn TrackMetadata>>,
    blocked_artists: std::collections::HashSet<String>,
    allow_explicit: bool,
    buffering: Option<bool>,
    buffering_since: Option<Instant>,
    buffering_dirty: bool,
    buffered_fallback: bool,
    last_position: Instant,
    scratch: Vec<u8>,
    pending: Vec<u8>,
    back_ended: bool,
    queue_dirty: Cell<bool>,
    eq_settings: crate::eq::EqSettings,
    eq: Option<crate::eq::EqProcessor>,
    crossfade_ms: u32,
    outgoing: Option<crate::crossfade::Crossfade>,
    limiter: Option<crate::limiter::Limiter>,
    limiter_format: Option<AudioFormat>,
    buffer_ms: u32,
}

impl Engine {
    fn new(
        factory: SharedFactory,
        resolver: Arc<dyn Resolver>,
        runtime: Handle,
        shared: Arc<Shared>,
        events: broadcast::Sender<PlayerEvent>,
    ) -> Self {
        let (loads_tx, loads_rx) = mpsc::channel();
        Self {
            factory,
            resolver,
            runtime,
            shared,
            events,
            loads_tx,
            loads_rx,
            generation: 0,
            queue: Vec::new(),
            index: 0,
            quality: "LOSSLESS".to_string(),
            source: None,
            device: None,
            exclusive: false,
            autoplay: false,
            radio_loading: false,
            radio_exhausted: false,
            skip_after_radio: false,
            next_failed: false,
            repeat: Repeat::Off,
            volume: 1.0,
            volume_forced: false,
            muted: false,
            quality_requested: "LOSSLESS".to_string(),
            status: Status::Stopped,
            output: None,
            segments: VecDeque::new(),
            enqueued: 0,
            write_frame: 0,
            loading_current: false,
            next: NextSlot::Idle,
            paused_frame: None,
            recovery: None,
            reload: None,
            limit_ms: None,
            heard_ms: 0,
            last_played: 0,
            error: None,
            bit_perfect: false,
            device_id: None,
            device_name: None,
            mode: None,
            fallback_reason: None,
            fallback: None,
            negotiated: None,
            converted: None,
            retained: None,
            metadata: None,
            blocked_artists: std::collections::HashSet::new(),
            allow_explicit: true,
            buffering: None,
            buffering_since: None,
            buffering_dirty: false,
            buffered_fallback: false,
            last_position: Instant::now(),
            scratch: Vec::new(),
            pending: Vec::new(),
            back_ended: false,
            queue_dirty: Cell::new(true),
            eq_settings: crate::eq::EqSettings::flat(),
            eq: None,
            crossfade_ms: 0,
            outgoing: None,
            limiter: None,
            limiter_format: None,
            buffer_ms: 100,
        }
    }

    fn run(mut self, rx: Receiver<Command>) {
        loop {
            let wait = if self.writing() {
                Duration::ZERO
            } else {
                IDLE_WAIT
            };
            match rx.recv_timeout(wait) {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => {}
            }
            loop {
                match rx.try_recv() {
                    Ok(Command::Shutdown) => {
                        self.close_output();
                        return;
                    }
                    Ok(command) => self.handle(command),
                    Err(_) => break,
                }
            }
            self.poll_loads();
            self.poll_recovery();
            if self.writing() {
                self.pump();
            }
            self.advance_heard();
            self.emit_position();
            self.flush_buffering();
            self.poll_buffering();
            self.publish();
        }
        self.close_output();
    }

    fn writing(&self) -> bool {
        self.status == Status::Playing && self.output.is_some() && self.recovery.is_none()
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Play { request, reply } => {
                self.play(request);
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Pause(reply) => {
                self.pause();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Resume(reply) => {
                self.resume();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Stop(reply) => {
                self.stop();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Seek { seconds, reply } => {
                self.seek(seconds);
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Next(reply) => {
                self.skip();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Previous(reply) => {
                self.previous();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::SkipOccurrence(reply) => {
                self.skip_occurrence();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Jump(index) => {
                if index < self.queue.len() {
                    self.start_track(index, 0.0);
                    self.emit_queue();
                }
            }
            Command::Append(tracks) => {
                if !tracks.is_empty() {
                    self.queue.extend(tracks);
                    self.radio_exhausted = false;
                    self.reset_next();
                    self.emit_queue();
                }
            }
            Command::SetQueue {
                tracks,
                index,
                source,
                reply,
            } => {
                self.set_queue(tracks, index, source);
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Restore {
                tracks,
                index,
                source,
                position_ms,
                duration_ms,
                repeat,
                reply,
            } => {
                self.restore(tracks, index, source, position_ms, duration_ms, repeat);
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::SetRepeat { repeat, reply } => {
                self.repeat = repeat;
                self.reset_next();
                self.emit_state();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::SetShuffle { seed, reply } => {
                self.shuffle_tail(seed);
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::SetQuality { quality, reply } => {
                self.quality_requested = quality.clone();
                self.set_quality(quality);
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(self.current_snapshot());
                }
            }
            Command::SetQualityPreference { quality, reply } => {
                self.quality_requested = quality;
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(self.current_snapshot());
                }
            }
            Command::SetMute { muted, reply } => {
                self.muted = muted;
                self.emit_state();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(self.current_snapshot());
                }
            }
            Command::SetVolume {
                volume,
                force,
                reply,
            } => {
                self.volume_forced = force;
                self.volume = if self.volume_locked() { 1.0 } else { volume };
                self.emit_state();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(self.current_snapshot());
                }
            }
            Command::SetDevice(device) => {
                self.device = device;
                self.reopen_heard();
            }
            Command::SetExclusive(exclusive) => {
                self.exclusive = exclusive;
                if self.volume_locked() {
                    self.volume = 1.0;
                }
                self.reopen_heard();
            }
            Command::SetEq(settings) => {
                self.eq_settings = settings;
                self.eq = None;
            }
            Command::SetCrossfade { ms, reply } => {
                self.crossfade_ms = ms.min(crate::crossfade::MAX_CROSSFADE_MS);
                if self.crossfade_ms == 0 {
                    self.outgoing = None;
                }
                self.emit_state();
                self.publish();
                if let Some(reply) = reply {
                    let _ = reply.send(self.current_snapshot());
                }
            }
            Command::GetCrossfade { reply } => {
                let _ = reply.send(self.crossfade_ms);
            }
            Command::SetBufferMs(ms) => {
                self.buffer_ms = ms.clamp(20, 500);
            }
            Command::SetTrackMetadata(metadata) => {
                self.metadata = Some(metadata);
            }
            Command::SetBlockedArtists { artists, reply } => {
                self.blocked_artists = artists
                    .into_iter()
                    .map(|key| normalize_block_key(&key))
                    .collect();
                self.blocked_artists.remove("");
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::BlockArtist { artist, reply } => {
                let key = normalize_block_key(&artist);
                if !key.is_empty() {
                    self.blocked_artists.insert(key);
                }
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::UnblockArtist { artist, reply } => {
                self.blocked_artists.remove(&normalize_block_key(&artist));
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::SetAllowExplicit { allowed, reply } => {
                self.allow_explicit = allowed;
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Command::Shutdown => {}
        }
    }

    fn play(&mut self, request: PlayRequest) {
        if request.tracks.is_empty() {
            self.report(error_codes::QUEUE_EMPTY, "fila vazia");
            return;
        }
        let index = request.index;
        if index >= request.tracks.len() {
            self.report(error_codes::INVALID_REQUEST, "index fora da fila");
            return;
        }
        self.reset_buffering();
        self.queue = request.tracks;
        self.quality = request
            .quality
            .unwrap_or_else(|| self.quality_requested.clone());
        self.reload = None;
        self.source = request.source;
        self.mark_queue_dirty();
        self.device = request.device;
        self.autoplay = request.autoplay;
        self.radio_exhausted = false;
        self.skip_after_radio = false;
        self.exclusive = request.exclusive;
        if self.volume_locked() {
            self.volume = 1.0;
        }
        self.limit_ms = request
            .max_seconds
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds * 1000);
        self.heard_ms = 0;
        self.reset_next();
        self.start_track(index, request.start_seconds);
        self.emit_queue();
    }

    fn start_track(&mut self, index: usize, start_seconds: f64) {
        let Some(track_id) = self.queue.get(index).copied() else {
            return;
        };
        self.retained = None;
        self.reset_buffering();
        self.buffered_fallback = false;
        let ready = match std::mem::replace(&mut self.next, NextSlot::Idle) {
            NextSlot::Ready(loaded) if loaded.index == index && loaded.track_id == track_id => {
                Some(loaded.source)
            }
            NextSlot::Loading { task, .. } => {
                task.abort();
                None
            }
            _ => None,
        };
        self.close_output();
        self.generation += 1;
        self.segments.clear();
        self.outgoing = None;
        self.limiter = None;
        self.limiter_format = None;
        self.recovery = None;
        self.paused_frame = None;
        self.index = index;
        self.mark_queue_dirty();
        self.error = None;
        self.next_failed = false;
        self.set_status(Status::Playing);
        match ready {
            Some(source) => self.begin_current(index, track_id, source, start_seconds),
            None => {
                self.loading_current = true;
                self.spawn_track(LoadKind::Current { start_seconds }, index, track_id, false);
            }
        }
    }

    fn spawn_track(
        &self,
        kind: LoadKind,
        index: usize,
        track_id: i64,
        buffered: bool,
    ) -> TaskHandle<()> {
        let resolver = self.resolver.clone();
        let quality = self.quality.clone();
        let tx = self.loads_tx.clone();
        let generation = self.generation;
        self.runtime.spawn(async move {
            let result = if buffered {
                resolver.open_buffered(track_id, &quality).await
            } else {
                resolver.open(track_id, &quality).await
            };
            let _ = tx.send(Loader::Track {
                generation,
                kind,
                index,
                track_id,
                result,
            });
        })
    }

    fn poll_loads(&mut self) {
        while let Ok(message) = self.loads_rx.try_recv() {
            match message {
                Loader::Track {
                    generation,
                    kind,
                    index,
                    track_id,
                    result,
                } => {
                    if generation != self.generation {
                        continue;
                    }
                    match kind {
                        LoadKind::Current { start_seconds } => {
                            self.loading_current = false;
                            match result {
                                Ok(source) => self.begin_current(
                                    index,
                                    track_id,
                                    std::sync::Arc::new(std::sync::Mutex::new(source)),
                                    start_seconds,
                                ),
                                Err(error) => {
                                    if let Some(backup) = self.reload.take() {
                                        self.restore_reload(backup);
                                        self.report(
                                            error_codes::PLAYBACK_FAILED,
                                            &error.to_string(),
                                        );
                                    } else {
                                        self.fail(error_codes::PLAYBACK_FAILED, &error.to_string());
                                    }
                                }
                            }
                        }
                        LoadKind::Next => self.next_loaded(index, track_id, result),
                    }
                }
                Loader::Radio { generation, result } => {
                    if generation == self.generation {
                        self.radio_loaded(result);
                    }
                }
            }
        }
    }

    fn begin_current(
        &mut self,
        index: usize,
        track_id: i64,
        source: SourceHandle,
        start_seconds: f64,
    ) {
        self.loading_current = false;
        self.reload = None;
        let (format, total_frames, served_quality, seek_error) = match source.lock() {
            Ok(mut source) => {
                let format = source.format();
                let total_frames = source.total_frames();
                let served_quality = source.served_quality().map(str::to_owned);
                let frame = seconds_to_frames(start_seconds, format.sample_rate);
                let frame = total_frames
                    .map(|total| (frame as u64).min(total))
                    .unwrap_or(frame as u64);
                let error = source.seek(frame).err();
                (format, total_frames, served_quality, error)
            }
            Err(_) => {
                self.fail(error_codes::PLAYBACK_FAILED, "source indisponível");
                return;
            }
        };
        if let Some(error) = seek_error {
            self.fail(error_codes::PLAYBACK_FAILED, &error.to_string());
            return;
        }
        if total_frames == Some(0) {
            self.fail(error_codes::DECODE_FAILED, "faixa sem amostras");
            return;
        }
        let frame = total_frames
            .map(|total| (seconds_to_frames(start_seconds, format.sample_rate) as u64).min(total))
            .unwrap_or(seconds_to_frames(start_seconds, format.sample_rate) as u64);
        self.segments.clear();
        self.pending.clear();
        self.outgoing = None;
        self.limiter = None;
        self.limiter_format = None;
        self.back_ended = false;
        self.segments.push_back(Segment {
            index,
            track_id,
            source,
            format,
            total_frames,
            start: 0,
            offset: frame as usize,
            served_quality,
        });
        self.write_frame = frame as usize;
        self.index = index;
        self.mark_queue_dirty();
        if self.status == Status::Paused {
            self.paused_frame = Some(frame as usize);
            self.emit_started();
            self.emit_state();
            return;
        }
        if self.open_for_front() {
            self.emit_started();
            self.emit_state();
        }
    }

    fn restore_reload(&mut self, backup: ReloadBackup) {
        self.loading_current = false;
        self.segments.clear();
        self.index = backup.segment.index;
        self.mark_queue_dirty();
        let sample_rate = backup.segment.format.sample_rate;
        let total_frames = backup.segment.total_frames;
        let frame = seconds_to_frames(backup.position_seconds, sample_rate);
        let frame = total_frames
            .map(|total| (frame as u64).min(total))
            .unwrap_or(frame as u64) as usize;
        if let Ok(mut source) = backup.segment.source.lock() {
            let _ = source.seek(frame as u64);
        }
        let mut segment = backup.segment;
        segment.offset = frame;
        self.segments.push_back(segment);
        self.write_frame = frame;
        self.pending.clear();
        self.outgoing = None;
        self.limiter = None;
        self.limiter_format = None;
        self.back_ended = false;
        if backup.paused {
            self.paused_frame = Some(frame);
            self.set_status(Status::Paused);
        } else {
            self.set_status(Status::Playing);
            self.open_for_front();
        }
    }

    fn next_loaded(
        &mut self,
        index: usize,
        track_id: i64,
        result: anyhow::Result<Box<dyn Source>>,
    ) {
        let expected = matches!(
            &self.next,
            NextSlot::Loading { index: slot, track_id: id, .. } if *slot == index && *id == track_id
        );
        if !expected {
            return;
        }
        match result {
            Ok(source) => {
                let (format, total_frames, served_quality) = {
                    let format = source.as_ref().format();
                    let total = source.as_ref().total_frames();
                    let served = source.as_ref().served_quality().map(str::to_owned);
                    (format, total, served)
                };
                if total_frames == Some(0) {
                    self.next = NextSlot::Idle;
                    self.next_failed = true;
                    self.report(error_codes::DECODE_FAILED, "faixa sem amostras");
                    return;
                }
                self.next = NextSlot::Ready(Loaded {
                    index,
                    track_id,
                    source: std::sync::Arc::new(std::sync::Mutex::new(source)),
                    format,
                    total_frames,
                    served_quality,
                });
            }
            Err(error) => {
                self.next = NextSlot::Idle;
                self.next_failed = true;
                self.report(error_codes::PLAYBACK_FAILED, &error.to_string());
            }
        }
    }

    fn following(&self, index: usize) -> Option<usize> {
        self.following_with(self.repeat, index)
    }

    fn manual_following(&self, index: usize) -> Option<usize> {
        let repeat = if self.repeat == Repeat::One {
            Repeat::Off
        } else {
            self.repeat
        };
        self.following_with(repeat, index)
    }

    fn following_with(&self, repeat: Repeat, index: usize) -> Option<usize> {
        if self.queue.is_empty() {
            return None;
        }
        if repeat == Repeat::One {
            return Some(index);
        }
        let len = self.queue.len();
        let wrap = repeat == Repeat::All;
        (index + 1..len)
            .chain((0..=index.min(len - 1)).filter(|_| wrap))
            .find(|at| self.playable(self.queue[*at]))
    }

    /// Próxima tocável a partir de `at` (inclusive), para o skip que remove.
    fn following_from(&self, at: usize, repeat: Repeat) -> Option<usize> {
        let len = self.queue.len();
        if len == 0 {
            return None;
        }
        let wrap = repeat == Repeat::All;
        let at = at.min(len);
        (at..len)
            .chain((0..at).filter(|_| wrap))
            .find(|pos| self.playable(self.queue[*pos]))
    }

    /// Regras 13–14 do `queue.md`: bloqueado por artista e explicit (quando
    /// `allow_explicit` está desligado) não tocam da fila. Sem metadado, toca.
    fn playable(&self, track_id: i64) -> bool {
        let Some(metadata) = self.metadata.as_ref() else {
            return true;
        };
        let Some(meta) = metadata.lookup(track_id) else {
            return true;
        };
        if !self.allow_explicit && meta.explicit == Some(true) {
            return false;
        }
        if self.blocked_artists.is_empty() {
            return true;
        }
        if meta
            .artist_id
            .as_deref()
            .is_some_and(|id| self.blocked_artists.contains(&normalize_block_key(id)))
        {
            return false;
        }
        if meta.artist.as_deref().is_some_and(|artist| {
            artist
                .split(',')
                .any(|name| self.blocked_artists.contains(&normalize_block_key(name)))
        }) {
            return false;
        }
        true
    }

    fn maybe_preload(&mut self) {
        if self.segments.len() != 1 {
            return;
        }
        let Some(back) = self.segments.back() else {
            return;
        };
        let Some(total) = back.total_frames else {
            self.preload();
            return;
        };
        let heard = self.heard_frame().unwrap_or(0) as u64;
        let remaining = total.saturating_sub(heard);
        let threshold = (PRELOAD_REMAINING_SECONDS * f64::from(back.format.sample_rate)) as u64;
        if remaining <= threshold {
            self.preload();
        }
    }

    fn preload(&mut self) {
        let Some(back) = self.segments.back() else {
            return;
        };
        let Some(target) = self.following(back.index) else {
            return;
        };
        let Some(track_id) = self.queue.get(target).copied() else {
            return;
        };
        match &self.next {
            NextSlot::Ready(loaded) if loaded.index == target && loaded.track_id == track_id => {
                return
            }
            NextSlot::Loading {
                index,
                track_id: id,
                ..
            } if *index == target && *id == track_id => return,
            _ => {}
        }
        let task = self.spawn_track(LoadKind::Next, target, track_id, false);
        self.replace_next(NextSlot::Loading {
            index: target,
            track_id,
            task,
        });
    }

    fn replace_next(&mut self, slot: NextSlot) {
        if let NextSlot::Loading { task, .. } = std::mem::replace(&mut self.next, slot) {
            task.abort();
        }
    }

    fn reset_next(&mut self) {
        self.next_failed = false;
        self.replace_next(NextSlot::Idle);
    }

    fn request_radio(&mut self) {
        let Some(seed) = self.queue.last().copied() else {
            return;
        };
        self.radio_loading = true;
        let resolver = self.resolver.clone();
        let tx = self.loads_tx.clone();
        let generation = self.generation;
        self.runtime.spawn(async move {
            let result = resolver.radio(seed).await;
            let _ = tx.send(Loader::Radio { generation, result });
        });
    }

    fn radio_loaded(&mut self, result: anyhow::Result<Vec<i64>>) {
        self.radio_loading = false;
        let fresh: Vec<i64> = match result {
            Ok(ids) => {
                let mut fresh = Vec::new();
                for id in ids {
                    if !self.queue.contains(&id) && !fresh.contains(&id) {
                        fresh.push(id);
                    }
                }
                fresh
            }
            Err(error) => {
                self.error = Some(format!("autoplay: {error}"));
                Vec::new()
            }
        };
        if fresh.is_empty() {
            self.radio_exhausted = true;
            if std::mem::take(&mut self.skip_after_radio) {
                self.stop();
            }
            return;
        }
        let first = self.queue.len();
        self.queue.extend(fresh);
        self.emit_queue();
        if std::mem::take(&mut self.skip_after_radio) {
            self.start_track(first, 0.0);
        } else {
            self.preload();
        }
    }

    fn pump(&mut self) {
        self.maybe_preload();
        self.maybe_crossfade();
        let Some(back) = self.segments.back().cloned() else {
            std::thread::sleep(STARVED_WAIT);
            return;
        };
        if !self.back_ended || !self.pending.is_empty() {
            match self.write_from(&back) {
                WriteOutcome::Wrote(0) | WriteOutcome::Pending => {
                    std::thread::sleep(STARVED_WAIT);
                    return;
                }
                WriteOutcome::Wrote(_) => return,
                WriteOutcome::Ended => self.back_ended = true,
                WriteOutcome::Failed(message) => {
                    self.source_failed(&message);
                    return;
                }
            }
        }
        if self.try_append_next(&back) {
            return;
        }
        if !matches!(self.next, NextSlot::Loading { .. }) {
            if let Some(output) = self.output.as_mut() {
                if let Err(error) = output.flush() {
                    self.output_failed(error);
                    return;
                }
            }
        }
        std::thread::sleep(STARVED_WAIT);
    }

    fn write_from(&mut self, back: &Segment) -> WriteOutcome {
        if !self.pending.is_empty() {
            return self.write_pending(back);
        }
        let frame_bytes = frame_bytes(&back.format);
        if frame_bytes == 0 {
            return WriteOutcome::Failed("formato sem bytes por frame".to_string());
        }
        let wanted = self.writable_frames(&back.format);
        if wanted == 0 {
            return WriteOutcome::Wrote(0);
        }
        let capacity = WRITE_CHUNK_FRAMES * frame_bytes;
        if self.scratch.len() < capacity {
            self.scratch.resize(capacity, 0);
        }
        let pulled = match back.source.lock() {
            Ok(mut source) => source.pull(&mut self.scratch, wanted),
            Err(_) => return WriteOutcome::Failed("source indisponível".to_string()),
        };
        match pulled {
            Pull::Frames(0) => WriteOutcome::Wrote(0),
            Pull::Frames(frames) => {
                self.pending
                    .extend_from_slice(&self.scratch[..frames * frame_bytes]);
                let effective_volume = self.effective_volume();
                if (effective_volume - 1.0).abs() > f32::EPSILON {
                    apply_volume(&mut self.pending, back.format.bits, effective_volume);
                }
                if self.outgoing.is_some() {
                    self.mix_outgoing(back);
                } else {
                    if !self.eq_settings.is_flat() {
                        self.ensure_eq(back.format.sample_rate);
                        if let Some(eq) = self.eq.as_mut() {
                            eq.process_bytes(
                                &mut self.pending,
                                back.format.bits,
                                back.format.channels,
                            );
                        }
                    }
                    self.catch_overs(back);
                }
                self.write_pending(back)
            }
            Pull::Pending => WriteOutcome::Pending,
            Pull::End => WriteOutcome::Ended,
            Pull::Failed(error) => WriteOutcome::Failed(error.to_string()),
        }
    }

    fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else if self.mode == Some(OutputMode::Shared) && !self.volume_locked() {
            self.volume
        } else {
            1.0
        }
    }

    fn ensure_eq(&mut self, sample_rate: u32) {
        if self.eq.is_none() {
            self.eq = Some(crate::eq::EqProcessor::new(self.eq_settings, sample_rate));
        }
    }

    fn ensure_limiter(&mut self, format: AudioFormat) {
        if self.limiter_format != Some(format) {
            self.limiter = Some(crate::limiter::Limiter::new(
                f64::from(format.sample_rate.max(1)),
                usize::from(format.channels.max(1)),
            ));
            self.limiter_format = Some(format);
        }
    }

    /// Mixa a faixa que sai sob a nova: volume → crossfade → EQ → limiter,
    /// tudo em float para o limiter ver os overs da soma.
    fn mix_outgoing(&mut self, back: &Segment) {
        let mut mixed = crate::crossfade::pcm_to_float(&self.pending, back.format.bits);
        if let Some(fade) = self.outgoing.as_mut() {
            fade.mix_float(&mut mixed);
            if fade.finished() {
                self.outgoing = None;
            }
        }
        if !self.eq_settings.is_flat() {
            self.ensure_eq(back.format.sample_rate);
            if let Some(eq) = self.eq.as_mut() {
                eq.process_float(&mut mixed, usize::from(back.format.channels));
            }
        }
        self.ensure_limiter(back.format);
        if let Some(limiter) = self.limiter.as_mut() {
            limiter.catch_overs(&mut mixed, 1.0);
        }
        self.pending = crate::crossfade::float_to_pcm(&mixed, back.format.bits);
    }

    /// O limiter fora da sobreposição: mantém o atraso constante depois do
    /// primeiro crossfade (passthrough bit-exato abaixo do fundo de escala).
    fn catch_overs(&mut self, back: &Segment) {
        if self.limiter.is_none() || self.limiter_format != Some(back.format) {
            return;
        }
        let mut mixed = crate::crossfade::pcm_to_float(&self.pending, back.format.bits);
        if let Some(limiter) = self.limiter.as_mut() {
            limiter.catch_overs(&mut mixed, 1.0);
        }
        self.pending = crate::crossfade::float_to_pcm(&mixed, back.format.bits);
    }

    /// Escreve a cauda presa no look-ahead na saída (o fim natural da fila:
    /// sem isso os últimos 8 ms se perdem).
    fn flush_limiter_tail(&mut self) {
        let Some(mut limiter) = self.limiter.take() else {
            return;
        };
        self.limiter_format = None;
        let tail = limiter.drain();
        if tail.is_empty() {
            return;
        }
        let Some(front) = self.segments.front() else {
            return;
        };
        let format = front.format;
        let bytes = crate::crossfade::float_to_pcm(&tail, format.bits);
        let frame_bytes = frame_bytes(&format).max(1);
        let Some(output) = self.output.as_mut() else {
            return;
        };
        let mut offset = 0;
        while offset + frame_bytes <= bytes.len() {
            match output.write(&bytes[offset..]) {
                Ok(0) => break,
                Ok(written) => {
                    offset += written * frame_bytes;
                    self.enqueued += written as u64;
                }
                Err(_) => break,
            }
        }
    }

    /// O fim natural engata a sobreposição: a próxima PRONTA (mesmo formato)
    /// vira a corrente e a antiga fica no `outgoing`, soando por baixo até
    /// o fim dela. Bit-perfect (ou volume 1.0) nunca mistura.
    fn maybe_crossfade(&mut self) {
        if self.outgoing.is_some() || self.crossfade_ms == 0 {
            return;
        }
        if self.segments.len() != 1 || !self.pending.is_empty() {
            return;
        }
        let Some(back) = self.segments.back().cloned() else {
            return;
        };
        let Some(target) = self.following(back.index) else {
            return;
        };
        let loaded = match &self.next {
            NextSlot::Ready(loaded) if loaded.index == target => loaded.clone(),
            _ => return,
        };
        let heard = self.heard_frame().unwrap_or(0) as u64;
        let Some(total) = back.total_frames else {
            return;
        };
        let remaining = total.saturating_sub(heard);
        let overlap = crate::crossfade::should_engage(&crate::crossfade::EngageRequest {
            crossfade_ms: self.crossfade_ms,
            bit_perfect: self.bit_perfect,
            effective_volume: self.effective_volume(),
            next_ready: true,
            formats_equal: loaded.format == back.format,
            remaining_frames: remaining,
            sample_rate: back.format.sample_rate,
        });
        let Some(overlap) = overlap else {
            return;
        };
        let Some(old) = self.segments.pop_front() else {
            return;
        };
        self.finish(&old, self.segment_frames(&old), true);
        self.outgoing = Some(crate::crossfade::Crossfade::new(
            old.source,
            old.format,
            self.effective_volume(),
            overlap,
        ));
        self.next = NextSlot::Idle;
        self.reset_buffering();
        self.pending.clear();
        self.back_ended = false;
        self.segments.push_back(Segment {
            index: loaded.index,
            track_id: loaded.track_id,
            source: loaded.source,
            format: loaded.format,
            total_frames: loaded.total_frames,
            start: self.enqueued,
            offset: 0,
            served_quality: loaded.served_quality,
        });
        self.write_frame = 0;
        self.index = loaded.index;
        self.mark_queue_dirty();
        self.emit_started();
        if self.status == Status::Playing && self.buffering != Some(true) {
            self.emit_position_now();
        }
    }

    fn writable_frames(&self, format: &AudioFormat) -> usize {
        let Some(output) = self.output.as_ref() else {
            return WRITE_CHUNK_FRAMES;
        };
        if output.mode() != OutputMode::Shared {
            return WRITE_CHUNK_FRAMES;
        }
        let limit = u64::from(format.sample_rate) * u64::from(self.buffer_ms.max(1)) / 1000;
        let lead = self.enqueued.saturating_sub(output.played_frames());
        usize::try_from(limit.saturating_sub(lead))
            .map_or(WRITE_CHUNK_FRAMES, |room| room.min(WRITE_CHUNK_FRAMES))
    }

    fn write_pending(&mut self, back: &Segment) -> WriteOutcome {
        let frame_bytes = frame_bytes(&back.format);
        if frame_bytes == 0 || self.pending.len() < frame_bytes {
            self.pending.clear();
            return WriteOutcome::Wrote(0);
        }
        let frames = self.pending.len() / frame_bytes;
        let Some(output) = self.output.as_mut() else {
            return WriteOutcome::Pending;
        };
        match output.write(&self.pending[..frames * frame_bytes]) {
            Ok(0) => WriteOutcome::Wrote(0),
            Ok(written) => {
                self.pending.drain(..written * frame_bytes);
                self.write_frame += written;
                self.enqueued += written as u64;
                WriteOutcome::Wrote(written)
            }
            Err(error) => {
                self.output_failed(error);
                WriteOutcome::Wrote(0)
            }
        }
    }

    fn try_append_next(&mut self, back: &Segment) -> bool {
        if self.output.is_none() {
            return false;
        }
        let Some(target) = self.following(back.index) else {
            return false;
        };
        let loaded = match &self.next {
            NextSlot::Ready(loaded) if loaded.index == target && loaded.format == back.format => {
                loaded.clone()
            }
            _ => return false,
        };
        self.next = NextSlot::Idle;
        self.reset_buffering();
        self.pending.clear();
        self.back_ended = false;
        self.segments.push_back(Segment {
            index: loaded.index,
            track_id: loaded.track_id,
            source: loaded.source,
            format: loaded.format,
            total_frames: loaded.total_frames,
            start: self.enqueued,
            offset: 0,
            served_quality: loaded.served_quality,
        });
        self.write_frame = 0;
        true
    }

    fn advance_heard(&mut self) {
        let Some(played) = self.output.as_ref().map(|output| output.played_frames()) else {
            return;
        };
        let delta = played.saturating_sub(self.last_played);
        self.last_played = played;
        if delta > 0 {
            if let Some(front) = self.segments.front() {
                let rate = u64::from(front.format.sample_rate.max(1));
                self.heard_ms += delta * 1000 / rate;
            }
        }
        while self.segments.len() >= 2 && played >= self.segments[1].start {
            let frames = self
                .segments
                .front()
                .map(|front| self.segment_frames(front))
                .unwrap_or(0);
            if let Some(front) = self.segments.pop_front() {
                self.finish(&front, frames, true);
            }
            if let Some(front) = self.segments.front() {
                self.index = front.index;
                self.mark_queue_dirty();
            }
            self.reset_buffering();
            self.emit_started();
            if self.status == Status::Playing && self.buffering != Some(true) {
                self.emit_position_now();
            }
        }
        if let Some(limit) = self.limit_ms {
            if self.heard_ms >= limit {
                self.stop();
                return;
            }
        }
        let finished = match self.segments.back() {
            Some(_) => {
                self.segments.len() == 1
                    && self.back_ended
                    && self.pending.is_empty()
                    && played >= self.enqueued
            }
            None => false,
        };
        if self.status == Status::Playing && finished {
            self.front_finished();
        }
    }

    fn front_finished(&mut self) {
        let Some(front) = self.segments.front().cloned() else {
            return;
        };
        // A corrente acabou (a que entrou num crossfade também): a antiga
        // cai junto, sem resto de sobreposição.
        self.outgoing = None;
        if self.try_append_next(&front) {
            return;
        }
        let following = self.following(front.index);
        let ready = match &self.next {
            NextSlot::Ready(loaded) if Some(loaded.index) == following => Some(loaded.clone()),
            _ => None,
        };
        let loading = matches!(self.next, NextSlot::Loading { .. });
        match (ready, following) {
            (Some(loaded), _) => {
                self.next = NextSlot::Idle;
                self.reset_buffering();
                self.finish(&front, self.segment_frames(&front), true);
                self.limiter = None;
                self.limiter_format = None;
                self.close_output();
                self.segments.clear();
                self.pending.clear();
                self.back_ended = false;
                self.segments.push_back(Segment {
                    index: loaded.index,
                    track_id: loaded.track_id,
                    source: loaded.source,
                    format: loaded.format,
                    total_frames: loaded.total_frames,
                    start: 0,
                    offset: 0,
                    served_quality: loaded.served_quality,
                });
                self.index = loaded.index;
                self.mark_queue_dirty();
                self.write_frame = 0;
                if self.open_for_front() {
                    self.emit_started();
                    if self.status == Status::Playing && self.buffering != Some(true) {
                        self.emit_position_now();
                    }
                    self.maybe_preload();
                }
            }
            (None, Some(target)) if self.next_failed => {
                self.finish(&front, self.segment_frames(&front), true);
                self.start_track(target, 0.0);
            }
            (None, Some(_)) => {
                if !loading {
                    self.preload();
                }
            }
            (None, None) => {
                if self.autoplay && !self.radio_exhausted {
                    if !self.radio_loading {
                        self.request_radio();
                    }
                    return;
                }
                let frames = self
                    .heard_frame()
                    .unwrap_or(front.total_frames.unwrap_or(0) as usize);
                self.finish(&front, frames, true);
                self.retain_heard();
                self.flush_limiter_tail();
                if let Some(output) = self.output.as_mut() {
                    output.drain();
                }
                self.close_output();
                self.segments.clear();
                self.pending.clear();
                self.reset_buffering();
                self.set_status(Status::Stopped);
            }
        }
    }

    fn segment_frames(&self, segment: &Segment) -> usize {
        segment
            .total_frames
            .map(|total| total as usize)
            .unwrap_or_else(|| self.heard_frame().unwrap_or(segment.offset))
    }

    fn finish(&mut self, segment: &Segment, frames: usize, completed: bool) {
        let rate = f64::from(segment.format.sample_rate.max(1));
        let seconds = frames as f64 / rate;
        self.emit(PlayerEvent::TrackEnded(TrackEnded {
            track_id: segment.track_id,
            seconds,
            completed,
        }));
        if let Ok(mut finished) = self.shared.finished.lock() {
            finished.push(FinishedTrack {
                track_id: segment.track_id,
                seconds,
                completed,
            });
        }
    }

    fn heard_frame(&self) -> Option<usize> {
        let front = self.segments.front()?;
        let played = self
            .output
            .as_ref()
            .map(|output| output.played_frames())
            .unwrap_or(front.start);
        let delay = self
            .limiter
            .as_ref()
            .map(|limiter| limiter.delay())
            .unwrap_or(0) as u64;
        let heard = played.saturating_sub(front.start).saturating_sub(delay) as usize;
        let frame = front.offset + heard;
        Some(match front.total_frames {
            Some(total) => frame.min(total as usize),
            None => frame,
        })
    }

    fn rebase(&mut self, frame: usize) -> Result<(), SourceError> {
        let Some(mut front) = self.segments.pop_front() else {
            return Ok(());
        };
        if let Some(later) = self.segments.pop_front() {
            {
                let mut source = later
                    .source
                    .lock()
                    .map_err(|_| SourceError::Decode("source indisponível".to_string()))?;
                source.seek(0)?;
            }
            self.replace_next(NextSlot::Ready(Loaded {
                index: later.index,
                track_id: later.track_id,
                source: later.source,
                format: later.format,
                total_frames: later.total_frames,
                served_quality: later.served_quality,
            }));
        }
        self.segments.clear();
        self.pending.clear();
        self.outgoing = None;
        self.limiter = None;
        self.limiter_format = None;
        self.back_ended = false;
        front.start = 0;
        let frame = match front.total_frames {
            Some(total) => (frame as u64).min(total),
            None => frame as u64,
        };
        {
            let mut source = front
                .source
                .lock()
                .map_err(|_| SourceError::Decode("source indisponível".to_string()))?;
            source.seek(frame)?;
        }
        front.offset = frame as usize;
        self.write_frame = front.offset;
        self.index = front.index;
        self.mark_queue_dirty();
        self.segments.push_back(front);
        Ok(())
    }

    fn rebase_or_fail(&mut self, frame: usize) -> bool {
        match self.rebase(frame) {
            Ok(()) => true,
            Err(error) => {
                self.fail(error_codes::PLAYBACK_FAILED, &error.to_string());
                false
            }
        }
    }

    fn pause(&mut self) {
        if self.status != Status::Playing {
            return;
        }
        self.reset_buffering();
        if let Some(recovery) = self.recovery.take() {
            self.paused_frame = Some(recovery.frame);
            self.set_status(Status::Paused);
            return;
        }
        let frame = self.heard_frame();
        let shared = self
            .output
            .as_ref()
            .is_some_and(|output| output.mode() == OutputMode::Shared);
        if shared {
            if let Some(output) = self.output.as_mut() {
                if let Err(error) = output.pause() {
                    self.output_failed(error);
                    return;
                }
            }
            self.paused_frame = None;
        } else if let Some(frame) = frame {
            if !self.rebase_or_fail(frame) {
                return;
            }
            self.close_output();
            self.paused_frame = Some(frame);
        }
        self.set_status(Status::Paused);
    }

    fn resume(&mut self) {
        if self.status == Status::Stopped {
            if !self.queue.is_empty() {
                let index = self.index.min(self.queue.len().saturating_sub(1));
                self.start_track(index, 0.0);
            }
            return;
        }
        if self.status != Status::Paused {
            return;
        }
        self.set_status(Status::Playing);
        if self.loading_current {
            return;
        }
        if self.segments.is_empty() {
            if !self.queue.is_empty() {
                let index = self.index.min(self.queue.len().saturating_sub(1));
                let seconds = self.position().position_ms as f64 / 1000.0;
                self.start_track(index, seconds);
            }
            return;
        }
        if let Some(output) = self.output.as_mut() {
            if let Err(error) = output.resume() {
                self.output_failed(error);
            }
            return;
        }
        let frame = self
            .paused_frame
            .take()
            .or_else(|| self.heard_frame())
            .unwrap_or(0);
        if !self.rebase_or_fail(frame) {
            return;
        }
        self.open_for_front();
    }

    fn stop(&mut self) {
        if let (Some(front), Some(frame)) = (self.segments.front().cloned(), self.heard_frame()) {
            if frame > 0 {
                self.finish(&front, frame, false);
            }
        }
        self.retain_heard();
        self.clear_playback();
        self.set_status(Status::Stopped);
    }

    fn clear_playback(&mut self) {
        self.generation += 1;
        self.reset_buffering();
        self.reset_next();
        self.segments.clear();
        self.pending.clear();
        self.outgoing = None;
        self.limiter = None;
        self.limiter_format = None;
        self.back_ended = false;
        self.close_output();
        self.recovery = None;
        self.reload = None;
        self.paused_frame = None;
        self.loading_current = false;
        self.limit_ms = None;
        self.skip_after_radio = false;
        self.buffered_fallback = false;
    }

    fn previous(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let index = self
            .segments
            .front()
            .map(|front| front.index)
            .unwrap_or(self.index)
            .min(self.queue.len() - 1);
        let position_ms = self.position().position_ms;
        if index == 0 || position_ms > PREVIOUS_RESTART_MS {
            self.restart_same();
            return;
        }
        self.end_current(false);
        self.start_track(index - 1, 0.0);
        self.emit_queue();
    }

    fn restart_same(&mut self) {
        if self.segments.front().is_some() {
            self.seek(0.0);
            return;
        }
        let index = self.index.min(self.queue.len() - 1);
        self.start_track(index, 0.0);
    }

    fn end_current(&mut self, completed: bool) {
        let Some(front) = self.segments.front().cloned() else {
            return;
        };
        let frame = self.heard_frame().unwrap_or(0);
        self.finish(&front, frame, completed);
    }

    fn retain_heard(&mut self) {
        if self.segments.front().is_some() {
            self.retained = Some(self.position());
        }
    }

    fn skip(&mut self) {
        let Some(front) = self.segments.front().cloned() else {
            return;
        };
        self.reset_buffering();
        let frame = self.heard_frame().unwrap_or(0);
        match self.manual_following(front.index) {
            Some(target) => {
                self.finish(&front, frame, false);
                self.start_track(target, 0.0);
                self.emit_queue();
            }
            None if self.autoplay && !self.radio_exhausted => {
                self.skip_after_radio = true;
                if !self.radio_loading {
                    self.request_radio();
                }
            }
            None => self.stop(),
        }
    }

    /// Skip por ocorrência (regras 3–4): a ocorrência atual sai da fila —
    /// outras cópias ficam — e toca a próxima tocável a partir dali.
    fn skip_occurrence(&mut self) {
        let Some(front) = self.segments.front().cloned() else {
            return;
        };
        if self.queue.is_empty() {
            return;
        }
        let at = front.index.min(self.queue.len() - 1);
        self.reset_buffering();
        self.queue.remove(at);
        self.reset_next();
        self.mark_queue_dirty();
        if self.queue.is_empty() {
            self.finish(&front, self.heard_frame().unwrap_or(0), false);
            self.stop();
            self.emit_queue();
            return;
        }
        let repeat = if self.repeat == Repeat::One {
            Repeat::Off
        } else {
            self.repeat
        };
        match self.following_from(at, repeat) {
            Some(target) => {
                self.finish(&front, self.heard_frame().unwrap_or(0), false);
                self.start_track(target, 0.0);
                self.emit_queue();
            }
            None if self.autoplay && !self.radio_exhausted => {
                self.skip_after_radio = true;
                self.emit_queue();
                if !self.radio_loading {
                    self.request_radio();
                }
            }
            None => {
                self.finish(&front, self.heard_frame().unwrap_or(0), false);
                self.stop();
                self.emit_queue();
            }
        }
    }

    fn seek(&mut self, seconds: f64) {
        let Some(front) = self.segments.front() else {
            if let Some(retained) = self.retained.as_mut() {
                let limit = if retained.duration_ms > 0 {
                    retained.duration_ms as f64
                } else {
                    f64::MAX
                };
                retained.position_ms = (seconds.max(0.0) * 1000.0).min(limit) as u64;
            }
            return;
        };
        let sample_rate = front.format.sample_rate;
        let total_frames = front.total_frames;
        self.reset_buffering();
        let frame = seconds_to_frames(seconds, sample_rate);
        let frame = total_frames
            .map(|total| (frame as u64).min(total))
            .unwrap_or(frame as u64) as usize;
        if !self.rebase_or_fail(frame) {
            return;
        }
        self.close_output();
        if self.status == Status::Playing {
            self.open_for_front();
        } else {
            self.paused_frame = Some(frame);
        }
        self.emit(PlayerEvent::Position(self.position()));
        self.emit_state();
    }

    fn reopen_heard(&mut self) {
        if self.segments.is_empty() {
            return;
        }
        let frame = self.heard_frame().unwrap_or(0);
        if !self.rebase_or_fail(frame) {
            return;
        }
        self.close_output();
        if self.status == Status::Playing && self.recovery.is_none() {
            self.open_for_front();
        } else {
            self.paused_frame = Some(frame);
        }
    }

    fn restore(
        &mut self,
        tracks: Vec<i64>,
        index: usize,
        source: Option<QueueSource>,
        position_ms: u64,
        duration_ms: u64,
        repeat: Repeat,
    ) {
        if tracks.is_empty() {
            return;
        }
        self.clear_playback();
        self.queue = tracks;
        self.index = index.min(self.queue.len().saturating_sub(1));
        self.source = source;
        self.repeat = repeat;
        self.autoplay = false;
        self.error = None;
        self.retained = Some(Position {
            position_ms,
            duration_ms,
        });
        self.mark_queue_dirty();
        self.set_status(Status::Paused);
        self.emit_queue();
    }

    fn set_queue(&mut self, tracks: Vec<i64>, index: usize, source: Option<QueueSource>) {
        self.source = source;
        self.mark_queue_dirty();
        if tracks.is_empty() {
            self.queue.clear();
            self.index = 0;
            self.stop();
            self.emit_queue();
            return;
        }
        let index = index.min(tracks.len() - 1);
        let target = tracks[index];
        self.queue = tracks;
        self.radio_exhausted = false;
        self.reset_next();
        let current = self.segments.front().map(|segment| segment.track_id);
        if current == Some(target) {
            self.index = index;
            if let Some(front) = self.segments.front_mut() {
                front.index = index;
            }
            self.segments.truncate(1);
            self.maybe_preload();
        } else if self.status == Status::Stopped {
            self.index = index;
        } else {
            self.start_track(index, 0.0);
        }
        self.emit_queue();
    }

    fn set_quality(&mut self, quality: String) {
        if self.quality == quality {
            return;
        }
        self.quality = quality;
        self.reset_next();
        let Some(front) = self.segments.front().cloned() else {
            if let Some(backup) = self.reload.as_ref() {
                let index = backup.segment.index;
                let position = backup.position_seconds;
                let paused = backup.paused;
                self.start_track(index, position);
                if paused {
                    self.pause();
                }
            }
            return;
        };
        let paused = self.status == Status::Paused;
        let position = self.position().position_ms as f64 / 1000.0;
        self.reload = Some(ReloadBackup {
            segment: front.clone(),
            position_seconds: position,
            paused,
        });
        self.start_track(front.index, position);
        if paused {
            self.pause();
        }
    }

    fn shuffle_tail(&mut self, seed: u32) {
        use rand::seq::SliceRandom;
        use rand::SeedableRng;
        let start = self.index + 1;
        if start >= self.queue.len() {
            return;
        }
        let mut tail = self.queue[start..].to_vec();
        if let Some(metadata) = self.metadata.clone() {
            tail = crate::dedupe::dedupe_ids(&tail, None, &|id| {
                metadata
                    .lookup(id)
                    .map(|meta| crate::dedupe::RecordingMeta::from_track_meta(&meta))
            });
        }
        tail.shuffle(&mut rand::rngs::StdRng::seed_from_u64(u64::from(seed)));
        self.queue.truncate(start);
        self.queue.extend(tail);
        self.reset_next();
        self.maybe_preload();
        self.emit_queue();
    }

    fn open_for_front(&mut self) -> bool {
        let Some(format) = self.segments.front().map(|front| front.format) else {
            return false;
        };
        let device = self.device.clone();
        match self.open_output(format, device.as_deref()) {
            Ok(output) => {
                self.install(output);
                true
            }
            Err(error) => {
                self.fail(error.code(), error.message());
                false
            }
        }
    }

    fn install(&mut self, output: Box<dyn Output>) {
        self.output = Some(output);
        self.enqueued = 0;
        self.last_played = 0;
        if let Some(front) = self.segments.front() {
            self.write_frame = front.offset;
        }
    }

    fn open_output(
        &mut self,
        format: AudioFormat,
        device: Option<&str>,
    ) -> Result<Box<dyn Output>, OutputError> {
        let requested = OutputMode::from_exclusive(self.exclusive);
        let mut result = self.open_with_retry(format, device, requested);
        let mut refused = None;
        if requested == OutputMode::Exclusive {
            if let Err(error) = &result {
                if matches!(
                    error,
                    OutputError::Busy(_) | OutputError::FormatUnsupported(_)
                ) {
                    refused = Some((error.code(), error.message().to_string()));
                    result = self.open_with_retry(format, device, OutputMode::Shared);
                }
            }
        }
        let output = result?;
        let fallback = refused.or_else(|| {
            output
                .fallback()
                .map(|fallback| (fallback.code, fallback.message))
        });
        self.fallback_reason = None;
        self.fallback = None;
        if let Some((code, message)) = fallback {
            self.fallback_reason = Some(message.clone());
            self.fallback = Some(FallbackInfo {
                requested_mode: requested.as_str().to_string(),
                mode: output.mode().as_str().to_string(),
                code: code.to_string(),
            });
            self.emit(PlayerEvent::OutputFallback(OutputFallback {
                requested_mode: requested.as_str().to_string(),
                mode: output.mode().as_str().to_string(),
                code: code.to_string(),
                message,
            }));
        }
        let mode = output.mode();
        let negotiated = output.negotiated_format();
        self.bit_perfect = mode == OutputMode::Exclusive
            && negotiated
                .as_ref()
                .is_some_and(|heard| same_format(heard, &format));
        self.negotiated = negotiated;
        self.converted = self
            .negotiated
            .as_ref()
            .map(|heard| !same_format(heard, &format));
        self.device_id = output.device_id();
        self.device_name = output.device_name();
        self.mode = Some(mode);
        Ok(output)
    }

    fn open_with_retry(
        &self,
        format: AudioFormat,
        device: Option<&str>,
        mode: OutputMode,
    ) -> Result<Box<dyn Output>, OutputError> {
        let mut last = OutputError::Other("saída de áudio indisponível".to_string());
        for attempt in 0..OPEN_ATTEMPTS {
            let result = match self.factory.lock() {
                Ok(mut factory) => factory.open(format, device, mode),
                Err(_) => Err(OutputError::Other("factory indisponível".to_string())),
            };
            match result {
                Ok(output) => return Ok(output),
                Err(OutputError::Other(message)) => {
                    last = OutputError::Other(message);
                    if attempt + 1 < OPEN_ATTEMPTS {
                        std::thread::sleep(OPEN_RETRY);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(last)
    }

    fn output_failed(&mut self, error: OutputError) {
        match error {
            OutputError::Disconnected(_) => {
                let frame = self.heard_frame().unwrap_or(0);
                let device_id = self.device_id.clone();
                if !self.rebase_or_fail(frame) {
                    return;
                }
                self.close_output();
                self.emit(PlayerEvent::DeviceLost(DeviceLost { device_id }));
                self.recovery = Some(Recovery {
                    frame,
                    attempt: 0,
                    at: Instant::now(),
                });
            }
            other => self.fail(other.code(), other.message()),
        }
    }

    fn poll_recovery(&mut self) {
        let Some(recovery) = self.recovery.as_ref() else {
            return;
        };
        if Instant::now() < recovery.at {
            return;
        }
        let attempt = recovery.attempt;
        let frame = recovery.frame;
        let Some(format) = self.segments.front().map(|front| front.format) else {
            self.recovery = None;
            return;
        };
        let device = if attempt < 2 {
            self.device.clone()
        } else {
            None
        };
        match self.open_output(format, device.as_deref()) {
            Ok(output) => {
                self.recovery = None;
                if !self.rebase_or_fail(frame) {
                    return;
                }
                self.install(output);
                let mode = self
                    .mode
                    .map(|mode| mode.as_str().to_string())
                    .unwrap_or_default();
                self.emit(PlayerEvent::DeviceRecovered(DeviceRecovered {
                    device_id: self.device_id.clone(),
                    mode,
                }));
            }
            Err(error) => {
                let attempt = attempt + 1;
                if attempt >= RECOVERY_ATTEMPTS {
                    self.recovery = None;
                    self.paused_frame = Some(frame);
                    self.set_status(Status::Paused);
                    self.report(error_codes::DEVICE_DISCONNECTED, error.message());
                } else {
                    self.recovery = Some(Recovery {
                        frame,
                        attempt,
                        at: Instant::now() + RECOVERY_BACKOFF,
                    });
                }
            }
        }
    }

    fn close_output(&mut self) {
        self.output = None;
    }

    fn source_failed(&mut self, message: &str) {
        let front = if self.buffered_fallback {
            None
        } else {
            self.segments.front().map(|front| {
                (
                    front.index,
                    front.track_id,
                    front.format.sample_rate,
                    front.offset,
                )
            })
        };
        if let Some((index, track_id, sample_rate, offset)) = front {
            let seconds =
                self.heard_frame().unwrap_or(offset) as f64 / f64::from(sample_rate.max(1));
            self.buffered_fallback = true;
            self.generation += 1;
            self.loading_current = true;
            self.reset_buffering();
            self.close_output();
            self.reset_next();
            self.segments.clear();
            self.pending.clear();
            self.back_ended = false;
            self.index = index;
            self.mark_queue_dirty();
            self.error = None;
            self.spawn_track(
                LoadKind::Current {
                    start_seconds: seconds,
                },
                index,
                track_id,
                true,
            );
            return;
        }
        self.fail(error_codes::PLAYBACK_FAILED, message);
    }

    fn fail(&mut self, code: &str, message: &str) {
        self.error = Some(message.to_string());
        self.report(code, message);
        self.clear_playback();
        self.set_status(Status::Stopped);
    }

    fn report(&self, code: &str, message: &str) {
        self.emit(PlayerEvent::Error(ErrorEvent {
            message: message.to_string(),
            code: Some(code.to_string()),
        }));
    }

    fn set_status(&mut self, status: Status) {
        if self.status != status {
            if status != Status::Playing {
                self.reset_buffering();
            }
            self.status = status;
            self.emit_state();
            if status == Status::Playing && self.buffering != Some(true) {
                self.emit_position_now();
            }
        }
    }

    fn reset_buffering(&mut self) {
        if self.buffering.is_some() {
            self.buffering_dirty = true;
        }
        self.buffering = None;
        self.buffering_since = None;
    }

    fn flush_buffering(&mut self) {
        if self.buffering_dirty && !self.loading_current {
            self.emit_state();
        }
    }

    fn poll_buffering(&mut self) {
        let source_buffers = match self.segments.front() {
            Some(front) => match front.source.lock() {
                Ok(source) => source.is_buffering(),
                Err(_) => false,
            },
            None => false,
        };
        if !source_buffers {
            self.buffering_since = None;
            if self.buffering == Some(true) {
                self.buffering = Some(false);
                self.emit_state();
                if self.status == Status::Playing {
                    self.emit_position_now();
                }
            }
            return;
        }
        if self.status != Status::Playing || self.output.is_none() {
            return;
        }
        let since = *self.buffering_since.get_or_insert_with(Instant::now);
        if self.buffering != Some(true) && since.elapsed() >= BUFFERING_DELAY {
            self.buffering = Some(true);
            self.emit_state();
        }
    }

    fn emit_state(&mut self) {
        self.buffering_dirty = false;
        let position = self.position();
        self.emit(PlayerEvent::State(PlaybackState {
            status: self.status.as_str().to_string(),
            buffering: self.buffering,
            position_ms: Some(position.position_ms),
            duration_ms: Some(position.duration_ms),
            repeat: Some(self.repeat.as_str().to_string()),
            source: self.source.clone(),
            volume: Some(self.volume),
            muted: Some(self.muted),
        }));
    }

    fn emit_started(&self) {
        let Some(front) = self.segments.front() else {
            return;
        };
        let meta = self
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.lookup(front.track_id));
        let segment_duration_ms = front.total_frames.map(|total| {
            let rate = u64::from(front.format.sample_rate.max(1));
            total * 1000 / rate
        });
        let open = self.output.is_some();
        self.emit(PlayerEvent::TrackStarted(TrackStarted {
            track_id: front.track_id,
            index: front.index,
            format: front.format,
            bit_perfect: open && self.bit_perfect,
            device: self.device_name.clone(),
            device_id: self.device_id.clone(),
            mode: self.mode.map(|mode| mode.as_str().to_string()),
            quality_tier: resolved_tier(
                front.served_quality.as_deref(),
                Some(&front.format),
                &self.quality,
            )
            .map(str::to_owned),
            quality_label: resolved_label(
                front.served_quality.as_deref(),
                &front.format,
                &self.quality,
            ),
            title: present(meta.as_ref().and_then(|meta| meta.title.clone())),
            artist: present(meta.as_ref().and_then(|meta| meta.artist.clone())),
            album: present(meta.as_ref().and_then(|meta| meta.album.clone())),
            image_id: opaque_image_id(meta.as_ref().and_then(|meta| meta.image_id.clone())),
            duration_ms: meta
                .as_ref()
                .and_then(|meta| meta.duration_ms)
                .or(segment_duration_ms),
            output: self.negotiated.clone().filter(|_| open),
            converted: self.converted.filter(|_| open),
            fallback: self.fallback.clone(),
            saved: None,
        }));
    }

    fn emit_queue(&self) {
        self.mark_queue_dirty();
        self.emit(PlayerEvent::QueueChanged(QueueChanged {
            length: self.queue.len(),
            index: self.index,
        }));
    }

    fn emit_position(&mut self) {
        if self.status == Status::Playing
            && self.buffering != Some(true)
            && self.last_position.elapsed() >= POSITION_INTERVAL
        {
            self.emit_position_now();
        }
    }

    fn emit_position_now(&mut self) {
        if self.buffering == Some(true) {
            return;
        }
        self.emit(PlayerEvent::Position(self.position()));
        self.last_position = Instant::now();
    }

    fn emit(&self, event: PlayerEvent) {
        self.publish();
        let _ = self.events.send(event);
    }

    fn position(&self) -> Position {
        let (position_ms, duration_ms) = match self.segments.front() {
            Some(front) => {
                let rate = u64::from(front.format.sample_rate.max(1));
                let frame = self
                    .paused_frame
                    .filter(|_| self.output.is_none())
                    .or_else(|| self.heard_frame())
                    .unwrap_or(0) as u64;
                let position = frame * 1000 / rate;
                let duration = front
                    .total_frames
                    .map(|total| total * 1000 / rate)
                    .unwrap_or(0);
                (position, duration)
            }
            None => self
                .retained
                .map(|position| (position.position_ms, position.duration_ms))
                .unwrap_or((0, 0)),
        };
        Position {
            position_ms,
            duration_ms,
        }
    }

    fn volume_locked(&self) -> bool {
        self.exclusive || self.volume_forced
    }

    fn mark_queue_dirty(&self) {
        self.queue_dirty.set(true);
    }

    fn publish(&self) {
        let snapshot = self.current_snapshot();
        if let Ok(mut shared) = self.shared.snapshot.lock() {
            *shared = snapshot;
        }
        if self.queue_dirty.replace(false) {
            if let Ok(mut queue) = self.shared.queue.lock() {
                queue.tracks.clone_from(&self.queue);
                queue.index = self.index;
                queue.source = self.source.clone();
            }
        }
    }

    fn current_snapshot(&self) -> StatusSnapshot {
        let position = self.position();
        let front = self.segments.front();
        let (volume_locked, volume_lock_reason) = if self.exclusive {
            (Some(true), Some("exclusive".to_string()))
        } else if self.volume_forced {
            (Some(true), Some("forced".to_string()))
        } else {
            (Some(false), None)
        };
        StatusSnapshot {
            status: self.status.as_str().to_string(),
            track_id: self.queue.get(self.index).copied(),
            index: self.index,
            position_ms: position.position_ms,
            duration_ms: position.duration_ms,
            format: front.map(|front| front.format).unwrap_or_default(),
            device: self.device_name.clone(),
            bit_perfect: self.output.is_some() && self.bit_perfect,
            autoplay: self.autoplay,
            repeat: self.repeat.as_str().to_string(),
            volume: self.volume,
            muted: Some(self.muted),
            error: self.error.clone(),
            finished: Vec::new(),
            device_id: self.device_id.clone(),
            mode: self.mode.map(|mode| mode.as_str().to_string()),
            fallback_reason: self.fallback_reason.clone(),
            buffering: self.buffering,
            seq: None,
            source: self.source.clone(),
            quality_tier: front
                .and_then(|front| {
                    resolved_tier(
                        front.served_quality.as_deref(),
                        Some(&front.format),
                        &self.quality,
                    )
                })
                .map(str::to_owned),
            quality_label: front.and_then(|front| {
                resolved_label(
                    front.served_quality.as_deref(),
                    &front.format,
                    &self.quality,
                )
            }),
            quality_requested: Some(self.quality_requested.clone()),
            volume_locked,
            volume_lock_reason,
            volume_forced: Some(self.volume_forced),
            output: self.negotiated.clone().filter(|_| self.output.is_some()),
            converted: self.converted.filter(|_| self.output.is_some()),
            fallback: self.fallback.clone(),
            saved: None,
        }
    }
}

fn seconds_to_frames(seconds: f64, sample_rate: u32) -> usize {
    (seconds.max(0.0) * f64::from(sample_rate)) as usize
}

fn same_format(negotiated: &NegotiatedFormat, source: &AudioFormat) -> bool {
    negotiated.sample_rate == source.sample_rate
        && negotiated.channels == source.channels
        && negotiated.bits == source.bits
        && negotiated.valid_bits == source.valid_bits
}

fn present(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

fn opaque_image_id(value: Option<String>) -> Option<String> {
    present(value).filter(|id| !id.contains("://"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Decoded;
    use crate::resolver::LoadFuture;

    const RATE: u32 = 44_100;
    const FRAMES: usize = 44_100;

    fn tone(level: i16) -> Decoded {
        let mut pcm = Vec::with_capacity(FRAMES * 4);
        for _ in 0..FRAMES * 2 {
            pcm.extend_from_slice(&level.to_le_bytes());
        }
        Decoded {
            sample_rate: RATE,
            channels: 2,
            bits: 16,
            valid_bits: 16,
            pcm,
        }
    }

    struct FakeResolver;

    impl Resolver for FakeResolver {
        fn load(&self, track_id: i64, _quality: &str) -> LoadFuture {
            let level = match track_id {
                1 => 8_000,
                2 => -8_000,
                _ => 16_000,
            };
            Box::pin(async move { Ok(tone(level)) })
        }
    }

    struct RecOutput {
        format: AudioFormat,
        mode: OutputMode,
        record: Arc<Mutex<Vec<u8>>>,
        played: u64,
    }

    impl Output for RecOutput {
        fn format(&self) -> AudioFormat {
            self.format
        }

        fn mode(&self) -> OutputMode {
            self.mode
        }

        fn bit_perfect(&self) -> bool {
            self.mode == OutputMode::Exclusive
        }

        fn negotiated_format(&self) -> Option<NegotiatedFormat> {
            (self.mode == OutputMode::Exclusive).then_some(NegotiatedFormat {
                sample_rate: self.format.sample_rate,
                channels: self.format.channels,
                bits: self.format.bits,
                valid_bits: self.format.valid_bits,
            })
        }

        fn device_id(&self) -> Option<String> {
            None
        }

        fn device_name(&self) -> Option<String> {
            None
        }

        fn fallback(&self) -> Option<crate::output::Fallback> {
            None
        }

        fn write(&mut self, pcm: &[u8]) -> Result<usize, OutputError> {
            // Ritmo de mentira: sem ele a faixa de 1 s acaba antes da
            // pré-carga assíncrona voltar, e nada engata.
            std::thread::sleep(Duration::from_millis(5));
            let frames = pcm.len() / frame_bytes(&self.format).max(1);
            if let Ok(mut record) = self.record.lock() {
                record.extend_from_slice(&pcm[..frames * frame_bytes(&self.format)]);
            }
            self.played += frames as u64;
            Ok(frames)
        }

        fn flush(&mut self) -> Result<(), OutputError> {
            Ok(())
        }

        fn played_frames(&self) -> u64 {
            self.played
        }

        fn pause(&mut self) -> Result<(), OutputError> {
            Ok(())
        }

        fn resume(&mut self) -> Result<(), OutputError> {
            Ok(())
        }

        fn drain(&mut self) {}
    }

    struct RecFactory {
        record: Arc<Mutex<Vec<u8>>>,
        starts: Arc<Mutex<u32>>,
        mode: OutputMode,
    }

    impl OutputFactory for RecFactory {
        fn open(
            &mut self,
            format: AudioFormat,
            _device: Option<&str>,
            mode: OutputMode,
        ) -> Result<Box<dyn Output>, OutputError> {
            if let Ok(mut starts) = self.starts.lock() {
                *starts += 1;
            }
            debug_assert_eq!(mode, self.mode);
            Ok(Box::new(RecOutput {
                format,
                mode,
                record: self.record.clone(),
                played: 0,
            }))
        }

        fn devices(&self) -> Result<Vec<DeviceInfo>, OutputError> {
            Ok(Vec::new())
        }
    }

    fn engine_direct() -> Engine {
        let record = Arc::new(Mutex::new(Vec::new()));
        let factory: SharedFactory = Arc::new(Mutex::new(Box::new(RecFactory {
            record,
            starts: Arc::new(Mutex::new(0)),
            mode: OutputMode::Shared,
        })));
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(empty_snapshot()),
            queue: Mutex::new(QueueView::default()),
            finished: Mutex::new(Vec::new()),
        });
        let (events, _) = broadcast::channel(8);
        let mut engine = Engine::new(
            factory,
            Arc::new(FakeResolver),
            Handle::current(),
            shared,
            events,
        );
        let format = AudioFormat {
            sample_rate: RATE,
            channels: 2,
            bits: 16,
            valid_bits: 16,
        };
        engine.queue = vec![1, 2, 3];
        engine.status = Status::Playing;
        engine.mode = Some(OutputMode::Shared);
        engine.volume = 0.5;
        engine.crossfade_ms = 12_000;
        engine.output = Some(Box::new(RecOutput {
            format,
            mode: OutputMode::Shared,
            record: Arc::new(Mutex::new(Vec::new())),
            played: 0,
        }));
        engine.segments.push_back(Segment {
            index: 0,
            track_id: 1,
            source: Arc::new(Mutex::new(
                Box::new(crate::source::DecodedSource::new(Arc::new(tone(8_000))))
                    as Box<dyn Source>,
            )),
            format,
            total_frames: Some(FRAMES as u64),
            start: 0,
            offset: 0,
            served_quality: None,
        });
        engine.next = NextSlot::Ready(Loaded {
            index: 1,
            track_id: 2,
            source: Arc::new(Mutex::new(
                Box::new(crate::source::DecodedSource::new(Arc::new(tone(-8_000))))
                    as Box<dyn Source>,
            )),
            format,
            total_frames: Some(FRAMES as u64),
            served_quality: None,
        });
        engine
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn engage_hands_over_and_skip_drops_outgoing() {
        let mut engine = engine_direct();
        engine.maybe_crossfade();
        assert!(engine.outgoing.is_some(), "o fim natural engata");
        assert_eq!(engine.segments.front().expect("nova").track_id, 2);
        assert_eq!(engine.index, 1);
        assert_eq!(
            engine.outgoing.as_ref().expect("fade").remaining_frames(),
            FRAMES
        );

        engine.skip();
        assert!(engine.outgoing.is_none(), "o skip derruba o outgoing");
        assert!(engine.limiter.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn engage_refuses_bit_perfect_and_unity_volume() {
        let mut engine = engine_direct();
        engine.bit_perfect = true;
        engine.maybe_crossfade();
        assert!(engine.outgoing.is_none(), "bit-perfect nunca mistura");

        let mut engine = engine_direct();
        engine.volume = 1.0;
        engine.maybe_crossfade();
        assert!(engine.outgoing.is_none(), "volume 1.0 nunca mistura");
    }
}
