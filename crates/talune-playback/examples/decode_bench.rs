use std::path::PathBuf;
use std::time::Instant;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn main() {
    let path = PathBuf::from(std::env::args().nth(1).expect("caminho do arquivo"));
    let runs = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(3);
    let dump = std::env::args().nth(3);
    let mut times = Vec::with_capacity(runs);
    let mut signature = None;

    for _ in 0..runs {
        let start = Instant::now();
        let decoded = talune_playback::decode(&path).expect("decode");
        let elapsed = start.elapsed().as_secs_f64();
        if let Some(output) = dump.as_ref() {
            std::fs::write(output, &decoded.pcm).expect("dump");
        }
        let current = (
            fnv1a(&decoded.pcm),
            decoded.pcm.len(),
            decoded.sample_rate,
            decoded.channels,
            decoded.bits,
            decoded.valid_bits,
        );
        if let Some(previous) = signature {
            assert_eq!(previous, current, "PCM divergiu entre execuções");
        }
        signature = Some(current);
        times.push(elapsed);
    }

    times.sort_by(|left, right| left.partial_cmp(right).unwrap());
    let (hash, bytes, rate, channels, bits, valid_bits) = signature.unwrap();
    println!(
        "file={} runs={} median_ms={:.3} min_ms={:.3} max_ms={:.3} bytes={} rate={} channels={} bits={} valid={} fnv={:016x}",
        path.display(),
        runs,
        times[times.len() / 2] * 1000.0,
        times[0] * 1000.0,
        times[times.len() - 1] * 1000.0,
        bytes,
        rate,
        channels,
        bits,
        valid_bits,
        hash
    );
}
