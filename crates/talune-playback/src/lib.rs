use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::PathBuf;
use talune_api::decryption;
use talune_api::V1Client;
#[cfg(any(windows, target_os = "macos"))]
use tokio::task::JoinHandle;

pub mod cache;
pub mod dash;
pub mod queue;

#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(windows)]
pub mod player;
#[cfg(windows)]
pub mod win;

#[cfg(target_os = "macos")]
use mac::Output as OutputImpl;
#[cfg(windows)]
use win::Output as OutputImpl;

pub struct Decoded {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub valid_bits: u16,
    pub pcm: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct PlayedTrack {
    pub track_id: i64,
    pub seconds: f64,
    pub completed: bool,
}

#[derive(Default)]
pub struct PlayReport {
    pub tracks: Vec<PlayedTrack>,
}

pub struct PlayOptions {
    pub device: Option<String>,
    pub start_seconds: f64,
    pub max_seconds: Option<u64>,
    pub exclusive: bool,
}

impl Default for PlayOptions {
    fn default() -> Self {
        Self {
            device: None,
            start_seconds: 0.0,
            max_seconds: None,
            exclusive: false,
        }
    }
}

pub async fn prepare(client: &V1Client, track_id: i64, quality: &str) -> Result<PathBuf> {
    if let Some(path) = cache::find(track_id, quality)? {
        return Ok(path);
    }

    let info = client.playback_info(track_id, quality).await?;
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let (plain, extension) = if info.is_dash() {
        let xml = String::from_utf8(info.manifest_bytes()?).context("MPD não é UTF-8")?;
        let dash = dash::DashManifest::parse(&xml)?;
        let mut bytes = Vec::new();
        let urls = std::iter::once(dash.init_url.clone()).chain(dash.segment_urls());
        for url in urls {
            let chunk = http
                .get(&url)
                .send()
                .await
                .context("baixar segmento DASH")?
                .error_for_status()?
                .bytes()
                .await
                .context("ler segmento DASH")?;
            bytes.extend_from_slice(&chunk);
        }
        (bytes, "m4a")
    } else {
        let bts = info.bts()?;
        let url = bts.urls.first().context("manifest sem URL")?.clone();
        let encrypted = http
            .get(&url)
            .send()
            .await
            .context("baixar áudio")?
            .error_for_status()?
            .bytes()
            .await
            .context("ler áudio")?;
        let plain = match bts.security_token() {
            Some(token) => {
                let key = decryption::derive_old_aes_key(token)?;
                decryption::decrypt_with_key(&key, &encrypted)
            }
            None => encrypted.to_vec(),
        };
        (plain, "flac")
    };

    cache::store(track_id, quality, extension, &plain)
}

pub fn decode_cached(path: &PathBuf) -> Result<Decoded> {
    match decode(path) {
        Ok(decoded) => Ok(decoded),
        Err(error) => {
            let _ = fs::remove_file(path);
            Err(error)
        }
    }
}

pub fn decode(path: &PathBuf) -> Result<Decoded> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let file = fs::File::open(path)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe().probe(
        &hint,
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
    let valid_bits = source_bits.min(output_bits as u32) as u16;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())?;

    let bytes_per_sample = output_bits as usize / 8;
    let mut pcm =
        Vec::with_capacity(sample_rate as usize * channels as usize * bytes_per_sample * 60);
    let mut samples16: Vec<i16> = Vec::new();
    let mut samples32: Vec<i32> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(symphonia::core::errors::Error::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(error.into()),
        };
        if packet.track_id != track.id {
            continue;
        }
        let decoded = decoder.decode(&packet)?;
        let samples = decoded.samples_interleaved();
        if output_bits == 16 {
            samples16.resize(samples, 0);
            decoded.copy_to_slice_interleaved::<i16, _>(&mut samples16[..]);
            for sample in &samples16 {
                pcm.extend_from_slice(&sample.to_le_bytes());
            }
        } else {
            samples32.resize(samples, 0);
            decoded.copy_to_slice_interleaved::<i32, _>(&mut samples32[..]);
            for sample in &samples32 {
                pcm.extend_from_slice(&sample.to_le_bytes());
            }
        }
    }

    Ok(Decoded {
        sample_rate,
        channels,
        bits: output_bits,
        valid_bits,
        pcm,
    })
}

