use anyhow::{anyhow, Result};
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use talune_playback::stream::fetch::FetchError;
use talune_playback::stream::reader::SegmentReader;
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
fn reader_honours_cancel() {
    let (_tx, rx) = channel();
    let mut reader = SegmentReader::new(Vec::new(), rx, Arc::new(AtomicBool::new(true)));
    let mut out = [0u8; 8];
    let error = reader.read(&mut out).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
}

#[test]
fn reader_seek_is_unsupported() {
    let (_tx, rx) = channel();
    let mut reader = SegmentReader::new(Vec::new(), rx, Arc::new(AtomicBool::new(false)));
    let error = reader.seek(SeekFrom::Start(0)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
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
