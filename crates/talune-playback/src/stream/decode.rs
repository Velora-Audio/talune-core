use crate::Decoded;
use anyhow::{anyhow, Result};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};
use talune_player::{AudioFormat, Pull, SourceError};

pub struct PcmDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: TimeBase,
    audio: AudioFormat,
    output_bits: u16,
    total_frames: Option<u64>,
    samples16: Vec<i16>,
    samples32: Vec<i32>,
}

impl PcmDecoder {
    pub fn open<R: MediaSource + 'static>(source: R, hint: Option<&str>) -> Result<Self> {
        let stream = MediaSourceStream::new(Box::new(source), Default::default());
        let mut probe_hint = Hint::new();
        if let Some(extension) = hint {
            probe_hint.with_extension(extension);
        }
        let format = symphonia::default::get_probe().probe(
            &probe_hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )?;

        let track = format
            .tracks()
            .iter()
            .find(|track| {
                track
                    .codec_params
                    .as_ref()
                    .map(|params| params.is_audio())
                    .unwrap_or(false)
            })
            .cloned()
            .ok_or_else(|| anyhow!("faixa de áudio não encontrada"))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or_else(|| anyhow!("parâmetros de áudio ausentes"))?;
        let sample_rate = params
            .sample_rate
            .ok_or_else(|| anyhow!("sample rate ausente"))?;
        let channels = params
            .channels
            .as_ref()
            .map(|channels| channels.count() as u16)
            .unwrap_or(2);
        let source_bits = params.bits_per_sample.unwrap_or(16);
        let output_bits: u16 = if source_bits <= 16 { 16 } else { 32 };
        let valid_bits = source_bits.min(u32::from(output_bits)) as u16;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())?;

        Ok(Self {
            format,
            decoder,
            track_id: track.id,
            time_base: track
                .time_base
                .or_else(|| TimeBase::try_new(1, sample_rate.max(1)))
                .unwrap_or_default(),
            audio: AudioFormat {
                sample_rate,
                channels,
                bits: output_bits,
                valid_bits,
            },
            output_bits,
            total_frames: track.num_frames.filter(|frames| *frames > 0),
            samples16: Vec::new(),
            samples32: Vec::new(),
        })
    }

    pub fn format(&self) -> AudioFormat {
        self.audio
    }

    pub fn total_frames(&self) -> Option<u64> {
        self.total_frames
    }

    pub fn seek_to(&mut self, frame: u64) -> Result<u64> {
        let rate = u64::from(self.audio.sample_rate.max(1));
        let seconds = i64::try_from(frame / rate).map_err(|_| anyhow!("tempo de seek inválido"))?;
        let nanos = ((frame % rate) as f64 / rate as f64 * 1e9) as u32;
        let time = Time::try_new(seconds, nanos.min(999_999_999))
            .ok_or_else(|| anyhow!("tempo de seek inválido"))?;
        let seeked = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(self.track_id),
            },
        )?;
        self.decoder.reset();
        Ok(self.frames_at(seeked.actual_ts))
    }

    fn frames_at(&self, timestamp: Timestamp) -> u64 {
        let time_base = self.time_base;
        let seconds = timestamp.get().max(0) as f64 * f64::from(time_base.numer.get())
            / f64::from(time_base.denom.get());
        (seconds * f64::from(self.audio.sample_rate)) as u64
    }

    pub fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            let Some(packet) = self.format.next_packet()? else {
                return Ok(None);
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let decoded = self.decoder.decode(&packet)?;
            let samples = decoded.samples_interleaved();
            let mut bytes = Vec::with_capacity(samples * usize::from(self.output_bits / 8));
            if self.output_bits == 16 {
                self.samples16.resize(samples, 0);
                decoded.copy_to_slice_interleaved::<i16, _>(&mut self.samples16[..]);
                for sample in &self.samples16 {
                    bytes.extend_from_slice(&sample.to_le_bytes());
                }
            } else {
                self.samples32.resize(samples, 0);
                decoded.copy_to_slice_interleaved::<i32, _>(&mut self.samples32[..]);
                for sample in &self.samples32 {
                    bytes.extend_from_slice(&sample.to_le_bytes());
                }
            }
            return Ok(Some(bytes));
        }
    }
}

pub fn decode_reader<R: MediaSource + 'static>(source: R, hint: Option<&str>) -> Result<Decoded> {
    let mut decoder = PcmDecoder::open(source, hint)?;
    let format = decoder.format();
    let mut pcm = Vec::with_capacity(
        format.sample_rate as usize * format.channels as usize * (format.bits as usize / 8) * 60,
    );
    loop {
        match decoder.next_chunk() {
            Ok(Some(chunk)) => pcm.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(error) if unexpected_eof(&error) => break,
            Err(error) => return Err(error),
        }
    }
    Ok(Decoded {
        sample_rate: format.sample_rate,
        channels: format.channels,
        bits: format.bits,
        valid_bits: format.valid_bits,
        pcm,
    })
}

fn unexpected_eof(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<symphonia::core::errors::Error>(),
        Some(symphonia::core::errors::Error::IoError(io))
            if io.kind() == std::io::ErrorKind::UnexpectedEof
    )
}

struct RingState {
    chunks: VecDeque<Vec<u8>>,
    buffered: usize,
    capacity: usize,
    frame_bytes: usize,
    closed: bool,
    error: Option<SourceError>,
}

pub struct PcmRing {
    state: Mutex<RingState>,
    available: Condvar,
    space: Condvar,
}

