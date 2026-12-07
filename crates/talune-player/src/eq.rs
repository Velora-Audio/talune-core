//! Equalizador de 5 bandas (biquads peaking) + limiter, portado do
//! engine do TIDALGPUI (`eq.rs`/`limiter.rs`): processa PCM 16/32-bit
//! entrelaçado no caminho de saída do player.

/// Bandas do EQ (Hz) e ganho por banda em dB (-12..=+12).
pub const BANDS_HZ: [f32; 5] = [60.0, 230.0, 910.0, 3_600.0, 14_000.0];
const Q: f32 = 1.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqSettings {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands_db: [f32; 5],
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            preamp_db: 0.0,
            bands_db: [0.0; 5],
        }
    }
}

impl EqSettings {
    pub fn flat() -> Self {
        Self::default()
    }

    pub fn is_flat(&self) -> bool {
        !self.enabled
            || (self.preamp_db.abs() <= f32::EPSILON
                && self.bands_db.iter().all(|gain| gain.abs() <= f32::EPSILON))
    }
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn peaking(sample_rate: f32, freq: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * (freq / sample_rate.max(1.0)).min(0.49);
        let alpha = w0.sin() / (2.0 * Q);
        let cos = w0.cos();
        let (b0, b1, b2) = (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a);
        let (a0, a1, a2) = (1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a);
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            ..Default::default()
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Limiter simples: teto com ataque instantâneo e release suave.
#[derive(Clone, Copy, Debug)]
pub struct Limiter {
    ceiling: f32,
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            ceiling: 0.99,
            gain: 1.0,
        }
    }
}

impl Limiter {
    fn process(&mut self, x: f32) -> f32 {
        let peak = x.abs();
        if peak > self.ceiling {
            self.gain = self.ceiling / peak;
        } else {
            // Release: volta a 1.0 devagar.
            self.gain += (1.0 - self.gain) * 0.001;
            if self.gain > 1.0 {
                self.gain = 1.0;
            }
        }
        (x * self.gain).clamp(-1.0, 1.0)
    }
}

/// Processador com estado por canal (até 2 canais por banda).
pub struct EqProcessor {
    settings: EqSettings,
    filters: [[Biquad; 2]; 5],
    limiter: Limiter,
    sample_rate: u32,
}

impl EqProcessor {
    pub fn new(settings: EqSettings, sample_rate: u32) -> Self {
        let mut processor = Self {
            settings,
            filters: [[Biquad::default(); 2]; 5],
            limiter: Limiter::default(),
            sample_rate: 0,
        };
        processor.retune(sample_rate);
        processor
    }

    pub fn set_settings(&mut self, settings: EqSettings) {
        self.settings = settings;
        self.retune(self.sample_rate);
    }

    fn retune(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate;
        for (band, freq) in BANDS_HZ.iter().enumerate() {
            for channel in self.filters[band].iter_mut() {
                *channel = Biquad::peaking(sample_rate as f32, *freq, self.settings.bands_db[band]);
            }
        }
    }

    /// Processa PCM entrelaçado (16 ou 32-bit) no lugar.
    pub fn process_bytes(&mut self, data: &mut [u8], bits: u16, channels: u16) {
        if self.settings.is_flat() || channels == 0 {
            return;
        }
        let channels = channels.min(2) as usize;
        let preamp = 10f32.powf(self.settings.preamp_db / 20.0);
        match bits {
            16 => {
                for (index, frame) in data.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let channel = (index % channels.max(1)).min(1);
                    let sample = i16::from_le_bytes([frame[0], frame[1]]) as f32 / 32_768.0;
                    let out = self.process_sample(sample * preamp, channel);
                    let value = (out * 32_767.0).clamp(-32_768.0, 32_767.0) as i16;
                    frame.copy_from_slice(&value.to_le_bytes());
                }
            }
            32 => {
                for (index, frame) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let channel = (index % channels.max(1)).min(1);
                    let sample = i32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]])
                        as f32
                        / 2_147_483_648.0;
                    let out = self.process_sample(sample * preamp, channel);
                    let value =
                        (out * 2_147_483_647.0).clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
                    frame.copy_from_slice(&value.to_le_bytes());
                }
            }
            _ => {}
        }
    }

    fn process_sample(&mut self, mut sample: f32, channel: usize) -> f32 {
        for filter in self.filters.iter_mut() {
            sample = filter[channel].process(sample);
        }
        self.limiter.process(sample)
    }

    /// Processa float normalizado entrelaçado no lugar (o caminho do
    /// crossfade, que já está em float para o limiter ver os overs).
    pub fn process_float(&mut self, samples: &mut [f64], channels: usize) {
        if self.settings.is_flat() || channels == 0 {
            return;
        }
        let channels = channels.min(2);
        let preamp = 10f32.powf(self.settings.preamp_db / 20.0);
        for (index, sample) in samples.iter_mut().enumerate() {
            let channel = (index % channels.max(1)).min(1);
            let out = self.process_sample(*sample as f32 * preamp, channel);
            *sample = f64::from(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, sample_rate: u32, frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for i in 0..frames {
            let t = i as f32 / sample_rate as f32;
            let sample = (2.0 * std::f32::consts::PI * freq * t).sin() * 0.5;
            out.extend_from_slice(&((sample * 32_767.0) as i16).to_le_bytes());
        }
        out
    }

    fn rms(data: &[u8]) -> f32 {
        let sum: f32 = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|frame| {
                let sample = i16::from_le_bytes(*frame) as f32 / 32_768.0;
                sample * sample
            })
            .sum();
        (sum / (data.len() / 2) as f32).sqrt()
    }

    #[test]
    fn flat_eq_is_transparent() {
        let mut data = sine(1_000.0, 48_000, 480);
        let original = data.clone();
        EqProcessor::new(EqSettings::flat(), 48_000).process_bytes(&mut data, 16, 1);
        assert_eq!(data, original);
    }

    #[test]
    fn boost_raises_band_level() {
        let mut settings = EqSettings::flat();
        settings.enabled = true;
        settings.bands_db[2] = 12.0; // 910 Hz
        let mut data = sine(910.0, 48_000, 4_800);
        let before = rms(&data);
        EqProcessor::new(settings, 48_000).process_bytes(&mut data, 16, 1);
        let after = rms(&data[4_800..]); // depois do transiente do filtro
        assert!(
            after > before * 1.5,
            "boost deve subir o nivel: {before} -> {after}"
        );
    }

    #[test]
    fn limiter_caps_peaks() {
        let mut limiter = Limiter::default();
        assert!(limiter.process(2.0).abs() <= 1.0);
        assert!(limiter.process(-2.0).abs() <= 1.0);
    }
}
