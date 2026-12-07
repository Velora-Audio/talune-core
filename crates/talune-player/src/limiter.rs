//! Limitador com look-ahead para a saída final: só os overs do `catch_overs`.
//!
//! A cadeia é anel → volume → crossfade → EQ → limiter → saída. Nada antes
//! dele estoura o fundo de escala além do que o próprio caminho soma (o
//! crossfade, dois sinais no mesmo instante): por isso o modo usado é
//! `catch_overs` — sem knee, sem headroom, **passthrough bit-exato** para
//! tudo que cabe no fundo de escala, e só um sinal que realmente estouraria
//! (a soma de um crossfade) é segurado. Um master que pica em 0 dBFS toca
//! como foi feito.
//!
//! Aritmética com as constantes, o mesmo ganho em todos os canais e o degrau
//! final que chega em `1.0` exato (para os samples voltarem a passar
//! bit-exatos depois de um over). Generalizado para N canais (o estéreo é o
//! caso comum); cada bloco aplica um ganho só, mandado pelo pico do bloco.

use std::collections::VecDeque;

/// Limiar do limitador, abaixo do fundo de escala para os picos
/// inter-amostra (com o `KNEE_DB`, o ganho unitário começa em −2 dBFS).
/// O `catch_overs` não usa nem ele nem o knee.
pub const THRESHOLD_DB: f64 = -1.0;
/// Largura do knee suave abaixo do limiar.
pub const KNEE_DB: f64 = 2.0;
/// Ataque e release em milissegundos.
pub const ATTACK_MS: f64 = 1.5;
/// Release do limitador.
pub const RELEASE_MS: f64 = 100.0;
/// Look-ahead: tempo para o ataque assentar antes do pico chegar.
pub const LOOKAHEAD_MS: f64 = 8.0;

/// Coeficiente de suavização de uma constante de tempo em milissegundos:
/// a fração da distância que falta viajar a cada sample.
fn coefficient(ms: f64, sample_rate: f64) -> f64 {
    if ms <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (ms / 1000.0 * sample_rate)).exp()
}

fn to_db(linear: f64) -> f64 {
    20.0 * linear.max(1e-12).log10()
}

fn from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Redução de ganho para um sinal `over_db` acima do limiar: curva
/// quadrática numa largura `knee_db` (zero é knee duro — o `catch_overs`).
fn reduction_db(over_db: f64, knee_db: f64) -> f64 {
    if over_db <= -knee_db / 2.0 {
        0.0
    } else if over_db >= knee_db / 2.0 {
        over_db
    } else {
        let above = over_db + knee_db / 2.0;
        above * above / (2.0 * knee_db)
    }
}

/// Estado do limitador entre um bloco e outro.
pub struct Limiter {
    /// Ganho linear corrente. Um é nenhuma redução.
    gain: f64,
    attack: f64,
    release: f64,
    channels: usize,
    /// Frames atrasados do look-ahead, o mais antigo primeiro. O silêncio
    /// inicial preserva o tamanho dos blocos.
    held: VecDeque<Vec<f64>>,
}

impl Limiter {
    /// Limitador para fluxos de `sample_rate` Hz com `channels` canais.
    pub fn new(sample_rate: f64, channels: usize) -> Self {
        let channels = channels.max(1);
        let lookahead = Self::delay_frames(sample_rate).max(1);
        Self {
            gain: 1.0,
            attack: coefficient(ATTACK_MS, sample_rate),
            release: coefficient(RELEASE_MS, sample_rate),
            channels,
            held: VecDeque::from(vec![vec![0.0; channels]; lookahead]),
        }
    }

    /// Frames presos no look-ahead a `sample_rate` Hz (8 ms).
    pub fn delay_frames(sample_rate: f64) -> usize {
        ((LOOKAHEAD_MS / 1000.0 * sample_rate).round() as usize).max(1)
    }

    /// Frames ainda presos no look-ahead (o atraso corrente).
    pub fn delay(&self) -> usize {
        self.held.len()
    }

    /// Segura `frames` (entrelaçado) em `full_scale` só onde eles
    /// passarem dele: abaixo, nada muda, bit a bit, assim que uma redução
    /// anterior soltar. O atraso do look-ahead é interno ao bloco.
    pub fn catch_overs(&mut self, frames: &mut [f64], full_scale: f64) {
        self.run(frames, full_scale, 0.0, 0.0);
    }

    /// O ganho corrente (1.0 é nenhuma redução).
    pub fn gain(&self) -> f64 {
        self.gain
    }

    /// Retoma de um ganho guardado (só o ganho atravessa uma reconstrução).
    pub fn restore_gain(&mut self, gain: f64) {
        self.gain = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }

    fn run(&mut self, frames: &mut [f64], full_scale: f64, threshold_db: f64, knee_db: f64) {
        if !(full_scale.is_finite() && full_scale > 0.0) {
            return;
        }
        let threshold_db = to_db(full_scale) + threshold_db;
        let ceiling = full_scale;
        for frame in frames.chunks_mut(self.channels) {
            // O ganho sai do frame que CHEGA e é aplicado ao frame
            // atrasado: o canal mais alto manda em todos (imagem estéreo).
            let peak = frame
                .iter()
                .fold(0.0f64, |loudest, sample| loudest.max(sample.abs()));
            let reduction = reduction_db(to_db(peak) - threshold_db, knee_db);
            let target = if reduction > 0.0 {
                from_db(-reduction)
            } else {
                1.0
            };
            // Reduz rápido e restaura devagar.
            let coefficient = if target < self.gain {
                self.attack
            } else {
                self.release
            };
            self.gain += (target - self.gain) * coefficient;
            if target == 1.0 && 1.0 - self.gain < 1e-4 {
                // A suavização só se aproxima da unidade: chega nela, para
                // os samples voltarem a passar exatos (o degrau é abaixo
                // de 0,001 dB).
                self.gain = 1.0;
            }

            let mut held = vec![0.0; self.channels];
            for (slot, sample) in held.iter_mut().zip(frame.iter()) {
                *slot = *sample;
            }
            self.held.push_back(held);
            let due = self.held.pop_front().unwrap_or(vec![0.0; self.channels]);
            for (sample, held) in frame.iter_mut().zip(due) {
                // Guarda contra o estouro numérico depois da redução.
                *sample = (held * self.gain).clamp(-ceiling, ceiling);
            }
        }
    }

