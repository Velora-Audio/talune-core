use std::fs::File;
use std::path::PathBuf;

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
