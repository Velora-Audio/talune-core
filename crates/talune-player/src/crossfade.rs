//! Crossfade de potência igual: o fim de uma faixa por cima do começo da
//! próxima.
//!
//! Quando a faixa se aproxima do fim natural e a próxima já está carregada e
//! PRONTA, o motor instala a próxima como corrente e guarda a antiga aqui,
//! que continua sendo puxada da fonte dela. Os primeiros frames da nova
//! recebem a antiga somada por baixo — a nova subindo e a antiga descendo em
//! curvas de potência igual (`sin`/`cos` de `progresso·π/2`: os quadrados
//! somam 1, então o volume percebido não oscila na junção).
//!
//! A mistura acontece no domínio float sem clamp, para o limiter
//! (`catch_overs`) ver os overs da soma; a quantização final prende no fundo
//! de escala. Regras de engate: só no fim NATURAL da faixa; só com a próxima
//! PRONTA; só com o MESMO formato (taxas diferentes juntam gapless seco); e
//! nunca em bit-perfect (nem com ganho de software `1.0`). Um skip manual
//! derruba o `outgoing` na hora.

use crate::audio::AudioFormat;
use crate::source::{Pull, SourceHandle};

/// Teto do crossfade, em milissegundos: mais de 12 s não é crossfade,
/// é outra faixa tocando por cima.
pub const MAX_CROSSFADE_MS: u32 = 12_000;
/// Menos que isso de faixa restante não é uma sobreposição: a junção é
/// gapless seco.
pub const MIN_CROSSFADE_MS: f64 = 50.0;

/// Os ganhos, de entrada e de saída, `frame` frames dentro de uma
/// sobreposição de `frames`: potência igual, então os quadrados somam
/// sempre 1.
pub fn gains(frame: usize, frames: usize) -> (f64, f64) {
    let progress = (frame as f64 / frames.max(1) as f64).clamp(0.0, 1.0);
    let angle = progress * std::f64::consts::FRAC_PI_2;
    (angle.sin(), angle.cos())
}

/// O que o motor sabe na hora de decidir se engata a sobreposição.
#[derive(Debug, Clone, Copy)]
pub struct EngageRequest {
    /// Crossfade pedido em ms (0 = desligado).
    pub crossfade_ms: u32,
    /// Saída bit-perfect (exclusiva, sem conversão): nunca mistura.
    pub bit_perfect: bool,
    /// Ganho de software efetivo; 1.0 é passthrough, sem mistura.
    pub effective_volume: f32,
    /// A próxima faixa está carregada e pronta no slot.
    pub next_ready: bool,
    /// A próxima tem o mesmo formato (taxa, canais, bits).
    pub formats_equal: bool,
    /// Frames que restam da faixa corrente.
    pub remaining_frames: u64,
    /// Taxa da faixa corrente em Hz.
    pub sample_rate: u32,
}

/// Decide se o fim natural engata a sobreposição: `Some(frames)` com o
/// tamanho dela (o que resta da antiga, ≤ pedido e ≥ 50 ms) ou `None`
/// para o gapless seco.
pub fn should_engage(request: &EngageRequest) -> Option<usize> {
    if request.crossfade_ms == 0 {
        return None;
    }
    if request.bit_perfect {
        return None;
    }
    if (request.effective_volume - 1.0).abs() <= f32::EPSILON {
        return None;
    }
    if !request.next_ready || !request.formats_equal {
        return None;
    }
    let rate = u64::from(request.sample_rate.max(1));
    let cap = u64::from(request.crossfade_ms) * rate / 1000;
    let floor = (MIN_CROSSFADE_MS / 1000.0 * f64::from(request.sample_rate.max(1))).round() as u64;
    if request.remaining_frames > cap || request.remaining_frames < floor {
        return None;
    }
    usize::try_from(request.remaining_frames).ok()
}

/// A faixa que sai, ainda puxada da fonte dela por baixo da que entra.
pub struct Crossfade {
    /// A fonte da faixa que sai (o cursor segue de onde o motor parou).
    source: SourceHandle,
    /// Canais e bits do fluxo (o formato é o mesmo dos dois lados).
    format: AudioFormat,
    /// O ganho de volume da faixa que sai: ela o mantém até o fim (o
    /// volume é aplicado antes do crossfade).
    factor: f32,
    /// Frames da sobreposição, e frames já misturados.
    frames: usize,
    done: usize,
}

impl Crossfade {
    /// Uma sobreposição de `frames` entre a faixa que sai (`source`, já
    /// tocando com o volume `factor`) e a que entra.
    pub(crate) fn new(
        source: SourceHandle,
        format: AudioFormat,
        factor: f32,
        frames: usize,
    ) -> Self {
        Self {
            source,
            format,
            factor,
            frames: frames.max(1),
            done: 0,
        }
    }

    /// Os frames que a sobreposição ainda tem para misturar.
    pub fn remaining_frames(&self) -> usize {
        self.frames.saturating_sub(self.done)
    }

