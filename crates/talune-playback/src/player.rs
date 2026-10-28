use crate::win::Output;
use crate::{decode, prepare, Decoded, PlayedTrack};
use anyhow::{anyhow, Result};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use talune_api::V1Client;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone)]
pub enum Event {
    StateChanged(Status),
    TrackStarted {
        track_id: i64,
        index: usize,
        sample_rate: u32,
        channels: u16,
        bits: u16,
        valid_bits: u16,
        bit_perfect: bool,
        device: Option<String>,
    },
    TrackEnded {
        track_id: i64,
        seconds: f64,
        completed: bool,
    },
    Position {
        position_ms: u64,
        duration_ms: u64,
    },
    QueueChanged {
        length: usize,
        index: usize,
    },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub status: Status,
    pub track_id: Option<i64>,
    pub index: usize,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub valid_bits: u16,
    pub device: Option<String>,
    pub bit_perfect: bool,
    pub autoplay: bool,
    pub repeat: Repeat,
    pub volume: f32,
    pub error: Option<String>,
    pub finished: Vec<PlayedTrack>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            status: Status::Stopped,
            track_id: None,
            index: 0,
            position_ms: 0,
            duration_ms: 0,
            sample_rate: 0,
            channels: 0,
            bits: 0,
            valid_bits: 0,
            device: None,
            bit_perfect: false,
            autoplay: false,
            repeat: Repeat::Off,
            volume: 1.0,
            error: None,
            finished: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

pub struct Player {
    tx: Sender<Command>,
    snapshot: Arc<Mutex<Snapshot>>,
    events: broadcast::Sender<Event>,
    join: Option<JoinHandle<()>>,
}

enum Command {
    Play {
        tracks: Vec<i64>,
        quality: String,
        device: Option<String>,
        autoplay: bool,
        exclusive: bool,
    },
    Pause,
    Resume,
    Stop,
    Seek(f64),
    Next,
    Jump(usize),
    Append(Vec<i64>),
    SetRepeat(Repeat),
    SetShuffle(u32),
    SetVolume(f32),
    SetDevice(Option<String>),
    SetExclusive(bool),
    Shutdown,
}

impl Player {
    pub fn new(client: V1Client) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        let shared = snapshot.clone();
        let (events, _) = broadcast::channel(64);
        let engine_events = events.clone();
        let join = std::thread::Builder::new()
            .name("talune-player".to_string())
            .spawn(move || engine(client, rx, shared, engine_events))?;
        Ok(Self {
            tx,
            snapshot,
            events,
            join: Some(join),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn play(
        &self,
        tracks: Vec<i64>,
        quality: String,
        device: Option<String>,
        autoplay: bool,
        exclusive: bool,
    ) {
        let _ = self.tx.send(Command::Play {
            tracks,
            quality,
            device,
            autoplay,
            exclusive,
        });
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Command::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(Command::Resume);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Command::Stop);
    }

    pub fn seek(&self, seconds: f64) {
        let _ = self.tx.send(Command::Seek(seconds));
    }

    pub fn next(&self) {
        let _ = self.tx.send(Command::Next);
    }

    pub fn jump(&self, index: usize) {
        let _ = self.tx.send(Command::Jump(index));
    }

    pub fn append(&self, tracks: Vec<i64>) {
        let _ = self.tx.send(Command::Append(tracks));
    }

    pub fn set_repeat(&self, repeat: Repeat) {
        let _ = self.tx.send(Command::SetRepeat(repeat));
    }

    pub fn set_shuffle(&self, seed: u32) {
        let _ = self.tx.send(Command::SetShuffle(seed));
    }

    pub fn set_volume(&self, volume: f32) {
        let _ = self.tx.send(Command::SetVolume(volume.clamp(0.0, 1.0)));
    }

    pub fn set_device(&self, device: Option<String>) {
        let _ = self.tx.send(Command::SetDevice(device));
    }

    pub fn set_exclusive(&self, exclusive: bool) {
        let _ = self.tx.send(Command::SetExclusive(exclusive));
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default()
    }

    pub fn take_finished(&self) -> Vec<PlayedTrack> {
        let mut snapshot = self.snapshot.lock().unwrap();
        std::mem::take(&mut snapshot.finished)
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

struct Engine {
    client: V1Client,
    runtime: tokio::runtime::Runtime,
    queue: Vec<i64>,
    index: usize,
    quality: String,
    device: Option<String>,
    device_name: Option<String>,
    output: Option<Output>,
    decoded: Option<Decoded>,
    frame: usize,
    total_frames: usize,
    status: Status,
    bit_perfect: bool,
    autoplay: bool,
    exclusive: bool,
    finished: Vec<PlayedTrack>,
    error: Option<String>,
    shared: Arc<Mutex<Snapshot>>,
    prefetch: Option<(usize, tokio::task::JoinHandle<Result<Decoded>>)>,
    pending: Option<(usize, Decoded)>,
    repeat: Repeat,
    original: Vec<i64>,
    volume: f32,
    events: broadcast::Sender<Event>,
    last_position_emit: std::time::Instant,
}

fn engine(
    client: V1Client,
    rx: Receiver<Command>,
    shared: Arc<Mutex<Snapshot>>,
    events: broadcast::Sender<Event>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            publish(
                &shared,
                &Snapshot {
                    error: Some(format!("runtime: {error}")),
                    ..Snapshot::default()
                },
            );
            return;
        }
    };
    let mut engine = Engine {
        client,
        runtime,
        queue: Vec::new(),
        index: 0,
        quality: "LOSSLESS".to_string(),
        device: None,
        device_name: None,
        output: None,
        decoded: None,
        frame: 0,
        total_frames: 0,
        status: Status::Stopped,
        bit_perfect: false,
        autoplay: false,
        exclusive: false,
        finished: Vec::new(),
        error: None,
        shared,
        prefetch: None,
        pending: None,
        repeat: Repeat::Off,
        original: Vec::new(),
        volume: 1.0,
        events,
        last_position_emit: std::time::Instant::now(),
    };

    loop {
        match rx.recv() {
            Ok(Command::Shutdown) | Err(_) => break,
            Ok(command) => {
                if let Err(error) = engine.handle(command) {
                    engine.fail(error);
                }
            }
        }
        if engine.status == Status::Playing {
            if let Err(error) = engine.pump(&rx) {
                engine.fail(error);
            }
        }
    }
    engine.shutdown();
}

impl Engine {
    fn handle(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Play {
                tracks,
                quality,
                device,
                autoplay,
                exclusive,
            } => {
                if tracks.is_empty() {
                    return Err(anyhow!("fila vazia"));
                }
                self.stop_output();
                self.queue = tracks;
                self.original = self.queue.clone();
                self.index = 0;
                self.quality = quality;
                self.device = device;
                self.autoplay = autoplay;
                self.exclusive = exclusive;
                if exclusive {
                    self.volume = 1.0;
                }
                self.prefetch = None;
                self.pending = None;
                self.status = Status::Playing;
                self.start_track(0)?;
                self.emit(Event::QueueChanged {
                    length: self.queue.len(),
                    index: 0,
                });
            }
            Command::Pause => {
                if self.status == Status::Playing {
                    if let Some(mut output) = self.output.take() {
                        output.stop();
                        if output.is_exclusive() {
                            let padding = output.current_padding();
                            self.frame = self.frame.saturating_sub(padding);
                        } else {
                            self.output = Some(output);
                        }
                    }
                    self.status = Status::Paused;
                    self.emit(Event::StateChanged(self.status));
                    self.publish();
                }
            }
            Command::Resume => {
                if self.status == Status::Paused {
                    self.status = Status::Playing;
                    if self.output.is_none() {
                        self.open_current_output()?;
                        self.prime_output()?;
                    } else if let Some(output) = self.output.as_mut() {
                        output.start()?;
                    }
                    self.emit(Event::StateChanged(self.status));
                    self.publish();
                }
            }
            Command::Stop => {
                self.record_current();
                self.stop_output();
                self.status = Status::Stopped;
                self.decoded = None;
                self.emit(Event::StateChanged(self.status));
                self.publish();
            }
            Command::Seek(seconds) => {
                self.seek(seconds)?;
                self.emit(Event::Position {
                    position_ms: self.position_ms(),
                    duration_ms: self.duration_ms(),
                });
            }
            Command::Next => self.advance()?,
            Command::Jump(index) => {
                if index < self.queue.len() {
                    self.start_track(index)?;
                    self.emit(Event::QueueChanged {
                        length: self.queue.len(),
                        index,
                    });
                }
            }
            Command::Append(tracks) => {
                if !tracks.is_empty() {
                    self.queue.extend(tracks);
                    self.emit(Event::QueueChanged {
                        length: self.queue.len(),
                        index: self.index,
                    });
                }
            }
            Command::SetRepeat(repeat) => self.repeat = repeat,
            Command::SetShuffle(seed) => self.shuffle_tail(seed),
            Command::SetVolume(volume) => {
                self.volume = if self.exclusive { 1.0 } else { volume };
                self.publish();
            }
            Command::SetDevice(device) => {
                self.device = device;
                self.reopen_current()?;
            }
            Command::SetExclusive(exclusive) => {
                self.exclusive = exclusive;
                if exclusive {
                    self.volume = 1.0;
                }
                self.reopen_current()?;
            }
            Command::Shutdown => {}
        }
        Ok(())
    }

