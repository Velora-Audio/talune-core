use crate::stream::mp4::Trim;
use crate::Decoded;
use anyhow::{anyhow, Result};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::{Time, TimeBase, Timestamp};
use talune_player::{AudioFormat, Pull, SourceError};

enum Decoder {
    Symphonia(Box<dyn AudioDecoder>),
    Aac {
        decoder: Box<rusty_aac::AacDecoder>,
        config: Box<[u8]>,
    },
}

impl Decoder {
    fn new(params: &AudioCodecParameters) -> Result<(Self, Option<u32>)> {
        if params.codec == CODEC_ID_AAC {
            if let Some(config) = params.extra_data.as_deref() {
                if let Ok(decoder) = rusty_aac::AacDecoder::with_config_bytes(config) {
                    let rate = decoder.output_sample_rate();
                    return Ok((
                        Self::Aac {
                            decoder: Box::new(decoder),
                            config: config.into(),
                        },
                        rate,
                    ));
                }
            }
        }
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())?;
        Ok((Self::Symphonia(decoder), params.sample_rate))
    }

    fn reset(&mut self) {
        match self {
            Self::Symphonia(decoder) => decoder.reset(),
            Self::Aac { decoder, config } => {
                if let Ok(fresh) = rusty_aac::AacDecoder::with_config_bytes(config) {
                    **decoder = fresh;
                }
            }
        }
    }

    fn decode(
        &mut self,
        packet: &Packet,
        output_bits: u16,
        valid_bits: u16,
    ) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Symphonia(decoder) => {
                let decoded = match decoder.decode(packet) {
                    Ok(decoded) => decoded,
                    Err(symphonia::core::errors::Error::DecodeError(_)) => return Ok(None),
                    Err(error) => return Err(error.into()),
                };
                let samples = decoded.samples_interleaved();
                if samples == 0 {
                    return Ok(None);
                }
                let mut bytes = Vec::with_capacity(samples * usize::from(output_bits / 8));
                if output_bits == 16 {
                    let mut pcm = vec![0i16; samples];
                    decoded.copy_to_slice_interleaved::<i16, _>(&mut pcm);
                    for sample in pcm {
                        bytes.extend_from_slice(&sample.to_le_bytes());
                    }
                } else {
                    let mut pcm = vec![0i32; samples];
                    decoded.copy_to_slice_interleaved::<i32, _>(&mut pcm);
                    for sample in pcm {
                        bytes.extend_from_slice(&sample.to_le_bytes());
                    }
                }
                Ok(Some(bytes))
            }
            Self::Aac { decoder, .. } => match decoder.decode(&packet.data, None) {
                Ok(audio) if audio.frames() > 0 => {
                    Ok(Some(float_pcm(&audio.samples, output_bits, valid_bits)))
                }
                Ok(_) | Err(rusty_aac::Error::Again | rusty_aac::Error::Eof) => Ok(None),
                Err(rusty_aac::Error::InvalidData(_)) => Ok(None),
                Err(error) => Err(anyhow!("AAC não suportado: {error}")),
            },
        }
    }
}

