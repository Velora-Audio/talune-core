use std::fs::File;
use std::path::PathBuf;
use talune_playback::stream::file::FileSource;
use talune_playback::stream::mp4;
use talune_player::{Pull, Source};

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[test]
fn decoder_reader_matches_file_decode() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
    let file = File::open(&path).unwrap();
    let streamed = talune_playback::decode_reader(file, Some("flac")).unwrap();
    let full = talune_playback::decode(&path).unwrap();
    assert_eq!(fnv1a(&streamed.pcm), fnv1a(&full.pcm));
    assert_eq!(streamed.format(), full.format());
}

#[test]
fn decodes_flac_fixture() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
    let decoded = talune_playback::decode(&path).expect("decode");

    assert_eq!(decoded.sample_rate, 44_100);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.bits, 16);
    assert_eq!(decoded.valid_bits, 16);
    assert_eq!(decoded.pcm.len(), 17_640);
    assert_eq!(fnv1a(&decoded.pcm), 0xe438_b56a_bf1e_37f9);
}

#[test]
fn decodes_aac_lc_from_its_first_music_frame() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/aac-lc.mp4");
    let decoded = talune_playback::decode(&path).expect("decode");

    assert_eq!(decoded.sample_rate, 44_100);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.bits, 16);
    assert_eq!(decoded.pcm.len(), 44_100 * 4);
    let onset = decoded
        .pcm
        .as_chunks::<4>()
        .0
        .iter()
        .position(|frame| {
            let sample = i16::from_le_bytes([frame[0], frame[1]]);
            sample.unsigned_abs() > 327
        })
        .expect("onset");
    assert!((4_409..=4_413).contains(&onset), "onset em {onset}");
}

#[test]
fn decodes_he_aac_at_the_sbr_rate() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/he-aac.mp4");
    let decoded = talune_playback::decode(&path).expect("decode");

    assert_eq!(decoded.sample_rate, 44_100);
    assert_eq!(decoded.channels, 2);
    assert!(decoded.pcm.len() > 40_000 * 4);
}

#[test]
fn aac_seek_adds_the_priming_to_the_target() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/aac-lc.mp4");
    let full = talune_playback::decode(&path).expect("decode");
    let mut source = FileSource::open(&path).expect("open");
    source.seek(1_000).expect("seek");
    let mut out = vec![0u8; 65_536];
    let Pull::Frames(frames) = source.pull(&mut out, 16_384) else {
        panic!("sem frames");
    };
    let expected = &full.pcm[1_000 * 4..1_000 * 4 + frames * 4];
    assert_eq!(&out[..frames * 4], expected);
    assert_eq!(
        mp4::trim_from_path(&path),
        Some(mp4::Trim {
            timescale: 44_100,
            priming: 1_024,
            length: Some(44_100),
        })
    );
}