    /// A sobreposição acabou: nada mais a somar.
    pub fn finished(&self) -> bool {
        self.done >= self.frames
    }

    /// Mixa a faixa que sai em `mixed` (float normalizado entrelaçado, com
    /// o volume da faixa NOVA já aplicado): `mixed` entra e a antiga sai em
    /// curvas de potência igual, sem clamp — a soma pode passar do fundo de
    /// escala, e é para isso que a cadeia tem o limiter (`catch_overs`)
    /// depois. Uma antiga que atrasou é silêncio onde não tem o que dar.
    pub(crate) fn mix_float(&mut self, mixed: &mut [f64]) {
        let channels = usize::from(self.format.channels.max(1));
        let sample_bytes = usize::from(self.format.bits.max(8) / 8).clamp(2, 4);
        let frame_bytes = channels * sample_bytes;
        let frames = mixed.len() / channels.max(1);
        let pairs = frames.min(self.remaining_frames());
        let mut outgoing = vec![0u8; pairs * frame_bytes];
        let pulled = match self.source.lock() {
            Ok(mut source) => match source.pull(&mut outgoing, pairs) {
                Pull::Frames(frames) => frames,
                Pull::Pending | Pull::End | Pull::Failed(_) => 0,
            },
            Err(_) => 0,
        };
        let factor = f64::from(self.factor);
        for frame in 0..pairs {
            let (rise, fall) = gains(self.done + frame, self.frames);
            for channel in 0..channels {
                let at = frame * frame_bytes + channel * sample_bytes;
                let missing = frame >= pulled;
                let out = if missing {
                    0.0
                } else {
                    read_normalized(&outgoing[at..at + sample_bytes], self.format.bits) * factor
                };
                let slot = &mut mixed[frame * channels + channel];
                *slot = *slot * rise + out * fall;
            }
        }
        self.done += pairs;
    }
}

/// PCM little-endian 16/32-bit para float normalizado [-1.0, 1.0).
pub(crate) fn pcm_to_float(data: &[u8], bits: u16) -> Vec<f64> {
    if bits <= 16 {
        data.as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| f64::from(i16::from_le_bytes(*chunk)) / 32_768.0)
            .collect()
    } else {
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f64::from(i32::from_le_bytes(*chunk)) / 2_147_483_648.0)
            .collect()
    }
}

