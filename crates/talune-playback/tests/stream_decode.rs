use anyhow::{anyhow, Result};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use talune_api::V1Client;
use talune_playback::cache;
use talune_playback::stream::decode::{spawn_decoder, PcmRing};
use talune_playback::stream::fetch::FetchError;
use talune_playback::stream::reader::SegmentReader;
use talune_playback::stream::source::StreamSource;
use talune_player::{Pull, Source};
use tokio::sync::mpsc;

#[test]
fn probes_non_seekable_mp4_stream() {
    let init = include_bytes!("fixtures/init.mp4");
    let first = include_bytes!("fixtures/seg1.m4s");
    let (rate, channels, bits, valid) = probe_stream(init, first).expect("probe");
    assert_eq!(rate, 44_100);
    assert_eq!(channels, 2);
    assert_eq!(bits, 16);
    assert_eq!(valid, 16);
}

#[test]
fn reader_returns_eof_only_after_channel_closes() {
    let (tx, rx) = channel();
    let mut reader = SegmentReader::new(Vec::new(), rx, Arc::new(AtomicBool::new(false)));
    tx.try_send(Ok(b"abc".to_vec())).unwrap();
    let mut out = [0u8; 8];
    assert_eq!(reader.read(&mut out).unwrap(), 3);
    let handle = std::thread::spawn(move || {
        let mut out = [0u8; 8];
        reader.read(&mut out).unwrap()
    });
    std::thread::sleep(Duration::from_millis(120));
    assert!(!handle.is_finished());
    drop(tx);
    assert_eq!(handle.join().unwrap(), 0);
}

#[test]
fn reader_surfaces_network_error_as_connection_aborted() {
    let (tx, rx) = channel();
    let mut reader = SegmentReader::new(Vec::new(), rx, Arc::new(AtomicBool::new(false)));
    tx.try_send(Err(FetchError::Network("caiu".to_string())))
        .unwrap();
    let mut out = [0u8; 8];
    let error = reader.read(&mut out).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionAborted);
}

#[test]
fn reader_records_fetch_error_for_refetch() {
    let (tx, rx) = channel();
    let slot = Arc::new(std::sync::Mutex::new(None));
    let mut reader = SegmentReader::new(Vec::new(), rx, Arc::new(AtomicBool::new(false)))
        .with_error_slot(slot.clone());
    tx.try_send(Err(FetchError::Expired)).unwrap();
    let mut out = [0u8; 8];
    assert!(reader.read(&mut out).is_err());
    assert_eq!(*slot.lock().unwrap(), Some(FetchError::Expired));
}

#[test]
fn reader_honours_cancel() {
    let (_tx, rx) = channel();
    let mut reader = SegmentReader::new(Vec::new(), rx, Arc::new(AtomicBool::new(true)));
    let mut out = [0u8; 8];
    let error = reader.read(&mut out).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionAborted);
}

#[test]
fn reader_seek_is_unsupported() {
    let (_tx, rx) = channel();
    let mut reader = SegmentReader::new(Vec::new(), rx, Arc::new(AtomicBool::new(false)));
    let error = reader.seek(SeekFrom::Start(0)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
}

#[test]
fn ring_applies_backpressure_and_returns_end() {
    let ring = PcmRing::new(4);
    assert!(ring.try_push(vec![0u8; 8], 2));
    assert!(ring.try_push(vec![0u8; 8], 2));
    assert!(!ring.try_push(vec![0u8; 8], 2));
    ring.close();
    let mut out = vec![0u8; 16];
    assert!(matches!(ring.pull(&mut out, 4), Pull::Frames(4)));
    assert!(matches!(ring.pull(&mut out, 4), Pull::End));
}

#[test]
fn empty_open_ring_returns_pending_without_blocking() {
    let ring = PcmRing::new(4);
    let worker = ring.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![0u8; 16];
        let _ = tx.send(worker.pull(&mut out, 4));
    });
    let pulled = rx
        .recv_timeout(Duration::from_millis(500))
        .expect("pull bloqueou com o ring vazio");
    assert!(matches!(pulled, Pull::Pending));
    let mut out = vec![0u8; 16];
    assert!(matches!(ring.pull(&mut out, 4), Pull::Pending));
    ring.close();
    assert!(matches!(ring.pull(&mut out, 4), Pull::End));
}

#[test]
fn ring_reports_empty_and_closed_state() {
    let ring = PcmRing::new(4);
    assert!(ring.is_empty());
    assert!(!ring.is_closed());
    assert!(ring.try_push(vec![0u8; 8], 2));
    assert!(!ring.is_empty());
    ring.close();
    assert!(ring.is_closed());
    let mut out = vec![0u8; 16];
    assert!(matches!(ring.pull(&mut out, 4), Pull::Frames(2)));
    assert!(ring.is_empty());
}

