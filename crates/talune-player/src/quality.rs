use talune_protocol::payloads::{AudioFormat, Quality};
use talune_protocol::quality_tiers;

pub fn tier(format: Option<&AudioFormat>, requested: &str) -> Option<&'static str> {
    let format = format?;
    if !has_format(format) {
        return None;
    }
    if matches!(
        Quality::parse(requested),
        Some(Quality::Low | Quality::High)
    ) {
        return Some(quality_tiers::LOSSY);
    }
    if is_hi_res(format) {
        Some(quality_tiers::HI_RES)
    } else {
        Some(quality_tiers::LOSSLESS)
    }
}

pub fn resolved_tier(
    served: Option<&str>,
    format: Option<&AudioFormat>,
    requested: &str,
) -> Option<&'static str> {
    let resolved = served
        .and_then(served_tier)
        .or_else(|| tier(format, requested));
    match (resolved, format) {
        (Some(quality_tiers::HI_RES), Some(format)) if is_hi_res_192(format) => {
            Some(quality_tiers::HI_RES_192)
        }
        _ => resolved,
    }
}

pub fn served_tier(served: &str) -> Option<&'static str> {
    match Quality::parse(served)? {
        Quality::Low | Quality::High => Some(quality_tiers::LOSSY),
        Quality::Lossless => Some(quality_tiers::LOSSLESS),
        Quality::HiResLossless => Some(quality_tiers::HI_RES),
        Quality::Unknown(_) => None,
    }
}

pub fn resolved_label(
    served: Option<&str>,
    format: &AudioFormat,
    requested: &str,
) -> Option<String> {
    let quality = served
        .and_then(Quality::parse)
        .or_else(|| Quality::parse(requested));
    match quality {
        Some(Quality::Low) => Some("AAC 96 kbps".to_owned()),
        Some(Quality::High) => Some("AAC 320 kbps".to_owned()),
        _ => label(format),
    }
}

pub fn label(format: &AudioFormat) -> Option<String> {
    let bits = effective_bits(format)?;
    let rate = sample_rate_upper(format.sample_rate)?;
    Some(format!("{bits}-BIT {rate}"))
}

fn has_format(format: &AudioFormat) -> bool {
    format.sample_rate > 0 || format.bits > 0 || format.valid_bits > 0
}

fn effective_bits(format: &AudioFormat) -> Option<u16> {
    if format.valid_bits > 0 {
        Some(format.valid_bits)
    } else if format.bits > 0 {
        Some(format.bits)
    } else {
        None
    }
}

fn is_hi_res(format: &AudioFormat) -> bool {
    effective_bits(format).is_some_and(|bits| bits > 16) || format.sample_rate > 48_000
}

fn is_hi_res_192(format: &AudioFormat) -> bool {
    effective_bits(format).is_some_and(|bits| bits >= 24) && format.sample_rate >= 176_400
}

fn sample_rate_label(sample_rate: u32) -> Option<String> {
    if sample_rate == 0 {
        return None;
    }
    Some(format!("{}k", decimal(f64::from(sample_rate) / 1000.0, 1)))
}

fn sample_rate_upper(sample_rate: u32) -> Option<String> {
    sample_rate_label(sample_rate).map(|label| format!("{}HZ", label.to_ascii_uppercase()))
}

