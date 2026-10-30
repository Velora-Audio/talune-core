use crate::Decoded;
use anyhow::{anyhow, Result};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use talune_player::AudioFormat;

pub struct PcmDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    audio: AudioFormat,
    output_bits: u16,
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
            audio: AudioFormat {
                sample_rate,
                channels,
                bits: output_bits,
                valid_bits,
            },
            output_bits,
            samples16: Vec::new(),
            samples32: Vec::new(),
        })
    }

    pub fn format(&self) -> AudioFormat {
        self.audio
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
    while let Some(chunk) = decoder.next_chunk()? {
        pcm.extend_from_slice(&chunk);
    }
    Ok(Decoded {
        sample_rate: format.sample_rate,
        channels: format.channels,
        bits: format.bits,
        valid_bits: format.valid_bits,
        pcm,
    })
}
