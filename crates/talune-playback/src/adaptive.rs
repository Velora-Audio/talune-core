//! Qualidade adaptativa: mede a vazão do streaming e sugere o próximo
//! degrau abaixo quando a rede não sustenta o atual. Portado do
//! `adaptive.rs` do engine do TIDALGPUI (Meter/SuggestedQuality).

use crate::quality::next_lower;

/// Janela de amostras de vazão (bytes/s).
const WINDOW: usize = 12;
/// Margem de segurança sobre a vazão estimada da qualidade atual.
const HEADROOM: f64 = 1.25;

/// Vazão estimada (bytes/s) por qualidade, para FLAC/AAC típicos.
fn estimated_bytes_per_sec(quality: &str) -> Option<f64> {
    match quality.trim().to_ascii_uppercase().as_str() {
        "LOW" => Some(12_000.0),
        "HIGH" => Some(40_000.0),
        "LOSSLESS" => Some(180_000.0),
        "HI_RES" | "HI_RES_LOSSLESS" => Some(700_000.0),
        _ => None,
    }
}

/// Medidor de vazão com média móvel das últimas amostras.
#[derive(Debug, Default)]
pub struct Meter {
    samples: Vec<f64>,
}

impl Meter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra uma amostra (bytes transferidos em `secs` segundos).
    pub fn observe(&mut self, bytes: u64, secs: f64) {
        if secs <= 0.0 || bytes == 0 {
            return;
        }
        self.samples.push(bytes as f64 / secs);
        if self.samples.len() > WINDOW {
            self.samples.remove(0);
        }
    }

    /// Vazão média medida (bytes/s); `None` sem amostras.
    pub fn throughput(&self) -> Option<f64> {
        if self.samples.is_empty() {
            return None;
        }
        Some(self.samples.iter().sum::<f64>() / self.samples.len() as f64)
    }

    /// A qualidade sugerida: desce um degrau quando a vazão média fica
    /// abaixo do estimado × margem; mantém a atual caso contrário.
    pub fn suggested_quality(&self, current: &str) -> Option<&'static str> {
        let throughput = self.throughput()?;
        let needed = estimated_bytes_per_sec(current)?;
        if throughput < needed * HEADROOM {
            next_lower(current)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_network_suggests_lower() {
        let mut meter = Meter::new();
        for _ in 0..4 {
            meter.observe(20_000, 1.0); // 20 KB/s: não sustenta LOSSLESS
        }
        assert_eq!(meter.suggested_quality("LOSSLESS"), Some("HIGH"));
    }

    #[test]
    fn fast_network_keeps_quality() {
        let mut meter = Meter::new();
        for _ in 0..4 {
            meter.observe(2_000_000, 1.0);
        }
        assert_eq!(meter.suggested_quality("LOSSLESS"), None);
    }

    #[test]
    fn no_samples_no_suggestion() {
        assert_eq!(Meter::new().suggested_quality("HIGH"), None);
    }
}