fn decimal(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    match text.split_once('.') {
        Some((whole, fraction)) if fraction.chars().all(|digit| digit == '0') => whole.to_string(),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(sample_rate: u32, valid_bits: u16, bits: u16) -> AudioFormat {
        AudioFormat {
            sample_rate,
            channels: 2,
            bits,
            valid_bits,
        }
    }

    #[test]
    fn max_format_resolves_to_the_192_tier() {
        let max = format(192_000, 24, 24);
        assert_eq!(
            tier(Some(&max), "HI_RES_LOSSLESS"),
            Some(quality_tiers::HI_RES)
        );
        assert_eq!(
            resolved_tier(Some("HI_RES_LOSSLESS"), Some(&max), "HI_RES_LOSSLESS"),
            Some(quality_tiers::HI_RES_192)
        );
        let quad = format(176_400, 24, 24);
        assert_eq!(
            resolved_tier(Some("HI_RES_LOSSLESS"), Some(&quad), "HI_RES_LOSSLESS"),
            Some(quality_tiers::HI_RES_192)
        );
        let mid = format(96_000, 24, 24);
        assert_eq!(
            resolved_tier(Some("HI_RES_LOSSLESS"), Some(&mid), "HI_RES_LOSSLESS"),
            Some(quality_tiers::HI_RES)
        );
        let cd = format(44_100, 16, 16);
        assert_eq!(
            resolved_tier(Some("LOSSLESS"), Some(&cd), "LOSSLESS"),
            Some(quality_tiers::LOSSLESS)
        );
    }

    #[test]
    fn high_requested_without_served_code_is_lossy() {
        let aac = format(44_100, 16, 16);
        assert_eq!(tier(Some(&aac), "HIGH"), Some(quality_tiers::LOSSY));
    }

    #[test]
    fn lossy_tiers_are_labeled_with_codec_and_bitrate() {
        let aac = format(44_100, 16, 16);
        assert_eq!(
            resolved_label(Some("HIGH"), &aac, "HIGH").as_deref(),
            Some("AAC 320 kbps")
        );
        assert_eq!(
            resolved_label(Some("LOW"), &aac, "HIGH").as_deref(),
            Some("AAC 96 kbps")
        );
        assert_eq!(
            resolved_label(None, &aac, "LOW").as_deref(),
            Some("AAC 96 kbps")
        );
    }

    #[test]
    fn lossless_label_keeps_the_format_text() {
        let cd = format(44_100, 16, 16);
        assert_eq!(
            resolved_label(Some("LOSSLESS"), &cd, "LOSSLESS").as_deref(),
            Some("16-BIT 44.1KHZ")
        );
        let max = format(192_000, 24, 24);
        assert_eq!(
            resolved_label(None, &max, "HI_RES_LOSSLESS").as_deref(),
            Some("24-BIT 192KHZ")
        );
    }

    #[test]
    fn cd_format_is_lossless_unless_low_was_requested() {
        let cd = format(44_100, 16, 16);
        assert_eq!(tier(Some(&cd), "LOSSLESS"), Some(quality_tiers::LOSSLESS));
        assert_eq!(tier(Some(&cd), "LOW"), Some(quality_tiers::LOSSY));
    }

    #[test]
    fn hi_res_bits_and_rate_are_detected() {
        let bits = format(44_100, 24, 24);
        assert_eq!(
            tier(Some(&bits), "HI_RES_LOSSLESS"),
            Some(quality_tiers::HI_RES)
        );
        let rate = format(96_000, 16, 16);
        assert_eq!(tier(Some(&rate), "LOSSLESS"), Some(quality_tiers::HI_RES));
    }

    #[test]
    fn empty_format_has_no_tier() {
        assert_eq!(tier(None, "LOSSLESS"), None);
        assert_eq!(tier(Some(&AudioFormat::default()), "LOSSLESS"), None);
    }

    #[test]
    fn served_tier_wins_over_format() {
        let cd = format(44_100, 16, 16);
        assert_eq!(
            resolved_tier(Some("HIGH"), Some(&cd), "HI_RES_LOSSLESS"),
            Some(quality_tiers::LOSSY)
        );
        assert_eq!(
            resolved_tier(Some("LOW"), Some(&cd), "LOSSLESS"),
            Some(quality_tiers::LOSSY)
        );
        assert_eq!(
            resolved_tier(Some("LOSSLESS"), Some(&cd), "LOSSLESS"),
            Some(quality_tiers::LOSSLESS)
        );
        assert_eq!(
            resolved_tier(Some("HI_RES_LOSSLESS"), Some(&cd), "HI_RES_LOSSLESS"),
            Some(quality_tiers::HI_RES)
        );
    }

    #[test]
    fn served_tier_accepts_the_v1_12_hi_res_alias() {
        assert_eq!(served_tier("HI_RES"), Some(quality_tiers::HI_RES));
        assert_eq!(served_tier("hi_res_lossless"), Some(quality_tiers::HI_RES));
        assert_eq!(served_tier("HIGH"), Some(quality_tiers::LOSSY));
        assert_eq!(served_tier("LOSSLESS"), Some(quality_tiers::LOSSLESS));
        assert_eq!(served_tier("FUTURE"), None);
    }

    #[test]
    fn without_served_tier_format_and_request_decide() {
        let cd = format(44_100, 16, 16);
        assert_eq!(
            resolved_tier(None, Some(&cd), "LOSSLESS"),
            Some(quality_tiers::LOSSLESS)
        );
        assert_eq!(
            resolved_tier(None, Some(&cd), "LOW"),
            Some(quality_tiers::LOSSY)
        );
        assert_eq!(
            resolved_tier(Some("FUTURE"), Some(&cd), "LOSSLESS"),
            Some(quality_tiers::LOSSLESS)
        );
    }

    #[test]
    fn label_uses_effective_bits_and_trimmed_rate() {
        assert_eq!(
            label(&format(44_100, 16, 16)).as_deref(),
            Some("16-BIT 44.1KHZ")
        );
        assert_eq!(
            label(&format(96_000, 24, 32)).as_deref(),
            Some("24-BIT 96KHZ")
        );
        assert_eq!(label(&format(48_000, 0, 0)), None);
        assert_eq!(label(&format(0, 16, 16)), None);
    }
}