const PULL_WAIT: Duration = Duration::from_millis(50);

impl PcmRing {
    pub fn new(capacity_frames: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(RingState {
                chunks: VecDeque::new(),
                buffered: 0,
                capacity: capacity_frames.max(1),
                frame_bytes: 0,
                closed: false,
                error: None,
            }),
            available: Condvar::new(),
            space: Condvar::new(),
        })
    }

    pub fn push(&self, chunk: Vec<u8>, frames: usize) -> bool {
        if frames == 0 {
            return true;
        }
        let frame_bytes = chunk.len() / frames;
        if frame_bytes == 0 {
            return false;
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        while state.buffered + frames > state.capacity && !state.closed {
            state = self
                .space
                .wait(state)
                .unwrap_or_else(|error| error.into_inner());
        }
        if state.closed {
            return false;
        }
        if state.frame_bytes == 0 {
            state.frame_bytes = frame_bytes;
        } else if state.frame_bytes != frame_bytes {
            return false;
        }
        state.chunks.push_back(chunk);
        state.buffered += frames;
        self.available.notify_all();
        true
    }

    pub fn try_push(&self, chunk: Vec<u8>, frames: usize) -> bool {
        if frames == 0 {
            return true;
        }
        let frame_bytes = chunk.len() / frames;
        if frame_bytes == 0 {
            return false;
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.closed
            || state.buffered + frames > state.capacity
            || (state.frame_bytes != 0 && state.frame_bytes != frame_bytes)
        {
            return false;
        }
        if state.frame_bytes == 0 {
            state.frame_bytes = frame_bytes;
        }
        state.chunks.push_back(chunk);
        state.buffered += frames;
        self.available.notify_all();
        true
    }

    pub fn pull(&self, out: &mut [u8], max_frames: usize) -> Pull {
        if out.is_empty() || max_frames == 0 {
            return Pull::Frames(0);
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.chunks.is_empty() && !state.closed && state.error.is_none() {
            let (next, _) = self
                .available
                .wait_timeout(state, PULL_WAIT)
                .unwrap_or_else(|error| error.into_inner());
            state = next;
        }
        if state.chunks.is_empty() {
            if let Some(error) = state.error.take() {
                return Pull::Failed(error);
            }
            if state.closed {
                return Pull::End;
            }
            return Pull::Pending;
        }
        let frame_bytes = state.frame_bytes;
        if frame_bytes == 0 || out.len() < frame_bytes {
            return Pull::Frames(0);
        }
        let limit = max_frames.min(out.len() / frame_bytes);
        let mut copied = 0usize;
        while copied < limit {
            let Some(mut chunk) = state.chunks.pop_front() else {
                break;
            };
            let frames = chunk.len() / frame_bytes;
            if frames == 0 {
                continue;
            }
            let take = frames.min(limit - copied);
            let bytes = take * frame_bytes;
            out[copied * frame_bytes..(copied + take) * frame_bytes]
                .copy_from_slice(&chunk[..bytes]);
            if take < frames {
                chunk.drain(..bytes);
                state.chunks.push_front(chunk);
            }
            state.buffered = state.buffered.saturating_sub(take);
            copied += take;
            if take < frames {
                break;
            }
        }
        if copied > 0 {
            self.space.notify_all();
            Pull::Frames(copied)
        } else {
            Pull::Frames(0)
        }
    }

    pub fn buffered_frames(&self) -> usize {
        self.state.lock().map(|state| state.buffered).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.buffered == 0)
            .unwrap_or(true)
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().map(|state| state.closed).unwrap_or(true)
    }

    pub fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.closed = true;
        self.available.notify_all();
        self.space.notify_all();
    }

    pub fn fail(&self, error: SourceError) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.error = Some(error);
        state.closed = true;
        self.available.notify_all();
        self.space.notify_all();
    }
}

pub fn spawn_decoder<R: MediaSource + 'static>(
    source: R,
    hint: &'static str,
    skip_frames: u64,
    ring: Arc<PcmRing>,
    cancel: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            decode_loop(source, hint, skip_frames, &ring, &cancel)
        }));
        match result {
            Ok(Ok(())) => ring.close(),
            Ok(Err(error)) => ring.fail(SourceError::Decode(error.to_string())),
            Err(_) => ring.fail(SourceError::Decode("decode thread panic".to_string())),
        }
    })
}

fn decode_loop<R: MediaSource + 'static>(
    source: R,
    hint: &'static str,
    skip_frames: u64,
    ring: &PcmRing,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut decoder = PcmDecoder::open(source, Some(hint))?;
    let frame_bytes =
        usize::from(decoder.format().channels) * usize::from(decoder.format().bits / 8);
    if frame_bytes == 0 {
        return Err(anyhow!("formato sem bytes por frame"));
    }
    let mut skipped = 0u64;
    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let Some(mut chunk) = decoder.next_chunk()? else {
            break;
        };
        let frames = chunk.len() / frame_bytes;
        if skipped < skip_frames {
            let remaining = skip_frames - skipped;
            if frames as u64 <= remaining {
                skipped += frames as u64;
                continue;
            }
            let drop_frames = remaining as usize;
            chunk.drain(..drop_frames * frame_bytes);
            skipped = skip_frames;
        }
        let frames = chunk.len() / frame_bytes;
        if frames > 0 && !ring.push(chunk, frames) {
            break;
        }
    }
    Ok(())
}
