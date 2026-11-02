use talune_api::quality::parse_quality;
use talune_api::Ceiling;

pub fn ladder(requested: &str, ceiling: Option<&Ceiling>) -> Vec<&'static str> {
    let Some(requested) = parse_quality(requested) else {
        return Vec::new();
    };
    let capped = ceiling
        .map(|ceiling| ceiling.clamp(requested.clone()))
        .unwrap_or(requested);
    if capped.as_str() == "LOW" {
        return vec!["LOW"];
    }
    let mut steps = Vec::new();
    for value in ["HI_RES_LOSSLESS", "LOSSLESS", "HIGH"] {
        if let Some(quality) = parse_quality(value) {
            if quality <= capped {
                steps.push(value);
            }
        }
    }
    steps
}

pub fn next_lower(current: &str) -> Option<&'static str> {
    match current.trim().to_ascii_uppercase().as_str() {
        "HI_RES" | "HI_RES_LOSSLESS" => Some("LOSSLESS"),
        "LOSSLESS" => Some("HIGH"),
        _ => None,
    }
}

pub fn manifest_formats(quality: &str) -> Vec<&'static str> {
    let Some(requested) = parse_quality(quality) else {
        return vec!["FLAC"];
    };
    match requested.as_str() {
        "LOW" => vec!["HEAACV1"],
        "HIGH" => vec!["HEAACV1", "AACLC"],
        "LOSSLESS" => vec!["HEAACV1", "AACLC", "FLAC"],
        _ => vec!["HEAACV1", "AACLC", "FLAC", "FLAC_HIRES"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ceiling(value: &str) -> Ceiling {
        Ceiling::new(parse_quality(value))
    }

    #[test]
    fn ceiling_skips_hi_res() {
        let cap = ceiling("LOSSLESS");
        assert_eq!(
            ladder("HI_RES_LOSSLESS", Some(&cap)),
            vec!["LOSSLESS", "HIGH"]
        );
    }

    #[test]
    fn low_request_stays_low() {
        assert_eq!(ladder("LOW", None), vec!["LOW"]);
    }

    #[test]
    fn denial_walks_down_one_step() {
        assert_eq!(next_lower("HI_RES_LOSSLESS"), Some("LOSSLESS"));
        assert_eq!(next_lower("LOSSLESS"), Some("HIGH"));
        assert_eq!(next_lower("HIGH"), None);
    }

    #[test]
    fn manifest_formats_list_every_codec_up_to_the_tier() {
        assert_eq!(manifest_formats("LOW"), vec!["HEAACV1"]);
        assert_eq!(manifest_formats("HIGH"), vec!["HEAACV1", "AACLC"]);
        assert_eq!(
            manifest_formats("LOSSLESS"),
            vec!["HEAACV1", "AACLC", "FLAC"]
        );
        assert_eq!(
            manifest_formats("HI_RES_LOSSLESS"),
            vec!["HEAACV1", "AACLC", "FLAC", "FLAC_HIRES"]
        );
        assert_eq!(
            manifest_formats("HI_RES"),
            vec!["HEAACV1", "AACLC", "FLAC", "FLAC_HIRES"]
        );
    }

    #[test]
    fn unknown_quality_asks_flac_only() {
        assert_eq!(manifest_formats("FUTURE"), vec!["FLAC"]);
        assert_eq!(manifest_formats(""), vec!["FLAC"]);
    }
}
