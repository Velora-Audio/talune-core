use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use talune_api::{Auth, Config, PlaybackInfo, V1Client};
use talune_playback::dash::DashManifest;
use talune_playback::stream::StreamSource;
use talune_player::{Pull, Source};

fn main() -> Result<()> {
    load_env(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.env"));
    let mut args = std::env::args().skip(1);
    let track_id: i64 = args
        .next()
        .ok_or_else(|| {
            anyhow!("uso: ttfs_bench <track_id> <quality> [--probe-only] [--dump-fixtures <dir>]")
        })?
        .parse()?;
    let quality = args.next().unwrap_or_else(|| "LOSSLESS".to_string());
    let mut probe_only = false;
    let mut stream = false;
    let mut drain = false;
    let mut seek = None;
    let mut dump_dir: Option<PathBuf> = None;
    let mut legacy = false;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--probe-only" => probe_only = true,
            "--stream" => stream = true,
            "--drain" => drain = true,
            "--seek" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--seek exige segundos"))?;
                seek = Some(value.parse::<f64>()?);
            }
            "--legacy" => legacy = true,
            "--dump-fixtures" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--dump-fixtures exige um diretório"))?;
                dump_dir = Some(PathBuf::from(value));
            }
            other => return Err(anyhow!("argumento desconhecido: {other}")),
        }
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run(
        track_id, &quality, probe_only, dump_dir, legacy, stream, seek, drain,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn run(
    track_id: i64,
    quality: &str,
    probe_only: bool,
    dump_dir: Option<PathBuf>,
    legacy: bool,
    stream: bool,
    seek: Option<f64>,
    drain: bool,
) -> Result<()> {
    let config = Config::from_env()?;
    let store = talune_api::secret::default_store();
    let tokens = Auth::new(config.clone(), store).valid_tokens().await?;
    let client = V1Client::new(tokens.access_token, config.country.clone());
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|error| talune_playback::http_error("criar cliente http", error))?;

    println!("track={track_id} quality={quality} probe_only={probe_only} legacy={legacy}");
    let started = Instant::now();

    if stream {
        let mut source = StreamSource::open(client.clone(), track_id, quality, legacy).await?;
        let open_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Some(seconds) = seek {
            let target = (seconds.max(0.0) * f64::from(source.format().sample_rate)) as u64;
            let seek_started = Instant::now();
            source.seek(target)?;
            println!(
                "seek seconds={seconds} frame={target} ms={:.1}",
                seek_started.elapsed().as_secs_f64() * 1000.0
            );
        }
        let mut out = vec![0u8; 65_536];
        let frame_bytes =
            usize::from(source.format().channels) * usize::from(source.format().bits / 8);
        let mut first_frames = 0usize;
        let mut first_ms = 0.0;
        let mut total_frames = 0u64;
        let mut hash = 0xcbf29ce484222325u64;
        loop {
            match source.pull(&mut out, 16_384) {
                Pull::Frames(frames) if frames > 0 => {
                    if first_frames == 0 {
                        first_frames = frames;
                        first_ms = started.elapsed().as_secs_f64() * 1000.0;
                    }
                    total_frames += frames as u64;
                    for byte in &out[..frames * frame_bytes] {
                        hash ^= u64::from(*byte);
                        hash = hash.wrapping_mul(0x100000001b3);
                    }
                    if !drain {
                        break;
                    }
                }
                Pull::Frames(_) | Pull::Pending => {
                    std::thread::sleep(std::time::Duration::from_millis(2))
                }
                Pull::End => break,
                Pull::Failed(error) => return Err(anyhow!("stream falhou: {error}")),
            }
        }
        if first_frames == 0 {
            return Err(anyhow!("stream terminou antes do primeiro PCM"));
        }
        println!(
            "stream open_ms={open_ms:.1} first_pcm_ms={first_ms:.1} frames={first_frames} rate={} bits={} total_frames={total_frames} fnv={hash:016x}",
            source.format().sample_rate,
            source.format().bits
        );
        drop(source);
        if drain {
            if let Some(path) = talune_playback::cache::find(track_id, quality)? {
                let full = talune_playback::decode(&path)?;
                let mut full_hash = 0xcbf29ce484222325u64;
                for byte in &full.pcm {
                    full_hash ^= u64::from(*byte);
                    full_hash = full_hash.wrapping_mul(0x100000001b3);
                }
                println!(
                    "drain hash_match={} cache={}",
                    full_hash == hash,
                    path.display()
                );
            } else {
                println!("drain cache=miss");
            }
        }
        return Ok(());
    }

    let info_started = Instant::now();
    let info = client.playback_info(track_id, quality).await?;
    let info_ms = info_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "playback_info ms={info_ms:.1} mime={} actual={}",
        info.manifest_mime_type.as_deref().unwrap_or("-"),
        info.audio_quality.as_deref().unwrap_or("-")
    );

    if info.is_dash() {
        bench_dash(
            &http,
            &info,
            track_id,
            quality,
            info_ms,
            probe_only,
            dump_dir.as_deref(),
            started,
        )
        .await?;
    } else {
        bench_bts(&http, &info, info_ms, probe_only, legacy, started).await?;
    }

    println!("total_ms={:.1}", started.elapsed().as_secs_f64() * 1000.0);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn bench_dash(
    http: &reqwest::Client,
    info: &PlaybackInfo,
    track_id: i64,
    quality: &str,
    info_ms: f64,
    probe_only: bool,
    dump_dir: Option<&Path>,
    started: Instant,
) -> Result<()> {
    let xml_started = Instant::now();
    let xml = String::from_utf8(info.manifest_bytes()?).context("MPD não é UTF-8")?;
    let dash = DashManifest::parse(&xml)?;
    let parse_ms = xml_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "dash parse_ms={parse_ms:.1} rate={} bits={} codecs={} segments={} duration_s={:.3}",
        dash.sample_rate
            .map_or("-".to_string(), |value| value.to_string()),
        dash.bit_depth
            .map_or("-".to_string(), |value| value.to_string()),
        dash.codecs.as_deref().unwrap_or("-"),
        dash.segment_count,
        dash.duration_seconds().unwrap_or(0.0)
    );

    let init_started = Instant::now();
    let init = fetch(http, &dash.init_url, None).await?;
    let init_ms = init_started.elapsed().as_secs_f64() * 1000.0;
    println!("init ms={init_ms:.1} bytes={}", init.len());

    let urls = dash.segment_urls();
    let first_url = urls.first().ok_or_else(|| anyhow!("MPD sem segmentos"))?;
    let range = range_probe(http, first_url).await;
    println!(
        "range status={} accept={} content_range={}",
        range.0,
        range.1.as_deref().unwrap_or("-"),
        range.2.as_deref().unwrap_or("-")
    );

    let first_started = Instant::now();
    let first = fetch(http, first_url, None).await?;
    let first_ms = first_started.elapsed().as_secs_f64() * 1000.0;
    println!("segment index=0 ms={first_ms:.1} bytes={}", first.len());

    if let Some(dir) = dump_dir {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("init.mp4"), &init)?;
        fs::write(dir.join("seg1.m4s"), &first)?;
        println!("dump dir={}", dir.display());
    }

    let probe = probe_stream(&init, &first)?;
    println!(
        "probe rate={} channels={} bits={} valid={}",
        probe.0, probe.1, probe.2, probe.3
    );

    let first_path =
        std::env::temp_dir().join(format!("talune-ttfs-first-{track_id}-{quality}.m4a"));
    let mut first_bytes = init.clone();
    first_bytes.extend_from_slice(&first);
    fs::write(&first_path, &first_bytes)?;
    let first_decode_started = Instant::now();
    let first_decoded = talune_playback::decode(&first_path)?;
    let first_decode_ms = first_decode_started.elapsed().as_secs_f64() * 1000.0;
    let _ = fs::remove_file(&first_path);
    println!(
        "first_decode ms={first_decode_ms:.1} pcm_bytes={} frames={}",
        first_decoded.pcm.len(),
        first_decoded.frames()
    );
    println!(
        "stream_open_estimate_ms={:.1}",
        info_ms + parse_ms + init_ms + first_ms
    );
    println!(
        "stream_first_audio_estimate_ms={:.1}",
        info_ms + parse_ms + init_ms + first_ms + first_decode_ms
    );

    if probe_only {
        println!(
            "probe_total_ms={:.1}",
            started.elapsed().as_secs_f64() * 1000.0
        );
        return Ok(());
    }

    let mut bytes = init.clone();
    bytes.extend_from_slice(&first);
    let mut download_ms = init_ms + first_ms;
    let mut sizes = vec![first.len()];
    for (index, url) in urls.iter().enumerate().skip(1) {
        let segment_started = Instant::now();
        let segment = fetch(http, url, None).await?;
        let segment_ms = segment_started.elapsed().as_secs_f64() * 1000.0;
        download_ms += segment_ms;
        println!(
            "segment index={index} ms={segment_ms:.1} bytes={}",
            segment.len()
        );
        sizes.push(segment.len());
        bytes.extend_from_slice(&segment);
    }

    let min = sizes.iter().min().copied().unwrap_or(0);
    let max = sizes.iter().max().copied().unwrap_or(0);
    let mean = sizes.iter().sum::<usize>() / sizes.len().max(1);
    let mib = bytes.len() as f64 / (1024.0 * 1024.0);
    let seconds = dash.duration_seconds().unwrap_or(0.0);
    println!(
        "download ms={download_ms:.1} bytes={} mib={mib:.1} mib_per_audio_s={:.2} download_mib_s={:.2} network_realtime_factor={:.1} segment_min={min} segment_mean={mean} segment_max={max}",
        bytes.len(),
        if seconds > 0.0 { mib / seconds } else { 0.0 },
        if download_ms > 0.0 {
            mib / (download_ms / 1000.0)
        } else {
            0.0
        },
        if download_ms > 0.0 {
            seconds / (download_ms / 1000.0)
        } else {
            0.0
        }
    );

    let path = std::env::temp_dir().join(format!("talune-ttfs-{track_id}-{quality}.m4a"));
    let write_started = Instant::now();
    fs::write(&path, &bytes)?;
    let write_ms = write_started.elapsed().as_secs_f64() * 1000.0;
    let decode_started = Instant::now();
    let decoded = talune_playback::decode(&path)?;
    let decode_ms = decode_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "decode write_ms={write_ms:.1} decode_ms={decode_ms:.1} pcm_bytes={} rate={} bits={} frames={}",
        decoded.pcm.len(),
        decoded.sample_rate,
        decoded.bits,
        decoded.frames()
    );
    let _ = fs::remove_file(&path);
    println!(
        "ttfs_upper_ms={:.1}",
        info_ms + parse_ms + init_ms + first_ms + decode_ms
    );
    Ok(())
}