#[test]
fn decoder_thread_matches_full_decode() {
    let init = include_bytes!("fixtures/init.mp4");
    let first = include_bytes!("fixtures/seg1.m4s");
    let mut file = init.to_vec();
    file.extend_from_slice(first);
    let path = std::env::temp_dir().join("talune-stream-decode-fixture.m4a");
    let _ = fs::remove_file(&path);
    fs::write(&path, &file).unwrap();
    let full = talune_playback::decode(&path).unwrap();
    let _ = fs::remove_file(&path);

    let (tx, rx) = channel();
    tx.try_send(Ok(first.to_vec())).unwrap();
    drop(tx);
    let ring = PcmRing::new(44_100 * 3);
    let cancel = Arc::new(AtomicBool::new(false));
    let handle = spawn_decoder(
        SegmentReader::new(init.to_vec(), rx, cancel.clone()),
        "mp4",
        0,
        ring.clone(),
        cancel,
    );
    let pcm = drain(&ring);
    handle.join().unwrap();
    assert_eq!(fnv1a(&pcm), fnv1a(&full.pcm));
}

#[test]
fn decoder_thread_skips_frames() {
    let init = include_bytes!("fixtures/init.mp4");
    let first = include_bytes!("fixtures/seg1.m4s");
    let mut file = init.to_vec();
    file.extend_from_slice(first);
    let path = std::env::temp_dir().join("talune-stream-skip-fixture.m4a");
    let _ = fs::remove_file(&path);
    fs::write(&path, &file).unwrap();
    let full = talune_playback::decode(&path).unwrap();
    let _ = fs::remove_file(&path);

    let (tx, rx) = channel();
    tx.try_send(Ok(first.to_vec())).unwrap();
    drop(tx);
    let ring = PcmRing::new(44_100 * 3);
    let cancel = Arc::new(AtomicBool::new(false));
    let handle = spawn_decoder(
        SegmentReader::new(init.to_vec(), rx, cancel.clone()),
        "mp4",
        1000,
        ring.clone(),
        cancel,
    );
    let pcm = drain(&ring);
    handle.join().unwrap();
    assert_eq!(pcm, full.pcm[1000 * 4..]);
}

#[tokio::test]
async fn stream_open_uses_complete_cache_before_network() {
    let track_id = -999_999_999i64;
    let tone =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
    let bytes = fs::read(&tone).unwrap();
    let path = cache::store(track_id, "LOSSLESS", "flac", &bytes).unwrap();
    let client = V1Client::new("token-invalido".to_string(), "BR");
    let mut source = StreamSource::open(client, track_id, "LOSSLESS", false)
        .await
        .expect("cache hit");
    let mut out = vec![0u8; 4096];
    let Pull::Frames(frames) = source.pull(&mut out, 1024) else {
        panic!("sem frames");
    };
    assert!(frames > 0);
    let full = talune_playback::decode(&tone).unwrap();
    assert_eq!(&out[..frames * 4], &full.pcm[..frames * 4]);
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn file_source_seeks_to_requested_frame() {
    let track_id = -999_999_998i64;
    let tone =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
    let bytes = fs::read(&tone).unwrap();
    let path = cache::store(track_id, "LOSSLESS", "flac", &bytes).unwrap();
    let client = V1Client::new("token-invalido".to_string(), "BR");
    let mut source = StreamSource::open(client, track_id, "LOSSLESS", false)
        .await
        .expect("cache hit");
    source.seek(1000).unwrap();
    let mut out = vec![0u8; 4096];
    let Pull::Frames(frames) = source.pull(&mut out, 1024) else {
        panic!("sem frames");
    };
    let full = talune_playback::decode(&tone).unwrap();
    assert_eq!(
        &out[..frames * 4],
        &full.pcm[1000 * 4..1000 * 4 + frames * 4]
    );
    let _ = fs::remove_file(path);
}

#[tokio::test]
async fn file_source_late_seek_matches_full_decode() {
    let track_id = -999_999_994i64;
    let tone =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
    let bytes = fs::read(&tone).unwrap();
    let path = cache::store(track_id, "LOSSLESS", "flac", &bytes).unwrap();
    let client = V1Client::new("token-invalido".to_string(), "BR");
    let full = talune_playback::decode(&tone).unwrap();
    let frames = full.pcm.len() / 4;
    assert!(frames > 1_000);
    let target = (frames - 200) as u64;
    let mut source = StreamSource::open(client, track_id, "LOSSLESS", false)
        .await
        .expect("cache hit");
    assert_eq!(source.total_frames(), Some(frames as u64));
    source.seek(target).unwrap();
    let mut out = vec![0u8; 65_536];
    let Pull::Frames(pulled) = source.pull(&mut out, 16_384) else {
        panic!("sem frames");
    };
    assert!(pulled > 0);
    assert_eq!(
        &out[..pulled * 4],
        &full.pcm[target as usize * 4..target as usize * 4 + pulled * 4]
    );
    let _ = fs::remove_file(path);
}

fn drain(ring: &PcmRing) -> Vec<u8> {
    let mut pcm = Vec::new();
    let mut out = vec![0u8; 65_536];
    loop {
        match ring.pull(&mut out, 16_384) {
            Pull::Frames(frames) => {
                let bytes = frames * 4;
                pcm.extend_from_slice(&out[..bytes]);
            }
            Pull::End => break,
            Pull::Pending => continue,
            Pull::Failed(error) => panic!("decode falhou: {error}"),
        }
    }
    pcm
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

type SegmentChannel = (
    mpsc::Sender<Result<Vec<u8>, FetchError>>,
    mpsc::Receiver<Result<Vec<u8>, FetchError>>,
);

fn channel() -> SegmentChannel {
    mpsc::channel(3)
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