fn float_pcm(samples: &[f32], output_bits: u16, valid_bits: u16) -> Vec<u8> {
    if output_bits == 16 {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            let value = (sample * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        return bytes;
    }
    let bits = valid_bits.clamp(1, 32);
    let scale = (1u64 << (bits - 1)) as f32;
    let min = -(1i64 << (bits - 1)) as f32;
    let max = ((1i64 << (bits - 1)) - 1) as f32;
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        let value = (sample * scale).round().clamp(min, max) as i32;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

pub struct PcmDecoder {
    format: Box<dyn FormatReader>,
    decoder: Decoder,
    track_id: u32,
    time_base: TimeBase,
    audio: AudioFormat,
    output_bits: u16,
    total_frames: Option<u64>,
    trim_offset: u64,
    skip_frames: u64,
    remaining_frames: Option<u64>,
}

impl PcmDecoder {
    pub fn open<R: MediaSource + 'static>(source: R, hint: Option<&str>) -> Result<Self> {
        Self::open_with_trim(source, hint, None)
    }

    pub fn open_with_trim<R: MediaSource + 'static>(
        source: R,
        hint: Option<&str>,
        trim: Option<Trim>,
    ) -> Result<Self> {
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
        let coded_rate = params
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
        let (decoder, output_rate) = Decoder::new(params)?;
        let sample_rate = output_rate.unwrap_or(coded_rate);
        let frames = trim.map(|trim| trim.frames(sample_rate));
        let trim_offset = frames.map_or(0, |frames| frames.offset);
        let total_frames = frames.and_then(|frames| frames.length).or_else(|| {
            track.num_frames.filter(|frames| *frames > 0).map(|frames| {
                if sample_rate == coded_rate {
                    frames
                } else {
                    frames.saturating_mul(u64::from(sample_rate)) / u64::from(coded_rate.max(1))
                }
            })
        });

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
            total_frames,
            trim_offset,
            skip_frames: trim_offset,
            remaining_frames: frames.and_then(|frames| frames.length),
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
        let target = frame.saturating_add(self.trim_offset);
        let seconds =
            i64::try_from(target / rate).map_err(|_| anyhow!("tempo de seek inválido"))?;
        let nanos = ((target % rate) as f64 / rate as f64 * 1e9) as u32;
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
        let actual_file = self.frames_at(seeked.actual_ts);
        self.skip_frames = self.trim_offset.saturating_sub(actual_file);
        let actual = actual_file.saturating_sub(self.trim_offset);
        self.remaining_frames = self.total_frames.map(|total| total.saturating_sub(actual));
        Ok(actual)
    }

    fn frames_at(&self, timestamp: Timestamp) -> u64 {
        let time_base = self.time_base;
        let seconds = timestamp.get().max(0) as f64 * f64::from(time_base.numer.get())
            / f64::from(time_base.denom.get());
        (seconds * f64::from(self.audio.sample_rate)) as u64
    }

    pub fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            if self.remaining_frames == Some(0) {
                return Ok(None);
            }
            let Some(packet) = self.format.next_packet()? else {
                return Ok(None);
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let Some(mut bytes) =
                self.decoder
                    .decode(&packet, self.output_bits, self.audio.valid_bits)?
            else {
                continue;
            };
            let frame_bytes = usize::from(self.audio.channels) * usize::from(self.output_bits / 8);
            if frame_bytes == 0 {
                return Ok(None);
            }
            let frames = bytes.len() / frame_bytes;
            if self.skip_frames > 0 {
                let drop = self.skip_frames.min(frames as u64) as usize;
                bytes.drain(..drop * frame_bytes);
                self.skip_frames -= drop as u64;
                if bytes.is_empty() {
                    continue;
                }
            }
            if let Some(remaining) = self.remaining_frames {
                let frames = (bytes.len() / frame_bytes) as u64;
                if frames > remaining {
                    bytes.truncate(remaining as usize * frame_bytes);
                }
                self.remaining_frames = Some(remaining.saturating_sub(frames.min(remaining)));
                if bytes.is_empty() {
                    return Ok(None);
                }
            }
            return Ok(Some(bytes));
        }
    }
}

pub fn decode_reader<R: MediaSource + 'static>(source: R, hint: Option<&str>) -> Result<Decoded> {
    decode_reader_with_trim(source, hint, None)
}

pub fn decode_reader_with_trim<R: MediaSource + 'static>(
    source: R,
    hint: Option<&str>,
    trim: Option<Trim>,
) -> Result<Decoded> {
    let mut decoder = PcmDecoder::open_with_trim(source, hint, trim)?;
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

    pub fn is_buffering(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.buffered == 0 && !state.closed)
            .unwrap_or(false)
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
    limit_frames: Option<u64>,
    ring: Arc<PcmRing>,
    cancel: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            decode_loop(source, hint, skip_frames, limit_frames, &ring, &cancel)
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
    limit_frames: Option<u64>,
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
    let mut delivered = 0u64;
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
        let mut frames = chunk.len() / frame_bytes;
        if let Some(limit) = limit_frames {
            let remaining = limit.saturating_sub(delivered);
            if remaining == 0 {
                break;
            }
            if frames as u64 > remaining {
                chunk.truncate(remaining as usize * frame_bytes);
                frames = remaining as usize;
            }
            delivered += frames as u64;
        }
        if frames > 0 && !ring.push(chunk, frames) {
            break;
        }
        if limit_frames.is_some_and(|limit| delivered >= limit) {
            break;
        }
    }
    Ok(())
}