async fn bench_bts(
    http: &reqwest::Client,
    info: &PlaybackInfo,
    info_ms: f64,
    probe_only: bool,
    legacy: bool,
    started: Instant,
) -> Result<()> {
    let bts = info.bts()?;
    let url = bts.urls.first().ok_or_else(|| anyhow!("BTS sem URL"))?;
    println!(
        "bts mime={} codecs={} encrypted={} urls={}",
        bts.mime_type.as_deref().unwrap_or("-"),
        bts.codecs.as_deref().unwrap_or("-"),
        bts.encrypted(),
        bts.urls.len()
    );
    let range = range_probe(http, url).await;
    println!(
        "range status={} accept={} content_range={}",
        range.0,
        range.1.as_deref().unwrap_or("-"),
        range.2.as_deref().unwrap_or("-")
    );
    if probe_only {
        println!(
            "probe_total_ms={:.1}",
            started.elapsed().as_secs_f64() * 1000.0
        );
        return Ok(());
    }
    let download_started = Instant::now();
    let encrypted = fetch(http, url, None).await?;
    let download_ms = download_started.elapsed().as_secs_f64() * 1000.0;
    let plain = match (bts.security_token(), legacy) {
        (Some(token), true) => {
            let key = talune_api::decryption::derive_old_aes_key(token)?;
            talune_api::decryption::decrypt_with_key(&key, &encrypted)
        }
        (Some(_), false) => {
            println!(
                "download ms={download_ms:.1} bytes={} encrypted=skip",
                encrypted.len()
            );
            return Ok(());
        }
        (None, _) => encrypted,
    };
    let mib = plain.len() as f64 / (1024.0 * 1024.0);
    println!(
        "download ms={download_ms:.1} bytes={} mib={mib:.1} download_mib_s={:.2}",
        plain.len(),
        if download_ms > 0.0 {
            mib / (download_ms / 1000.0)
        } else {
            0.0
        }
    );
    let path =
        std::env::temp_dir().join(format!("talune-ttfs-{}.flac", info.track_id.unwrap_or(0)));
    fs::write(&path, &plain)?;
    let decode_started = Instant::now();
    let decoded = talune_playback::decode(&path)?;
    let decode_ms = decode_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "decode decode_ms={decode_ms:.1} pcm_bytes={} rate={} bits={} frames={}",
        decoded.pcm.len(),
        decoded.sample_rate,
        decoded.bits,
        decoded.frames()
    );
    let _ = fs::remove_file(&path);
    println!("ttfs_upper_ms={:.1}", info_ms + download_ms + decode_ms);
    Ok(())
}