    fn pump(&mut self, rx: &Receiver<Command>) -> Result<()> {
        while self.status == Status::Playing {
            while let Ok(command) = rx.try_recv() {
                if matches!(command, Command::Shutdown) {
                    self.status = Status::Stopped;
                    return Ok(());
                }
                self.handle(command)?;
            }
            if self.status != Status::Playing {
                return Ok(());
            }
            if self.frame >= self.total_frames {
                self.advance()?;
                continue;
            }
            let (available, block, buffer_frames) = {
                let output = self.output.as_ref().ok_or_else(|| anyhow!("sem saída"))?;
                output.wait(50);
                (
                    output.available_frames()?,
                    output.blockalign(),
                    output.buffer_frames(),
                )
            };
            if available == 0 {
                continue;
            }
            let wanted = buffer_frames.min(available);
            let remaining = self.total_frames.saturating_sub(self.frame);
            if remaining < wanted {
                if let Some((next_index, next)) = self.take_ready_next() {
                    let current_format = self
                        .decoded
                        .as_ref()
                        .map(|value| (value.sample_rate, value.channels, value.bits));
                    let next_format = (next.sample_rate, next.channels, next.bits);
                    if current_format == Some(next_format) {
                        let next_total =
                            next.pcm.len() / next.channels as usize / (next.bits as usize / 8);
                        let take_next = (wanted - remaining).min(next_total);
                        let mut data = vec![0u8; wanted * block];
                        if let Some(current) = self.decoded.as_ref() {
                            let start = self.frame * block;
                            let end = start + remaining * block;
                            data[..remaining * block].copy_from_slice(&current.pcm[start..end]);
                        }
                        data[remaining * block..(remaining + take_next) * block]
                            .copy_from_slice(&next.pcm[..take_next * block]);
                        if !self.exclusive {
                            apply_volume(&mut data, next.bits, self.volume);
                        }
                        let output = self.output.as_mut().ok_or_else(|| anyhow!("sem saída"))?;
                        output.write_buffer(&data, wanted)?;
                        output.start()?;
                        self.frame = self.total_frames;
                        self.record_current();
                        self.activate(next_index, next, take_next)?;
                        continue;
                    }
                    self.pending = Some((next_index, next));
                }
            }
            let decoded = self.decoded.as_ref().ok_or_else(|| anyhow!("sem faixa"))?;
            let take = buffer_frames.min(available).min(remaining);
            if !self.exclusive && (self.volume - 1.0).abs() > f32::EPSILON {
                let wanted = buffer_frames.min(available);
                let mut data = vec![0u8; wanted * block];
                let start = self.frame * block;
                let end = start + take * block;
                data[..take * block].copy_from_slice(&decoded.pcm[start..end]);
                apply_volume(&mut data, decoded.bits, self.volume);
                let output = self.output.as_mut().ok_or_else(|| anyhow!("sem saída"))?;
                output.write_buffer(&data, wanted)?;
                output.start()?;
                self.frame += take;
            } else {
                let output = self.output.as_mut().ok_or_else(|| anyhow!("sem saída"))?;
                self.frame =
                    output.write_from(&decoded.pcm, self.frame, self.total_frames, available)?;
                output.start()?;
            }
            self.publish();
            if self.last_position_emit.elapsed() >= std::time::Duration::from_secs(1) {
                self.emit(Event::Position {
                    position_ms: self.position_ms(),
                    duration_ms: self.duration_ms(),
                });
                self.last_position_emit = std::time::Instant::now();
            }
        }
        Ok(())
    }

