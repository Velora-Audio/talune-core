//! "My Activity" do TIDAL (v2): meses com relatório e artistas mais
//! ouvidos de um mês. Leitura tolerante, portada do crate `tidal` do
//! TIDALGPUI (`activity.rs` + `dto/activity.rs`).

use crate::v1::WriteTarget;
use anyhow::{anyhow, Result};
use reqwest::Method;
use serde_json::Value;

/// Um mês do calendário; a ordem é a do tempo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActivityMonth {
    pub year: i32,
    /// De 1 a 12.
    pub month: u32,
}

/// Um artista do ranking de um mês.
#[derive(Debug, Clone, PartialEq)]
pub struct ActivityArtist {
    pub id: u64,
    pub name: String,
    pub streams: u64,
    pub picture: Option<String>,
    pub cover: Option<String>,
    pub color: Option<[u8; 3]>,
}

/// A nota do TIDAL sob a lista (url só web).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityDisclaimer {
    pub text: String,
    pub url: Option<String>,
}

/// O relatório de um mês.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActivityReport {
    pub artists: Vec<ActivityArtist>,
    pub days_left: Option<u32>,
    pub disclaimer: Option<ActivityDisclaimer>,
    pub timeline: Vec<ActivityMonth>,
}

/// Quantos artistas a lista do TIDAL mostra.
pub const TOP_ARTISTS: usize = 25;

fn list<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn number(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn filled<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn month(value: &Value) -> Option<ActivityMonth> {
    let year = i32::try_from(number(value.get("year")?)?).ok()?;
    let month = u32::try_from(number(value.get("month")?)?).ok()?;
    (1..=12)
        .contains(&month)
        .then_some(ActivityMonth { year, month })
}

fn color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(hex.get(range)?, 16).ok();
    match hex.len() {
        6 | 8 => Some([channel(0..2)?, channel(2..4)?, channel(4..6)?]),
        3 => Some([
            channel(0..1)? * 17,
            channel(1..2)? * 17,
            channel(2..3)? * 17,
        ]),
        _ => None,
    }
}

fn artist(value: &Value, entry: &Value) -> Option<ActivityArtist> {
    let id = u64::try_from(number(value.get("id")?)?).ok()?;
    let image = |key: &str| filled(value, key).map(str::to_string);
    Some(ActivityArtist {
        id,
        name: filled(value, "name")?.to_string(),
        streams: entry
            .get("nrOfStreams")
            .and_then(number)
            .and_then(|count| u64::try_from(count).ok())
            .unwrap_or(0),
        picture: image("picture"),
        cover: image("selectedAlbumCoverFallback"),
        color: filled(value, "vibrantColor").and_then(color),
    })
}

fn disclaimer(value: &Value) -> Option<ActivityDisclaimer> {
    let text = filled(value, "text")?.to_string();
    let url = filled(value, "url")
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
        .map(str::to_string);
    Some(ActivityDisclaimer { text, url })
}

pub fn parse_timeline(value: &Value) -> Vec<ActivityMonth> {
    let mut months: Vec<_> = list(value, "timeline").filter_map(month).collect();
    months.sort_unstable_by(|a, b| b.cmp(a));
    months.dedup();
    months
}

pub fn parse_report(value: &Value) -> ActivityReport {
    let mut artists: Vec<_> = list(value, "artists")
        .filter_map(|entry| artist(entry.get("artist")?, entry))
        .collect();
    let card = value.get("activity");
    if artists.is_empty() {
        if let Some(card) = card {
            artists = list(card, "artists")
                .filter_map(|summary| artist(summary, summary))
                .collect();
        }
    }
    artists.sort_by_key(|artist| std::cmp::Reverse(artist.streams));
    artists.truncate(TOP_ARTISTS);
    ActivityReport {
        artists,
        days_left: card
            .and_then(|card| number(card.get("totalNrOfDaysLeft")?))
            .and_then(|days| u32::try_from(days).ok()),
        disclaimer: list(value, "disclaimers").find_map(disclaimer),
        timeline: value
            .get("metadata")
            .map(parse_timeline)
            .unwrap_or_default(),
    }
}

impl crate::v1::V1Client {
    /// Os meses que têm relatório, do mais novo ao mais velho.
    pub async fn activity_timeline(&self) -> Result<Vec<ActivityMonth>> {
        let reply = self
            .write_request(
                WriteTarget::V2,
                Method::GET,
                "my-activity/timeline",
                &[("locale", "en_US".to_string())],
                &[],
                None,
            )
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(anyhow!("{} em activity timeline", reply.status));
        }
        Ok(parse_timeline(&reply.body))
    }

    /// Os artistas mais ouvidos de um mês.
    pub async fn activity_top_artists(&self, month: ActivityMonth) -> Result<ActivityReport> {
        let reply = self
            .write_request(
                WriteTarget::V2,
                Method::GET,
                "my-activity/top-artists",
                &[
                    ("locale", "en_US".to_string()),
                    ("year", month.year.to_string()),
                    ("month", month.month.to_string()),
                ],
                &[],
                None,
            )
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(anyhow!("{} em activity top-artists", reply.status));
        }
        Ok(parse_report(&reply.body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn timeline_sorts_newest_first_and_dedupes() {
        let months = parse_timeline(&json!({
            "timeline": [
                {"year": 2026, "month": 9},
                {"year": 2026, "month": 10},
                {"year": 2026, "month": 10},
                {"year": 2026, "month": 13}
            ]
        }));
        assert_eq!(
            months,
            [
                ActivityMonth {
                    year: 2026,
                    month: 10
                },
                ActivityMonth {
                    year: 2026,
                    month: 9
                }
            ]
        );
    }

    #[test]
    fn report_reads_artists_and_only_web_disclaimer() {
        let report = parse_report(&json!({
            "artists": [
                {"artist": {"id": 1, "name": "First", "vibrantColor": "#802020"}, "nrOfStreams": 84},
                {"artist": {"id": 2, "name": "Second", "picture": "aa-bb"}, "nrOfStreams": 69}
            ],
            "disclaimers": [{"text": "Note", "url": "file:///etc/passwd"}]
        }));
        assert_eq!(report.artists.len(), 2);
        assert_eq!(report.artists[0].color, Some([0x80, 0x20, 0x20]));
        assert_eq!(report.disclaimer.expect("nota").url, None);
    }
}