    /// Os frames ainda presos no look-ahead, no ganho presente, entrelaçados;
    /// o limitador guarda silêncio no lugar deles depois. Tirado ANTES de
    /// o limitador ser trocado, nada do que ele segurava se perde.
    pub fn drain(&mut self) -> Vec<f64> {
        let length = self.held.len();
        let gain = self.gain;
        let channels = self.channels;
        let out = self
            .held
            .drain(..)
            .flat_map(|frame| {
                let mut padded = vec![0.0; channels];
                for (slot, sample) in padded.iter_mut().zip(frame) {
                    *slot = sample * gain;
                }
                padded
            })
            .collect();
        self.held
            .extend(std::iter::repeat_with(|| vec![0.0; channels]).take(length));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 44_100.0;
    /// Frames presos no look-ahead a 44,1 kHz.
    const DELAY: usize = 353;

    fn tone(level: f64, frames: usize) -> Vec<f64> {
        (0..frames * 2).map(|_| level).collect()
    }

    fn peak(samples: &[f64]) -> f64 {
        samples
            .iter()
            .fold(0.0f64, |loudest, sample| loudest.max(sample.abs()))
    }

    /// Abaixo do fundo de escala, o `catch_overs` não toca em nada: a
    /// saída depois do atraso é EXATAMENTE a entrada, bit a bit — mesmo
    /// num master que pica em 0 dBFS — e o atraso é o silêncio declarado.
    #[test]
    fn limiter_passthrough_below_full_scale() {
        let mut limiter = Limiter::new(RATE, 2);
        let music: Vec<f64> = (0..44_100)
            .map(|i| (f64::from(i) * 0.0713).sin() * 32_767.0 / 32_768.0)
            .collect();
        let mut samples = music.clone();
        limiter.catch_overs(&mut samples, 1.0);
        assert!(
            samples[..DELAY * 2].iter().all(|sample| *sample == 0.0),
            "o look-ahead é silêncio inicial"
        );
        assert!(
            samples[DELAY * 2..] == music[..music.len() - DELAY * 2],
            "abaixo do fundo de escala o sinal passa bit-exato"
        );
        assert_eq!(limiter.gain, 1.0);
    }

    /// Um over (a soma de um crossfade) é segurado no fundo de escala, e o
    /// MESMO ganho vale para os dois canais — o canal baixo desce junto —
    /// e depois o ganho volta a `1.0` exato, para o que segue passar de
    /// novo bit-exato.
    #[test]
    fn limiter_catches_an_over_leaving_the_stereo_image() {
        let mut limiter = Limiter::new(RATE, 2);
        let mut over: Vec<f64> = (0..DELAY * 4).flat_map(|_| [1.5, 0.25]).collect();
        limiter.catch_overs(&mut over, 1.0);
        assert!(peak(&over) <= 1.0, "nada sai acima do fundo de escala");
        assert!(limiter.gain() < 1.0, "um over tem de reduzir o ganho");
        assert!(
            (limiter.gain() - 1.0 / 1.5).abs() < 1e-3,
            "assentou no fundo de escala: {}",
            limiter.gain()
        );
        for frame in over[(DELAY + DELAY / 2) * 2..].chunks(2) {
            assert!(frame[1] < 0.25, "o canal baixo desceu junto");
        }
        let mut quiet = tone(0.5, 44_100);
        limiter.catch_overs(&mut quiet, 1.0);
        assert_eq!(limiter.gain(), 1.0, "o ganho volta a um, exato");
        assert!(
            quiet[quiet.len() - 100..]
                .iter()
                .all(|sample| *sample == 0.5),
            "e o que segue passa bit-exato"
        );
    }

    /// A soma de um crossfade que estoura o fundo de escala é segurada
    /// nele, com o mesmo ganho nos dois canais.
    #[test]
    fn limiter_clamps_crossfade_overs_same_gain_channels() {
        let mut limiter = Limiter::new(RATE, 2);
        let mut summed: Vec<f64> = (0..DELAY * 3).flat_map(|_| [1.4, 0.3]).collect();
        limiter.catch_overs(&mut summed, 1.0);
        assert!(peak(&summed) <= 1.0, "nada acima do fundo de escala");
        assert!(limiter.gain() < 1.0, "a soma passou do fundo de escala");
        let mut after = tone(0.0, 44_100);
        limiter.catch_overs(&mut after, 1.0);
        assert_eq!(limiter.gain(), 1.0);
        let mut quiet = tone(0.25, 4410);
        limiter.catch_overs(&mut quiet, 1.0);
        assert_eq!(limiter.gain(), 1.0, "e segue em 1.0 exato");
        assert!(
            quiet[DELAY * 2..].iter().all(|sample| *sample == 0.25),
            "abaixo do fundo de escala, de volta ao bit-exato"
        );
    }

    /// O atraso do look-ahead deixa o ganho assentar antes do pico chegar:
    /// o primeiro sample do over não escapa acima do fundo de escala.
    #[test]
    fn a_sudden_transient_is_caught_before_it_arrives() {
        let mut limiter = Limiter::new(RATE, 2);
        let mut samples = tone(0.0, DELAY);
        samples.extend(tone(4.0, DELAY * 2));
        limiter.catch_overs(&mut samples, 1.0);
        assert!(
            peak(&samples) <= 1.0,
            "o look-ahead viu o pico antes dele chegar à saída"
        );
    }

    /// O bloco sempre sai com o tamanho em que entrou (o atraso é interno).
    #[test]
    fn a_block_leaves_as_long_as_it_arrived() {
        let mut limiter = Limiter::new(RATE, 2);
        for frames in [1, 7, 512, 4410] {
            let mut samples = tone(0.3, frames);
            let before = samples.len();
            limiter.catch_overs(&mut samples, 1.0);
            assert_eq!(samples.len(), before, "um bloco de {frames} frames");
        }
    }

    /// O que o drain devolve é exatamente o que o look-ahead ainda segurava.
    #[test]
    fn a_drain_returns_the_held_frames() {
        let mut limiter = Limiter::new(RATE, 2);
        let mut samples = tone(0.3, 1000);
        limiter.catch_overs(&mut samples, 1.0);
        let held = limiter.drain();
        assert_eq!(held.len(), DELAY * 2);
        let mut all = samples.clone();
        all.extend(&held);
        assert_eq!(&all[DELAY * 2..], &tone(0.3, 1000)[..]);
        let mut after = tone(0.0, DELAY);
        limiter.catch_overs(&mut after, 1.0);
        assert!(after.iter().all(|sample| *sample == 0.0));
    }

    /// As constantes da referência: limiar, knee, ataque, release e
    /// look-ahead.
    #[test]
    fn the_reference_constants_hold() {
        assert_eq!(THRESHOLD_DB, -1.0);
        assert_eq!(KNEE_DB, 2.0);
        assert_eq!(ATTACK_MS, 1.5);
        assert_eq!(RELEASE_MS, 100.0);
        assert_eq!(LOOKAHEAD_MS, 8.0);
        assert_eq!(DELAY, 353);
        assert_eq!(Limiter::delay_frames(RATE), DELAY);
    }

    /// Mono passa pelo mesmo caminho (um ganho só, atraso igual).
    #[test]
    fn mono_takes_the_same_path() {
        let mut limiter = Limiter::new(RATE, 1);
        let mut samples = vec![0.4; 2000];
        limiter.catch_overs(&mut samples, 1.0);
        assert!(samples[..DELAY].iter().all(|sample| *sample == 0.0));
        assert!(samples[DELAY..].iter().all(|sample| *sample == 0.4));
        assert_eq!(limiter.gain(), 1.0);
    }
}
