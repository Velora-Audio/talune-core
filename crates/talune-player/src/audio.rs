pub use talune_protocol::payloads::AudioFormat;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub valid_bits: u16,
    pub pcm: Vec<u8>,
}

impl Decoded {
    pub fn format(&self) -> AudioFormat {
        AudioFormat {
            sample_rate: self.sample_rate,
            channels: self.channels,
            bits: self.bits,
            valid_bits: self.valid_bits,
        }
    }

    pub fn frame_bytes(&self) -> usize {
        frame_bytes(&self.format())
    }

    pub fn frames(&self) -> usize {
        self.pcm.len().checked_div(self.frame_bytes()).unwrap_or(0)
    }
}

pub fn frame_bytes(format: &AudioFormat) -> usize {
    usize::from(format.channels) * usize::from(format.bits / 8)
}

pub fn apply_volume(data: &mut [u8], bits: u16, volume: f32) {
    if (volume - 1.0).abs() <= f32::EPSILON {
        return;
    }
    if bits <= 16 {
        for chunk in data.as_chunks_mut::<2>().0 {
            let sample = i16::from_le_bytes([chunk[0], chunk[1]]);
            let scaled = (sample as f32 * volume).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            chunk.copy_from_slice(&scaled.to_le_bytes());
        }
    } else {
        for chunk in data.as_chunks_mut::<4>().0 {
            let sample = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let scaled =
                (sample as f64 * volume as f64).clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            chunk.copy_from_slice(&scaled.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_container_size() {
        let decoded = Decoded {
            sample_rate: 44_100,
            channels: 2,
            bits: 32,
            valid_bits: 24,
            pcm: vec![0; 80],
        };
        assert_eq!(decoded.frame_bytes(), 8);
        assert_eq!(decoded.frames(), 10);
    }

    #[test]
    fn unity_volume_keeps_samples_exact() {
        let mut data = 1234i16.to_le_bytes().to_vec();
        apply_volume(&mut data, 16, 1.0);
        assert_eq!(i16::from_le_bytes([data[0], data[1]]), 1234);
    }

    #[test]
    fn half_volume_scales_32_bit_samples() {
        let mut data = 1_000_000i32.to_le_bytes().to_vec();
        apply_volume(&mut data, 32, 0.5);
        assert_eq!(
            i32::from_le_bytes([data[0], data[1], data[2], data[3]]),
            500_000
        );
    }
}
