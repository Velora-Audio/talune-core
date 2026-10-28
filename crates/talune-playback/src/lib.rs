use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::PathBuf;
use talune_api::decryption;
use talune_api::V1Client;

pub mod cache;
pub mod dash;
pub mod queue;

pub struct Decoded {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub valid_bits: u16,
    pub pcm: Vec<u8>,
}

pub async fn prepare(client: &V1Client, track_id: i64, quality: &str) -> Result<PathBuf> {
    prepare_inner(client, track_id, quality, false).await
}

pub async fn prepare_legacy(client: &V1Client, track_id: i64, quality: &str) -> Result<PathBuf> {
    prepare_inner(client, track_id, quality, true).await
}

async fn prepare_inner(
    client: &V1Client,
    track_id: i64,
    quality: &str,
    allow_legacy: bool,
) -> Result<PathBuf> {
    let info = client.playback_info(track_id, quality).await?;

    if info
        .asset_presentation
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case("PREVIEW"))
    {
        return Err(anyhow!("preview de 30 s não é faixa completa"));
    }

    let actual_quality = info.audio_quality.as_deref().unwrap_or(quality);
    if let Some(path) = cache::find(track_id, actual_quality)? {
        return Ok(path);
    }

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
            Some(_) if !allow_legacy => {
                return Err(anyhow!("faixa criptografada; modo legado desligado"));
            }
            Some(token) => {
                let key = decryption::derive_old_aes_key(token)?;
                decryption::decrypt_with_key(&key, &encrypted)
            }
            None => encrypted.to_vec(),
        };
        (plain, "flac")
    };

    cache::store(track_id, actual_quality, extension, &plain)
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