#[cfg(any(windows, target_os = "macos"))]
fn spawn_track(client: V1Client, track_id: i64, quality: String) -> JoinHandle<Result<Decoded>> {
    tokio::spawn(async move {
        let path = prepare(&client, track_id, &quality).await?;
        tokio::task::spawn_blocking(move || decode_cached(&path))
            .await
            .map_err(|error| anyhow!("decode task: {error}"))?
    })
}

#[cfg(any(windows, target_os = "macos"))]
pub async fn play_queue(
    client: &V1Client,
    tracks: &[i64],
    quality: &str,
    options: PlayOptions,
) -> Result<PlayReport> {
    if tracks.is_empty() {
        return Err(anyhow!("fila vazia"));
    }

    let mut report = PlayReport::default();

    let mut pending = Some(spawn_track(client.clone(), tracks[0], quality.to_string()));
    let mut output: Option<win::Output> = None;
    let mut remaining = options.max_seconds;
    let mut first = true;

    for (index, track_id) in tracks.iter().enumerate() {
        let decoded = pending
            .take()
            .ok_or_else(|| anyhow!("fila interna vazia"))?
            .await
            .map_err(|error| anyhow!("track task: {error}"))??;

        if index + 1 < tracks.len() {
            pending = Some(spawn_track(
                client.clone(),
                tracks[index + 1],
                quality.to_string(),
            ));
        }

        let format = (decoded.sample_rate, decoded.channels, decoded.bits);
        let needs_open = output
            .as_ref()
            .map(|current| current.format() != format)
            .unwrap_or(true);
        if needs_open {
            if let Some(mut current) = output.take() {
                current.drain();
            }
            let opened = OutputImpl::open(&decoded, options.device.as_deref(), options.exclusive)?;
            let bit_perfect = opened.is_exclusive()
                && opened.format() == format
                && opened.valid_bits() == decoded.valid_bits;
            println!(
                "device: {} · {} Hz · {} ch · {}/{} bit · {}",
                opened.device_name(),
                format.0,
                format.1,
                decoded.valid_bits,
                format.2,
                if bit_perfect {
                    "BIT-PERFECT"
                } else if opened.is_exclusive() {
                    "FORMAT CONVERTED"
                } else {
                    "SHARED (NÃO BIT-PERFECT)"
                }
            );
            output = Some(opened);
        }

        let start_frame = if first {
            (options.start_seconds.max(0.0) * decoded.sample_rate as f64) as usize
        } else {
            0
        };
        let max_frames =
            remaining.map(|seconds| (seconds as f64 * decoded.sample_rate as f64) as usize);
        let total_frames =
            decoded.pcm.len() / decoded.channels as usize / (decoded.bits as usize / 8);
        let start = start_frame.min(total_frames);
        let end = max_frames
            .map(|frames| (start + frames).min(total_frames))
            .unwrap_or(total_frames);
        let frames = end.saturating_sub(start);

        println!(
            "track {track_id}: {:.1}s",
            frames as f64 / decoded.sample_rate as f64
        );
        let written = output
            .as_mut()
            .ok_or_else(|| anyhow!("sem saída"))?
            .write_all(&decoded.pcm, start_frame, Some(frames))?;
        let played_frames = written.saturating_sub(start);
        report.tracks.push(PlayedTrack {
            track_id: *track_id,
            seconds: played_frames as f64 / decoded.sample_rate as f64,
            completed: written >= total_frames,
        });

        if let Some(limit) = remaining.as_mut() {
            let consumed = played_frames as f64 / decoded.sample_rate as f64;
            if consumed >= *limit as f64 {
                break;
            }
            *limit -= consumed as u64;
            if *limit == 0 {
                break;
            }
        }
        first = false;
    }

    if let Some(mut output) = output.take() {
        output.drain();
    }
    Ok(report)
}

#[cfg(windows)]
pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    win::list_devices()
}

#[cfg(target_os = "macos")]
pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    Ok(mac::list_devices()?
        .into_iter()
        .map(|name| DeviceInfo {
            id: name.clone(),
            name,
            is_default: false,
        })
        .collect())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub async fn play_queue(
    _client: &V1Client,
    _tracks: &[i64],
    _quality: &str,
    _options: PlayOptions,
) -> Result<PlayReport> {
    Err(anyhow!(
        "saída exclusiva implementada apenas no Windows e macOS"
    ))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    Err(anyhow!(
        "enumeração de dispositivos implementada apenas no Windows e macOS"
    ))
}