/// Float normalizado de volta para PCM little-endian, arredondando e
/// prendendo no fundo de escala.
pub(crate) fn float_to_pcm(samples: &[f64], bits: u16) -> Vec<u8> {
    if bits <= 16 {
        let mut out = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            let value = (sample * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    } else {
        let mut out = Vec::with_capacity(samples.len() * 4);
        for sample in samples {
            let value = (sample * 2_147_483_648.0)
                .round()
                .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }
}

/// Lê uma amostra PCM little-endian normalizada em [-1.0, 1.0).
fn read_normalized(bytes: &[u8], bits: u16) -> f64 {
    if bits <= 16 {
        f64::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0
    } else {
        f64::from(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])) / 2_147_483_648.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Decoded;
    use crate::source::DecodedSource;
    use std::sync::{Arc, Mutex};

    const RATE: u32 = 44_100;

    fn request() -> EngageRequest {
        EngageRequest {
            crossfade_ms: 2_000,
            bit_perfect: false,
            effective_volume: 0.5,
            next_ready: true,
            formats_equal: true,
            remaining_frames: 5_000,
            sample_rate: RATE,
        }
    }

    /// As curvas de potência igual: quadrados somam 1 em todo ponto da
    /// sobreposição, e o meio tem nível igual nas duas.
    #[test]
    fn crossfade_equal_power_and_cap() {
        assert_eq!(gains(0, 100), (0.0, 1.0));
        let (rise, fall) = gains(100, 100);
        assert!((rise - 1.0).abs() < 1e-12 && fall.abs() < 1e-12);
        for frame in 0..=100 {
            let (rise, fall) = gains(frame, 100);
            assert!((rise * rise + fall * fall - 1.0).abs() < 1e-12);
        }
        let (rise, fall) = gains(50, 100);
        assert!((rise - fall).abs() < 1e-12, "nível no meio");
        assert_eq!(MAX_CROSSFADE_MS, 12_000);
    }

    /// Só no fim NATURAL (restando ≤ pedido e ≥ 50 ms) e com a MESMA taxa:
    /// sem a próxima pronta, com outro formato ou longe do fim, gapless.
    #[test]
    fn crossfade_only_natural_and_equal_rate() {
        assert_eq!(should_engage(&request()), Some(5_000));

        let far = EngageRequest {
            remaining_frames: 2_000u64 * u64::from(RATE) / 1000 + 1,
            ..request()
        };
        assert_eq!(should_engage(&far), None, "longe do fim não engata");

        let sliver = EngageRequest {
            remaining_frames: 10,
            ..request()
        };
        assert_eq!(should_engage(&sliver), None, "menos de 50 ms é gapless");

        let unready = EngageRequest {
            next_ready: false,
            ..request()
        };
        assert_eq!(should_engage(&unready), None, "sem a próxima pronta");

        let other_rate = EngageRequest {
            formats_equal: false,
            ..request()
        };
        assert_eq!(should_engage(&other_rate), None, "outra taxa é gapless");

        let off = EngageRequest {
            crossfade_ms: 0,
            ..request()
        };
        assert_eq!(should_engage(&off), None, "crossfade 0 desliga");
    }

    /// Bit-perfect (ou ganho de software 1.0): nunca mistura, mesmo com
    /// crossfade pedido e a próxima pronta.
    #[test]
    fn bit_perfect_disables_crossfade() {
        let perfect = EngageRequest {
            bit_perfect: true,
            ..request()
        };
        assert_eq!(should_engage(&perfect), None);

        let unity = EngageRequest {
            effective_volume: 1.0,
            ..request()
        };
        assert_eq!(should_engage(&unity), None, "volume 1.0 é passthrough");
    }

    fn decoded_dc(level: i16, frames: usize) -> Decoded {
        let mut pcm = Vec::with_capacity(frames * 4);
        for _ in 0..frames * 2 {
            pcm.extend_from_slice(&level.to_le_bytes());
        }
        Decoded {
            sample_rate: RATE,
            channels: 2,
            bits: 16,
            valid_bits: 16,
            pcm,
        }
    }

    /// As duas fontes soam juntas: a nova sobe e a antiga desce, e no meio
    /// as duas pesam igual.
    #[test]
    fn mix_float_blends_two_sources() {
        let format = AudioFormat {
            sample_rate: RATE,
            channels: 2,
            bits: 16,
            valid_bits: 16,
        };
        let outgoing = DecodedSource::new(Arc::new(decoded_dc(8_000, 100)));
        let handle: SourceHandle = Arc::new(Mutex::new(Box::new(outgoing)));
        let mut fade = Crossfade::new(handle, format, 0.5, 100);
        assert_eq!(fade.remaining_frames(), 100);
        assert!(!fade.finished());

        let incoming = decoded_dc(-8_000, 100).pcm;
        let mut mixed = pcm_to_float(&incoming, 16);
        for sample in &mut mixed {
            *sample *= 0.5;
        }
        fade.mix_float(&mut mixed);
        assert!(fade.finished());
        assert_eq!(fade.remaining_frames(), 0);

        let first = mixed[0];
        let last = mixed[mixed.len() - 2];
        assert!(
            first > 0.10 && first < 0.13,
            "o começo é a antiga em 0.5: {first}"
        );
        assert!(
            last < -0.11 && last > -0.13,
            "o fim é a nova em 0.5: {last}"
        );
        let mid = mixed[mixed.len() / 2];
        assert!(mid.abs() < 0.001, "no meio as duas se anulam: {mid}");
    }

    /// A antiga que acabou no meio da sobreposição é silêncio dali em
    /// diante (só a nova, subindo).
    #[test]
    fn mix_float_short_outgoing_is_silence() {
        let format = AudioFormat {
            sample_rate: RATE,
            channels: 2,
            bits: 16,
            valid_bits: 16,
        };
        let outgoing = DecodedSource::new(Arc::new(decoded_dc(8_000, 10)));
        let handle: SourceHandle = Arc::new(Mutex::new(Box::new(outgoing)));
        let mut fade = Crossfade::new(handle, format, 1.0, 100);

        let incoming = decoded_dc(4_000, 100).pcm;
        let mut mixed = pcm_to_float(&incoming, 16);
        fade.mix_float(&mut mixed);

        let late = mixed[mixed.len() - 2];
        let (rise, _) = gains(99, 100);
        let expected = f64::from(4_000) / 32_768.0 * rise;
        assert!(
            (late - expected).abs() < 1e-9,
            "sem a antiga, só a nova subindo: {late} ~ {expected}"
        );
    }

    /// A conversão PCM→float→PCM é bit-exata (escala por potência de 2).
    #[test]
    fn float_roundtrip_is_bit_exact() {
        let mut pcm = Vec::new();
        for sample in [i16::MIN, -8_000, -1, 0, 1, 8_000, i16::MAX] {
            pcm.extend_from_slice(&sample.to_le_bytes());
        }
        let floats = pcm_to_float(&pcm, 16);
        assert_eq!(float_to_pcm(&floats, 16), pcm);

        let mut wide = Vec::new();
        for sample in [i32::MIN, -1_000_000, 0, 1_000_000, i32::MAX] {
            wide.extend_from_slice(&sample.to_le_bytes());
        }
        let floats = pcm_to_float(&wide, 32);
        assert_eq!(float_to_pcm(&floats, 32), wide);
    }
}
