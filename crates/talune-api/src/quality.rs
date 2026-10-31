use talune_protocol::payloads::Quality;

#[derive(Debug, Clone, Default)]
pub struct Ceiling {
    declared: Option<Quality>,
    measured: Option<Quality>,
}

impl Ceiling {
    pub fn new(declared: Option<Quality>) -> Self {
        Self {
            declared,
            measured: None,
        }
    }

    pub fn declared(&self) -> Option<Quality> {
        self.declared.clone()
    }

    pub fn measured(&self) -> Option<Quality> {
        self.measured.clone()
    }

    pub fn effective(&self) -> Option<Quality> {
        match (self.declared.clone(), self.measured.clone()) {
            (Some(declared), Some(measured)) => Some(declared.min(measured)),
            (Some(declared), None) => Some(declared),
            (None, Some(measured)) => Some(measured),
            (None, None) => None,
        }
    }

    pub fn clamp(&self, requested: Quality) -> Quality {
        match self.effective() {
            Some(ceiling) => requested.min(ceiling),
            None => requested,
        }
    }

    pub fn observe(&mut self, requested: Quality, returned: Option<Quality>) -> Option<Quality> {
        let returned = returned?;
        let capped = returned.clone().min(requested);
        self.measured = Some(match self.measured.clone() {
            Some(current) => current.min(capped.clone()),
            None => capped.clone(),
        });
        Some(self.measured.clone().unwrap_or(capped))
    }

    pub fn is_downgrade(&self, requested: Quality) -> bool {
        self.effective().is_some_and(|ceiling| requested > ceiling)
    }
}

pub fn parse_quality(value: &str) -> Option<Quality> {
    Quality::parse(value)
}

pub fn from_playback_info(audio_quality: Option<&str>) -> Option<Quality> {
    audio_quality.and_then(Quality::parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_to_measured_ceiling() {
        let mut ceiling = Ceiling::new(None);
        ceiling.observe(Quality::HiResLossless, Some(Quality::Lossless));
        assert_eq!(ceiling.clamp(Quality::HiResLossless), Quality::Lossless);
        assert_eq!(ceiling.clamp(Quality::High), Quality::High);
    }

    #[test]
    fn keeps_declared_when_measurement_is_higher() {
        let mut ceiling = Ceiling::new(Some(Quality::High));
        ceiling.observe(Quality::HiResLossless, Some(Quality::HiResLossless));
        assert_eq!(ceiling.effective(), Some(Quality::High));
    }

    #[test]
    fn never_raises_above_declared() {
        let ceiling = Ceiling::new(Some(Quality::Lossless));
        assert_eq!(ceiling.clamp(Quality::HiResLossless), Quality::Lossless);
    }

    #[test]
    fn detects_downgrade() {
        let mut ceiling = Ceiling::new(None);
        ceiling.observe(Quality::HiResLossless, Some(Quality::High));
        assert!(ceiling.is_downgrade(Quality::Lossless));
        assert!(!ceiling.is_downgrade(Quality::High));
    }

    #[test]
    fn maps_playback_quality() {
        assert_eq!(
            from_playback_info(Some("HI_RES_LOSSLESS")),
            Some(Quality::HiResLossless)
        );
        assert_eq!(
            from_playback_info(Some("LOSSLESS")),
            Some(Quality::Lossless)
        );
        assert_eq!(from_playback_info(Some("WEIRD")), None);
        assert_eq!(from_playback_info(None), None);
    }
}