    fn start_track(&mut self, index: usize) -> Result<()> {
        let decoded = self.fetch_decoded(index)?;
        self.activate(index, decoded, 0)
    }

    fn fetch_decoded(&mut self, index: usize) -> Result<Decoded> {
        let track_id = *self
            .queue
            .get(index)
            .ok_or_else(|| anyhow!("índice fora da fila"))?;
        if let Some((pending_index, decoded)) = self.pending.take() {
            if pending_index == index {
                return Ok(decoded);
            }
            self.pending = Some((pending_index, decoded));
        }
        if let Some((prefetched, handle)) = self.prefetch.take() {
            if prefetched == index {
                return self
                    .runtime
                    .block_on(handle)
                    .map_err(|error| anyhow!("prefetch: {error}"))?;
            }
        }
        let path = self
            .runtime
            .block_on(prepare(&self.client, track_id, &self.quality))?;
        decode(&path)
    }

    fn open_output(&self, decoded: &Decoded) -> Result<Output> {
        let mut last_error = None;
        for attempt in 0..6 {
            match Output::open(decoded, self.device.as_deref(), self.exclusive) {
                Ok(output) => return Ok(output),
                Err(error) => {
                    last_error = Some(error);
                    if attempt < 5 {
                        std::thread::sleep(std::time::Duration::from_millis(80));
                    }
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow!("saída de áudio indisponível")))
    }

    fn apply_output(&mut self, output: Output, format: (u32, u16, u16), valid_bits: u16) {
        self.bit_perfect =
            output.is_exclusive() && output.format() == format && output.valid_bits() == valid_bits;
        self.device_name = Some(output.device_name().to_string());
        self.output = Some(output);
    }

    fn open_decoded(&mut self, decoded: &Decoded) -> Result<()> {
        let output = self.open_output(decoded)?;
        let format = (decoded.sample_rate, decoded.channels, decoded.bits);
        self.apply_output(output, format, decoded.valid_bits);
        Ok(())
    }

    fn open_current_output(&mut self) -> Result<()> {
        let (output, format, valid_bits) = {
            let decoded = self.decoded.as_ref().ok_or_else(|| anyhow!("sem faixa"))?;
            (
                self.open_output(decoded)?,
                (decoded.sample_rate, decoded.channels, decoded.bits),
                decoded.valid_bits,
            )
        };
        self.apply_output(output, format, valid_bits);
        Ok(())
    }

    fn prime_output(&mut self) -> Result<()> {
        let available = self
            .output
            .as_ref()
            .ok_or_else(|| anyhow!("sem saída"))?
            .available_frames()?;
        let frame = {
            let decoded = self.decoded.as_ref().ok_or_else(|| anyhow!("sem faixa"))?;
            let output = self.output.as_mut().ok_or_else(|| anyhow!("sem saída"))?;
            output.write_from(&decoded.pcm, self.frame, self.total_frames, available)?
        };
        self.frame = frame;
        if self.status == Status::Playing {
            self.output
                .as_mut()
                .ok_or_else(|| anyhow!("sem saída"))?
                .start()?;
        }
        Ok(())
    }

    fn reopen_current(&mut self) -> Result<()> {
        if self.status == Status::Stopped || self.decoded.is_none() {
            self.publish();
            return Ok(());
        }
        let paused = self.status == Status::Paused;
        if let Some(mut output) = self.output.take() {
            let padding = output.current_padding();
            self.frame = self.frame.saturating_sub(padding);
            output.stop();
        }
        self.bit_perfect = false;
        if !paused {
            self.open_current_output()?;
            self.prime_output()?;
        }
        self.publish();
        Ok(())
    }

    fn activate(&mut self, index: usize, decoded: Decoded, start_frame: usize) -> Result<()> {
        let track_id = *self
            .queue
            .get(index)
            .ok_or_else(|| anyhow!("índice fora da fila"))?;
        let format = (decoded.sample_rate, decoded.channels, decoded.bits);
        let needs_open = self
            .output
            .as_ref()
            .map(|output| output.format() != format)
            .unwrap_or(true);
        if needs_open {
            self.stop_output();
            self.open_decoded(&decoded)?;
        }
        self.total_frames =
            decoded.pcm.len() / decoded.channels as usize / (decoded.bits as usize / 8);
        self.decoded = Some(decoded);
        self.frame = start_frame.min(self.total_frames);
        self.index = index;
        self.status = Status::Playing;
        self.error = None;
        self.spawn_prefetch();
        self.emit(Event::TrackStarted {
            track_id,
            index,
            sample_rate: self
                .decoded
                .as_ref()
                .map(|value| value.sample_rate)
                .unwrap_or(0),
            channels: self
                .decoded
                .as_ref()
                .map(|value| value.channels)
                .unwrap_or(0),
            bits: self.decoded.as_ref().map(|value| value.bits).unwrap_or(0),
            valid_bits: self
                .decoded
                .as_ref()
                .map(|value| value.valid_bits)
                .unwrap_or(0),
            bit_perfect: self.bit_perfect,
            device: self.device_name.clone(),
        });
        self.publish();
        Ok(())
    }

    fn shuffle_tail(&mut self, seed: u32) {
        use rand::seq::SliceRandom;
        use rand::SeedableRng;
        let start = self.index + 1;
        if start >= self.queue.len() {
            return;
        }
        let mut tail = self.queue[start..].to_vec();
        tail.shuffle(&mut rand::rngs::StdRng::seed_from_u64(seed as u64));
        self.queue.truncate(start);
        self.queue.extend(tail);
        self.emit(Event::QueueChanged {
            length: self.queue.len(),
            index: self.index,
        });
    }

    fn take_ready_next(&mut self) -> Option<(usize, Decoded)> {
        if let Some(pending) = self.pending.take() {
            return Some(pending);
        }
        let ready = self
            .prefetch
            .as_ref()
            .map(|(_, handle)| handle.is_finished())
            .unwrap_or(false);
        if !ready {
            return None;
        }
        let (index, handle) = self.prefetch.take()?;
        match self.runtime.block_on(handle) {
            Ok(Ok(decoded)) => Some((index, decoded)),
            _ => None,
        }
    }

    fn spawn_prefetch(&mut self) {
        self.prefetch = None;
        let Some(track_id) = self.queue.get(self.index + 1).copied() else {
            return;
        };
        let client = self.client.clone();
        let quality = self.quality.clone();
        let handle = self.runtime.spawn(async move {
            let path = prepare(&client, track_id, &quality).await?;
            tokio::task::spawn_blocking(move || decode(&path))
                .await
                .map_err(|error| anyhow!("decode task: {error}"))?
        });
        self.prefetch = Some((self.index + 1, handle));
    }

    fn seek(&mut self, seconds: f64) -> Result<()> {
        let rate = self
            .decoded
            .as_ref()
            .ok_or_else(|| anyhow!("sem faixa"))?
            .sample_rate;
        let frame = (seconds.max(0.0) * rate as f64) as usize;
        self.frame = frame.min(self.total_frames);
        self.reopen_output()?;
        if self.status == Status::Playing {
            if let Some(output) = self.output.as_mut() {
                output.start()?;
            }
        }
        self.publish();
        Ok(())
    }

    fn reopen_output(&mut self) -> Result<()> {
        let device = self.device.clone();
        let format = {
            let decoded = self.decoded.as_ref().ok_or_else(|| anyhow!("sem faixa"))?;
            (decoded.sample_rate, decoded.channels, decoded.bits)
        };
        self.stop_output();
        let decoded = self.decoded.as_ref().ok_or_else(|| anyhow!("sem faixa"))?;
        let opened = Output::open(decoded, device.as_deref(), self.exclusive)?;
        self.bit_perfect = opened.is_exclusive()
            && opened.format() == format
            && opened.valid_bits() == decoded.valid_bits;
        self.device = Some(opened.device_name().to_string());
        self.output = Some(opened);
        Ok(())
    }

    fn advance(&mut self) -> Result<()> {
        let decoded = self.decoded.as_ref();
        let track_id = self.queue.get(self.index).copied();
        if let (Some(track_id), Some(decoded)) = (track_id, decoded) {
            let ended = PlayedTrack {
                track_id,
                seconds: self.frame as f64 / decoded.sample_rate as f64,
                completed: self.frame >= self.total_frames,
            };
            self.emit(Event::TrackEnded {
                track_id: ended.track_id,
                seconds: ended.seconds,
                completed: ended.completed,
            });
            self.finished.push(ended);
        }
        if self.repeat == Repeat::One {
            return self.start_track(self.index);
        }
        let next = self.index + 1;
        if next < self.queue.len() {
            self.start_track(next)?;
        } else if self.repeat == Repeat::All {
            self.start_track(0)?;
        } else if self.autoplay {
            self.autoplay_more()?;
        } else {
            self.stop_output();
            self.status = Status::Stopped;
            self.emit(Event::StateChanged(self.status));
            self.publish();
        }
        Ok(())
    }

    fn autoplay_more(&mut self) -> Result<()> {
        let Some(seed) = self.queue.last().copied() else {
            return Ok(());
        };
        let ids = match self.runtime.block_on(self.client.track_radio(seed, 20)) {
            Ok(ids) => ids,
            Err(error) => {
                self.error = Some(format!("autoplay: {error}"));
                self.stop_output();
                self.status = Status::Stopped;
                self.publish();
                return Ok(());
            }
        };
        let fresh: Vec<i64> = ids
            .into_iter()
            .filter(|id| !self.queue.contains(id))
            .collect();
        if fresh.is_empty() {
            self.stop_output();
            self.status = Status::Stopped;
            self.publish();
            return Ok(());
        }
        let next = self.queue.len();
        self.queue.extend(fresh);
        self.start_track(next)
    }

    fn record_current(&mut self) {
        if let (Some(track_id), Some(decoded)) =
            (self.queue.get(self.index).copied(), self.decoded.as_ref())
        {
            if self.frame > 0 {
                self.finished.push(PlayedTrack {
                    track_id,
                    seconds: self.frame as f64 / decoded.sample_rate as f64,
                    completed: self.frame >= self.total_frames,
                });
            }
        }
    }

    fn stop_output(&mut self) {
        if let Some(mut output) = self.output.take() {
            output.stop();
            output.drain();
        }
    }

    fn shutdown(&mut self) {
        self.stop_output();
        self.status = Status::Stopped;
        self.publish();
    }

    fn fail(&mut self, error: anyhow::Error) {
        self.error = Some(error.to_string());
        self.emit(Event::Error(error.to_string()));
        self.stop_output();
        self.status = Status::Stopped;
        self.publish();
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn position_ms(&self) -> u64 {
        match self.decoded.as_ref() {
            Some(decoded) if decoded.sample_rate > 0 => {
                let padding = self
                    .output
                    .as_ref()
                    .map(|output| output.current_padding())
                    .unwrap_or(0);
                let played = self.frame.saturating_sub(padding);
                (played as u64 * 1000) / decoded.sample_rate as u64
            }
            _ => 0,
        }
    }

    fn duration_ms(&self) -> u64 {
        match self.decoded.as_ref() {
            Some(decoded) if decoded.sample_rate > 0 => {
                (self.total_frames as u64 * 1000) / decoded.sample_rate as u64
            }
            _ => 0,
        }
    }

    fn publish(&self) {
        let position_ms = self.position_ms();
        let duration_ms = self.duration_ms();
        let snapshot = Snapshot {
            status: self.status,
            track_id: self.queue.get(self.index).copied(),
            index: self.index,
            position_ms,
            duration_ms,
            sample_rate: self
                .decoded
                .as_ref()
                .map(|value| value.sample_rate)
                .unwrap_or(0),
            channels: self
                .decoded
                .as_ref()
                .map(|value| value.channels)
                .unwrap_or(0),
            bits: self.decoded.as_ref().map(|value| value.bits).unwrap_or(0),
            valid_bits: self
                .decoded
                .as_ref()
                .map(|value| value.valid_bits)
                .unwrap_or(0),
            device: self.device_name.clone(),
            bit_perfect: self.bit_perfect,
            autoplay: self.autoplay,
            repeat: self.repeat,
            volume: self.volume,
            error: self.error.clone(),
            finished: self.finished.clone(),
        };
        publish(&self.shared, &snapshot);
    }
}

fn apply_volume(data: &mut [u8], bits: u16, volume: f32) {
    if (volume - 1.0).abs() <= f32::EPSILON {
        return;
    }
    if bits <= 16 {
        for chunk in data.as_chunks_mut::<2>().0 {
            let sample = i16::from_le_bytes([chunk[0], chunk[1]]);
            let scaled = (sample as f32 * volume).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            chunk.copy_from_slice(&scaled.to_le_bytes());
        }
    } else {
        for chunk in data.as_chunks_mut::<4>().0 {
            let sample = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let scaled =
                (sample as f64 * volume as f64).clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            chunk.copy_from_slice(&scaled.to_le_bytes());
        }
    }
}

fn publish(shared: &Arc<Mutex<Snapshot>>, snapshot: &Snapshot) {
    if let Ok(mut value) = shared.lock() {
        *value = snapshot.clone();
    }
}
