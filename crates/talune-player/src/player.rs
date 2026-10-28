use crate::audio::{apply_volume, AudioFormat, Decoded};
use crate::event::PlayerEvent;
use crate::output::{Output, OutputError, OutputFactory, OutputMode};
use crate::resolver::Resolver;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use talune_protocol::payloads::{
    DeviceInfo, DeviceLost, DeviceRecovered, ErrorEvent, FinishedTrack, OutputFallback,
    PlaybackState, Position, QueueChanged, StatusSnapshot, TrackEnded, TrackStarted,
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
const EVENT_CAPACITY: usize = 256;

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
    pub quality: String,
    pub device: Option<String>,
    pub autoplay: bool,
    pub exclusive: bool,
    pub start_seconds: f64,
    pub max_seconds: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueView {
    pub tracks: Vec<i64>,
    pub index: usize,
}

enum Command {
    Play(PlayRequest),
    Pause,
    Resume,
    Stop,
    Seek(f64),
    Next,
    Jump(usize),
    Append(Vec<i64>),
    SetQueue { tracks: Vec<i64>, index: usize },
    SetRepeat(Repeat),
    SetShuffle(u32),
    SetVolume(f32),
    SetDevice(Option<String>),
    SetExclusive(bool),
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
        self.send(Command::Play(request));
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    pub fn resume(&self) {
        self.send(Command::Resume);
    }

    pub fn stop(&self) {
        self.send(Command::Stop);
    }

    pub fn seek(&self, seconds: f64) {
        self.send(Command::Seek(seconds));
    }

    pub fn next(&self) {
        self.send(Command::Next);
    }

    pub fn jump(&self, index: usize) {
        self.send(Command::Jump(index));
    }

    pub fn append(&self, tracks: Vec<i64>) {
        self.send(Command::Append(tracks));
    }

    pub fn set_queue(&self, tracks: Vec<i64>, index: usize) {
        self.send(Command::SetQueue { tracks, index });
    }

    pub fn set_repeat(&self, repeat: Repeat) {
        self.send(Command::SetRepeat(repeat));
    }

    pub fn set_shuffle(&self, seed: u32) {
        self.send(Command::SetShuffle(seed));
    }

    pub fn set_volume(&self, volume: f32) {
        self.send(Command::SetVolume(volume.clamp(0.0, 1.0)));
    }

    pub fn set_device(&self, device: Option<String>) {
        self.send(Command::SetDevice(device));
    }

    pub fn set_exclusive(&self, exclusive: bool) {
        self.send(Command::SetExclusive(exclusive));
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
        error: None,
        finished: Vec::new(),
        device_id: None,
        mode: None,
        fallback_reason: None,
    }
}

#[derive(Clone)]
struct Segment {
    index: usize,
    track_id: i64,
    decoded: Arc<Decoded>,
    start: u64,
    offset: usize,
}

#[derive(Clone)]
struct Loaded {
    index: usize,
    track_id: i64,
    decoded: Arc<Decoded>,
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
        result: anyhow::Result<Decoded>,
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
    device: Option<String>,
    exclusive: bool,
    autoplay: bool,
    radio_loading: bool,
    radio_exhausted: bool,
    skip_after_radio: bool,
    next_failed: bool,
    repeat: Repeat,
    volume: f32,
    status: Status,
    output: Option<Box<dyn Output>>,
    segments: VecDeque<Segment>,
    enqueued: u64,
    write_frame: usize,
    loading_current: bool,
    next: NextSlot,
    paused_frame: Option<usize>,
    recovery: Option<Recovery>,
    limit_ms: Option<u64>,
    heard_ms: u64,
    last_played: u64,
    error: Option<String>,
    bit_perfect: bool,
    device_id: Option<String>,
    device_name: Option<String>,
    mode: Option<OutputMode>,
    fallback_reason: Option<String>,
    last_position: Instant,
    scratch: Vec<u8>,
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
            device: None,
            exclusive: false,
            autoplay: false,
            radio_loading: false,
            radio_exhausted: false,
            skip_after_radio: false,
            next_failed: false,
            repeat: Repeat::Off,
            volume: 1.0,
            status: Status::Stopped,
            output: None,
            segments: VecDeque::new(),
            enqueued: 0,
            write_frame: 0,
            loading_current: false,
            next: NextSlot::Idle,
            paused_frame: None,
            recovery: None,
            limit_ms: None,
            heard_ms: 0,
            last_played: 0,
            error: None,
            bit_perfect: false,
            device_id: None,
            device_name: None,
            mode: None,
            fallback_reason: None,
            last_position: Instant::now(),
            scratch: Vec::new(),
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
            self.publish();
        }
        self.close_output();
    }

    fn writing(&self) -> bool {
        self.status == Status::Playing && self.output.is_some() && self.recovery.is_none()
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Play(request) => self.play(request),
            Command::Pause => self.pause(),
            Command::Resume => self.resume(),
            Command::Stop => self.stop(),
            Command::Seek(seconds) => self.seek(seconds),
            Command::Next => self.skip(),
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
            Command::SetQueue { tracks, index } => self.set_queue(tracks, index),
            Command::SetRepeat(repeat) => {
                self.repeat = repeat;
                self.reset_next();
            }
            Command::SetShuffle(seed) => self.shuffle_tail(seed),
            Command::SetVolume(volume) => {
                self.volume = if self.exclusive { 1.0 } else { volume };
            }
            Command::SetDevice(device) => {
                self.device = device;
                self.reopen_heard();
            }
            Command::SetExclusive(exclusive) => {
                self.exclusive = exclusive;
                if exclusive {
                    self.volume = 1.0;
                }
                self.reopen_heard();
            }
            Command::Shutdown => {}
        }
    }

    fn play(&mut self, request: PlayRequest) {
        if request.tracks.is_empty() {
            self.report(error_codes::QUEUE_EMPTY, "fila vazia");
            return;
        }
        self.queue = request.tracks;
        self.quality = request.quality;
        self.device = request.device;
        self.autoplay = request.autoplay;
        self.radio_exhausted = false;
        self.skip_after_radio = false;
        self.exclusive = request.exclusive;
        if self.exclusive {
            self.volume = 1.0;
        }
        self.limit_ms = request
            .max_seconds
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds * 1000);
        self.heard_ms = 0;
        self.reset_next();
        self.start_track(0, request.start_seconds);
        self.emit_queue();
    }

    fn start_track(&mut self, index: usize, start_seconds: f64) {
        let Some(track_id) = self.queue.get(index).copied() else {
            return;
        };
        let ready = match std::mem::replace(&mut self.next, NextSlot::Idle) {
            NextSlot::Ready(loaded) if loaded.index == index && loaded.track_id == track_id => {
                Some(loaded.decoded)
            }
            NextSlot::Loading { task, .. } => {
                task.abort();
                None
            }
            _ => None,
        };
        let reuse = ready.or_else(|| {
            self.segments
                .iter()
                .find(|segment| segment.track_id == track_id)
                .map(|segment| segment.decoded.clone())
        });
        self.close_output();
        self.generation += 1;
        self.segments.clear();
        self.recovery = None;
        self.paused_frame = None;
        self.index = index;
        self.error = None;
        self.next_failed = false;
        self.set_status(Status::Playing);
        match reuse {
            Some(decoded) => self.begin_current(index, track_id, decoded, start_seconds),
            None => {
                self.loading_current = true;
                self.spawn_track(LoadKind::Current { start_seconds }, index, track_id);
            }
        }
    }

    fn spawn_track(&self, kind: LoadKind, index: usize, track_id: i64) -> TaskHandle<()> {
        let resolver = self.resolver.clone();
        let quality = self.quality.clone();
        let tx = self.loads_tx.clone();
        let generation = self.generation;
        self.runtime.spawn(async move {
            let result = resolver.load(track_id, &quality).await;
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
                                Ok(decoded) => self.begin_current(
                                    index,
                                    track_id,
                                    Arc::new(decoded),
                                    start_seconds,
                                ),
                                Err(error) => {
                                    self.fail(error_codes::PLAYBACK_FAILED, &error.to_string())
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
        decoded: Arc<Decoded>,
        start_seconds: f64,
    ) {
        self.loading_current = false;
        if decoded.frames() == 0 {
            self.fail(error_codes::DECODE_FAILED, "faixa sem amostras");
            return;
        }
        let frame = seconds_to_frames(start_seconds, decoded.sample_rate).min(decoded.frames());
        self.segments.clear();
        self.segments.push_back(Segment {
            index,
            track_id,
            decoded,
            start: 0,
            offset: frame,
        });
        self.write_frame = frame;
        self.index = index;
        if self.status == Status::Paused {
            self.paused_frame = Some(frame);
            self.emit_started();
            self.preload();
            return;
        }
        if self.open_for_front() {
            self.emit_started();
            self.preload();
        }
    }

    fn next_loaded(&mut self, index: usize, track_id: i64, result: anyhow::Result<Decoded>) {
        let expected = matches!(
            &self.next,
            NextSlot::Loading { index: slot, track_id: id, .. } if *slot == index && *id == track_id
        );
        if !expected {
            return;
        }
        match result {
            Ok(decoded) if decoded.frames() > 0 => {
                self.next = NextSlot::Ready(Loaded {
                    index,
                    track_id,
                    decoded: Arc::new(decoded),
                });
            }
            Ok(_) => {
                self.next = NextSlot::Idle;
                self.next_failed = true;
                self.report(error_codes::DECODE_FAILED, "faixa sem amostras");
            }
            Err(error) => {
                self.next = NextSlot::Idle;
                self.next_failed = true;
                self.report(error_codes::PLAYBACK_FAILED, &error.to_string());
            }
        }
    }

    fn following(&self, index: usize) -> Option<usize> {
        if self.queue.is_empty() {
            return None;
        }
        match self.repeat {
            Repeat::One => Some(index),
            _ if index + 1 < self.queue.len() => Some(index + 1),
            Repeat::All => Some(0),
            Repeat::Off => None,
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
        if back.track_id == track_id {
            let loaded = Loaded {
                index: target,
                track_id,
                decoded: back.decoded.clone(),
            };
            self.replace_next(NextSlot::Ready(loaded));
            return;
        }
        let task = self.spawn_track(LoadKind::Next, target, track_id);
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
        let Some(back) = self.segments.back().cloned() else {
            std::thread::sleep(STARVED_WAIT);
            return;
        };
        if self.write_frame < back.decoded.frames() {
            self.write_from(&back);
            return;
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

    fn write_from(&mut self, back: &Segment) {
        let frame_bytes = back.decoded.frame_bytes();
        let end = (self.write_frame + WRITE_CHUNK_FRAMES).min(back.decoded.frames());
        let range = self.write_frame * frame_bytes..end * frame_bytes;
        let scaled =
            self.mode == Some(OutputMode::Shared) && (self.volume - 1.0).abs() > f32::EPSILON;
        let Some(output) = self.output.as_mut() else {
            return;
        };
        let result = if scaled {
            self.scratch.clear();
            self.scratch.extend_from_slice(&back.decoded.pcm[range]);
            apply_volume(&mut self.scratch, back.decoded.bits, self.volume);
            output.write(&self.scratch)
        } else {
            output.write(&back.decoded.pcm[range])
        };
        match result {
            Ok(frames) => {
                self.write_frame += frames;
                self.enqueued += frames as u64;
            }
            Err(error) => self.output_failed(error),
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
            NextSlot::Ready(loaded)
                if loaded.index == target && loaded.decoded.format() == back.decoded.format() =>
            {
                loaded.clone()
            }
            _ => return false,
        };
        self.next = NextSlot::Idle;
        self.segments.push_back(Segment {
            index: loaded.index,
            track_id: loaded.track_id,
            decoded: loaded.decoded,
            start: self.enqueued,
            offset: 0,
        });
        self.write_frame = 0;
        self.preload();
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
                let rate = u64::from(front.decoded.sample_rate.max(1));
                self.heard_ms += delta * 1000 / rate;
            }
        }
        while self.segments.len() >= 2 && played >= self.segments[1].start {
            if let Some(front) = self.segments.pop_front() {
                self.finish(&front, front.decoded.frames(), true);
            }
            if let Some(front) = self.segments.front() {
                self.index = front.index;
            }
            self.emit_started();
        }
        if let Some(limit) = self.limit_ms {
            if self.heard_ms >= limit {
                self.stop();
                return;
            }
        }
        let finished = match self.segments.back() {
            Some(back) => {
                self.segments.len() == 1
                    && self.write_frame >= back.decoded.frames()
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
                self.finish(&front, front.decoded.frames(), true);
                self.close_output();
                self.segments.clear();
                self.segments.push_back(Segment {
                    index: loaded.index,
                    track_id: loaded.track_id,
                    decoded: loaded.decoded,
                    start: 0,
                    offset: 0,
                });
                self.index = loaded.index;
                self.write_frame = 0;
                if self.open_for_front() {
                    self.emit_started();
                    self.preload();
                }
            }
            (None, Some(target)) if self.next_failed => {
                self.finish(&front, front.decoded.frames(), true);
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
                self.finish(&front, front.decoded.frames(), true);
                if let Some(output) = self.output.as_mut() {
                    output.drain();
                }
                self.close_output();
                self.segments.clear();
                self.set_status(Status::Stopped);
            }
        }
    }

    fn finish(&mut self, segment: &Segment, frames: usize, completed: bool) {
        let rate = f64::from(segment.decoded.sample_rate.max(1));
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
        let heard = played.saturating_sub(front.start) as usize;
        Some((front.offset + heard).min(front.decoded.frames()))
    }

    fn rebase(&mut self, frame: usize) {
        let Some(mut front) = self.segments.pop_front() else {
            return;
        };
        if let Some(later) = self.segments.pop_front() {
            self.replace_next(NextSlot::Ready(Loaded {
                index: later.index,
                track_id: later.track_id,
                decoded: later.decoded,
            }));
        }
        self.segments.clear();
        front.start = 0;
        front.offset = frame.min(front.decoded.frames());
        self.write_frame = front.offset;
        self.index = front.index;
        self.segments.push_back(front);
    }

    fn pause(&mut self) {
        if self.status != Status::Playing {
            return;
        }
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
            self.rebase(frame);
            self.close_output();
            self.paused_frame = Some(frame);
        }
        self.set_status(Status::Paused);
    }

    fn resume(&mut self) {
        if self.status != Status::Paused {
            return;
        }
        self.set_status(Status::Playing);
        if self.loading_current || self.segments.is_empty() {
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
        self.rebase(frame);
        self.open_for_front();
    }

    fn stop(&mut self) {
        if let (Some(front), Some(frame)) = (self.segments.front().cloned(), self.heard_frame()) {
            if frame > 0 {
                self.finish(&front, frame, frame >= front.decoded.frames());
            }
        }
        self.clear_playback();
        self.set_status(Status::Stopped);
    }

    fn clear_playback(&mut self) {
        self.generation += 1;
        self.reset_next();
        self.segments.clear();
        self.close_output();
        self.recovery = None;
        self.paused_frame = None;
        self.loading_current = false;
        self.limit_ms = None;
        self.skip_after_radio = false;
    }

    fn skip(&mut self) {
        let Some(front) = self.segments.front().cloned() else {
            return;
        };
        let frame = self.heard_frame().unwrap_or(0);
        match self.following(front.index) {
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

    fn seek(&mut self, seconds: f64) {
        let Some(front) = self.segments.front() else {
            return;
        };
        let frame =
            seconds_to_frames(seconds, front.decoded.sample_rate).min(front.decoded.frames());
        self.rebase(frame);
        self.close_output();
        if self.status == Status::Playing {
            self.open_for_front();
        } else {
            self.paused_frame = Some(frame);
        }
        self.emit(PlayerEvent::Position(self.position()));
    }

    fn reopen_heard(&mut self) {
        if self.segments.is_empty() {
            return;
        }
        let frame = self.heard_frame().unwrap_or(0);
        self.rebase(frame);
        self.close_output();
        if self.status == Status::Playing && self.recovery.is_none() {
            self.open_for_front();
        } else {
            self.paused_frame = Some(frame);
        }
    }

    fn set_queue(&mut self, tracks: Vec<i64>, index: usize) {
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
            self.preload();
        } else if self.status == Status::Stopped {
            self.index = index;
        } else {
            self.start_track(index, 0.0);
        }
        self.emit_queue();
    }

    fn shuffle_tail(&mut self, seed: u32) {
        use rand::seq::SliceRandom;
        use rand::SeedableRng;
        let start = self.index + 1;
        if start >= self.queue.len() {
            return;
        }
        let mut tail = self.queue[start..].to_vec();
        tail.shuffle(&mut rand::rngs::StdRng::seed_from_u64(u64::from(seed)));
        self.queue.truncate(start);
        self.queue.extend(tail);
        self.reset_next();
        self.preload();
        self.emit_queue();
    }

    fn open_for_front(&mut self) -> bool {
        let Some(format) = self.segments.front().map(|front| front.decoded.format()) else {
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
        if output.mode() != requested {
            if let Some((code, message)) = fallback {
                self.fallback_reason = Some(message.clone());
                self.emit(PlayerEvent::OutputFallback(OutputFallback {
                    requested_mode: requested.as_str().to_string(),
                    mode: output.mode().as_str().to_string(),
                    code: code.to_string(),
                    message,
                }));
            }
        }
        self.bit_perfect = output.bit_perfect();
        self.device_id = output.device_id();
        self.device_name = output.device_name();
        self.mode = Some(output.mode());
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
                self.rebase(frame);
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
        let Some(format) = self.segments.front().map(|front| front.decoded.format()) else {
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
                self.rebase(frame);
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
            self.status = status;
            self.emit(PlayerEvent::State(PlaybackState {
                status: status.as_str().to_string(),
            }));
        }
    }

    fn emit_started(&self) {
        let Some(front) = self.segments.front() else {
            return;
        };
        self.emit(PlayerEvent::TrackStarted(TrackStarted {
            track_id: front.track_id,
            index: front.index,
            format: front.decoded.format(),
            bit_perfect: self.bit_perfect,
            device: self.device_name.clone(),
            device_id: self.device_id.clone(),
            mode: self.mode.map(|mode| mode.as_str().to_string()),
        }));
    }

    fn emit_queue(&self) {
        self.emit(PlayerEvent::QueueChanged(QueueChanged {
            length: self.queue.len(),
            index: self.index,
        }));
    }

    fn emit_position(&mut self) {
        if self.status == Status::Playing && self.last_position.elapsed() >= POSITION_INTERVAL {
            self.emit(PlayerEvent::Position(self.position()));
            self.last_position = Instant::now();
        }
    }

    fn emit(&self, event: PlayerEvent) {
        let _ = self.events.send(event);
    }

    fn position(&self) -> Position {
        let (position_ms, duration_ms) = match self.segments.front() {
            Some(front) => {
                let rate = u64::from(front.decoded.sample_rate.max(1));
                let frame = self
                    .paused_frame
                    .filter(|_| self.output.is_none())
                    .or_else(|| self.heard_frame())
                    .unwrap_or(0) as u64;
                (
                    frame * 1000 / rate,
                    front.decoded.frames() as u64 * 1000 / rate,
                )
            }
            None => (0, 0),
        };
        Position {
            position_ms,
            duration_ms,
        }
    }

    fn publish(&self) {
        let position = self.position();
        let front = self.segments.front();
        let snapshot = StatusSnapshot {
            status: self.status.as_str().to_string(),
            track_id: self.queue.get(self.index).copied(),
            index: self.index,
            position_ms: position.position_ms,
            duration_ms: position.duration_ms,
            format: front
                .map(|front| front.decoded.format())
                .unwrap_or_default(),
            device: self.device_name.clone(),
            bit_perfect: self.bit_perfect && self.output.is_some(),
            autoplay: self.autoplay,
            repeat: self.repeat.as_str().to_string(),
            volume: self.volume,
            error: self.error.clone(),
            finished: Vec::new(),
            device_id: self.device_id.clone(),
            mode: self.mode.map(|mode| mode.as_str().to_string()),
            fallback_reason: self.fallback_reason.clone(),
        };
        if let Ok(mut shared) = self.shared.snapshot.lock() {
            *shared = snapshot;
        }
        if let Ok(mut queue) = self.shared.queue.lock() {
            queue.tracks.clone_from(&self.queue);
            queue.index = self.index;
        }
    }
}

fn seconds_to_frames(seconds: f64, sample_rate: u32) -> usize {
    (seconds.max(0.0) * f64::from(sample_rate)) as usize
}