async fn fetch(http: &reqwest::Client, url: &str, range: Option<&str>) -> Result<Vec<u8>> {
    let mut request = http.get(url);
    if let Some(range) = range {
        request = request.header(reqwest::header::RANGE, range);
    }
    let response = request
        .send()
        .await
        .map_err(|error| talune_playback::http_error("baixar segmento", error))?
        .error_for_status()
        .map_err(|error| talune_playback::http_error("status do segmento", error))?;
    let bytes = response
        .bytes()
        .await
        .map_err(|error| talune_playback::http_error("ler segmento", error))?;
    Ok(bytes.to_vec())
}

async fn range_probe(http: &reqwest::Client, url: &str) -> (u16, Option<String>, Option<String>) {
    let response = match http
        .get(url)
        .header(reqwest::header::RANGE, "bytes=0-1023")
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            let error = talune_playback::http_error("probe de range", error);
            println!("range_error={error}");
            return (0, None, None);
        }
    };
    let status = response.status().as_u16();
    let header = |name: reqwest::header::HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    (
        status,
        header(reqwest::header::ACCEPT_RANGES),
        header(reqwest::header::CONTENT_RANGE),
    )
}

fn probe_stream(init: &[u8], first: &[u8]) -> Result<(u32, u16, u16, u16)> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
    use symphonia::core::meta::MetadataOptions;

    let mut bytes = init.to_vec();
    bytes.extend_from_slice(first);
    let source = MediaSourceStream::new(
        Box::new(ReadOnlySource::new(std::io::Cursor::new(bytes))),
        Default::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension("mp4");
    let mut format = symphonia::default::get_probe().probe(
        &hint,
        source,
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
    let rate = params
        .sample_rate
        .ok_or_else(|| anyhow!("sample rate ausente"))?;
    let channels = params
        .channels
        .as_ref()
        .map(|channels| channels.count() as u16)
        .unwrap_or(2);
    let bits = params.bits_per_sample.unwrap_or(16) as u16;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())?;
    if let Some(packet) = format.next_packet()? {
        if packet.track_id == track.id {
            let _ = decoder.decode(&packet)?;
        }
    }
    Ok((rate, channels, bits, bits))
}

fn load_env(path: PathBuf) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').trim_matches('\'');
        if std::env::var_os(key).is_none() {
            std::env::set_var(key, value);
        }
    }
}
