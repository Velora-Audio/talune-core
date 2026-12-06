//! Letras de uma faixa: OpenAPI `tracks/{id}/relationships/lyrics`,
//! parser LRC e fallback LRCLIB com cache em disco. Portado do crate
//! `tidal` do TIDALGPUI (`lyrics.rs`, `dto/lyrics.rs`) e do núcleo do
//! `LyricsService` do app (resolução TIDAL → LRCLIB, cache sha1).
//! 401/403/404 do TIDAL valem `Ok(None)`: a aba some, não é erro.

use crate::v1::WriteTarget;
use anyhow::{anyhow, Result};
use reqwest::Method;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// Uma linha da letra: quando começa (ms) e o que canta.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct LyricsLine {
    pub at_ms: Option<u32>,
    pub text: String,
}

/// A letra de uma faixa, de onde ela veio (TIDAL, LRCLIB).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Lyrics {
    pub lines: Vec<LyricsLine>,
    pub synced: bool,
    pub instrumental: bool,
    pub provider: Option<String>,
    pub rtl: bool,
}

/// Parse do LRC: vários carimbos por linha expandem; marcas sem dígito
/// (`[ar:…]`) são puladas; linha com carimbo e sem palavra permanece
/// (pausa instrumental). Resultado ordenado pelo tempo.
pub fn parse_lrc(text: &str) -> Vec<LyricsLine> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim_start();
        let mut times = Vec::new();
        while let Some((at_ms, size)) = leading_stamp(rest) {
            times.push(at_ms);
            rest = &rest[size..];
        }
        if times.is_empty() {
            continue;
        }
        let body = rest.trim();
        for at_ms in times {
            lines.push(LyricsLine {
                at_ms: Some(at_ms),
                text: body.to_string(),
            });
        }
    }
    lines.sort_by_key(|line| line.at_ms);
    lines
}

fn leading_stamp(text: &str) -> Option<(u32, usize)> {
    let inner = text.strip_prefix('[')?;
    let close = inner.find(']')?;
    let stamp = &inner[..close];
    let (minutes, seconds) = stamp.split_once(':')?;
    let (seconds, fraction) = match seconds.find(['.', ':']) {
        Some(dot) => (&seconds[..dot], Some(&seconds[dot + 1..])),
        None => (seconds, None),
    };
    let minutes: u32 = minutes.parse().ok()?;
    let seconds: u32 = seconds.parse().ok()?;
    let fraction_ms = match fraction {
        Some(digits) if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) => {
            let value: u32 = digits.chars().take(3).collect::<String>().parse().ok()?;
            value * 10u32.pow(3u32.saturating_sub(digits.len().min(3) as u32))
        }
        Some(_) => return None,
        None => 0,
    };
    Some((minutes * 60_000 + seconds * 1_000 + fraction_ms, close + 2))
}

/// Converte os atributos JSON:API da letra. LRC manda sobre o texto
/// corrido; recurso sem palavra nenhuma é instrumental.
fn lyrics_from_attributes(attributes: &Value) -> Lyrics {
    let provider = attributes["provider"]["name"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    let rtl = attributes["direction"]
        .as_str()
        .is_some_and(|direction| direction.trim().eq_ignore_ascii_case("RIGHT_TO_LEFT"));
    if let Some(timed) = attributes["lrcText"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
    {
        let lines: Vec<LyricsLine> = parse_lrc(timed)
            .into_iter()
            .filter(|line| !line.text.is_empty())
            .collect();
        if !lines.is_empty() {
            return Lyrics {
                lines,
                synced: true,
                instrumental: false,
                provider,
                rtl,
            };
        }
    }
    let lines: Vec<LyricsLine> = attributes["text"]
        .as_str()
        .map(|plain| {
            plain
                .lines()
                .map(|line| LyricsLine {
                    at_ms: None,
                    text: line.trim_end().to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let instrumental = !lines.iter().any(|line| !line.text.is_empty());
    Lyrics {
        lines,
        synced: false,
        instrumental,
        provider,
        rtl,
    }
}

/// Acha os atributos no documento JSON:API (`included` casa com `data`).
fn jsonapi_lyrics(document: &Value) -> Option<Lyrics> {
    let included = document.get("included")?.as_array()?;
    let identifiers: Vec<&Value> = match document.get("data")? {
        Value::Array(entries) => entries.iter().collect(),
        single @ Value::Object(_) => vec![single],
        _ => return None,
    };
    let identifier = identifiers.first()?;
    let resource = included.iter().find(|resource| {
        resource.get("type") == identifier.get("type") && resource.get("id") == identifier.get("id")
    })?;
    Some(lyrics_from_attributes(resource.get("attributes")?))
}

fn cache_path(cache_dir: &std::path::Path, track_id: i64) -> PathBuf {
    let hash = format!("{:x}", Sha256::digest(track_id.to_string().as_bytes()));
    cache_dir.join(format!("lyrics-{hash}.json"))
}

impl crate::v1::V1Client {
    /// A letra da faixa pelo TIDAL; `None` quando não há (401/403/404
    /// incluídos — sem direito à letra ou faixa desconhecida).
    pub async fn lyrics_typed(&self, track_id: i64) -> Result<Option<Lyrics>> {
        let reply = self
            .write_request(
                WriteTarget::OpenApi,
                Method::GET,
                &format!("tracks/{track_id}/relationships/lyrics"),
                &[("include", "lyrics".to_string())],
                &[],
                None,
            )
            .await?;
        if matches!(reply.status, 401 | 403 | 404) {
            return Ok(None);
        }
        if !(200..300).contains(&reply.status) {
            return Err(anyhow!("{} em lyrics", reply.status));
        }
        Ok(jsonapi_lyrics(&reply.body))
    }

    /// Letra com fallback LRCLIB e cache em disco (sha do id da faixa).
    /// `title`/`artist`/`duration_secs` alimentam a busca do LRCLIB.
    pub async fn lyrics_resolved(
        &self,
        track_id: i64,
        title: &str,
        artist: &str,
        duration_secs: Option<u64>,
        cache_dir: &std::path::Path,
    ) -> Result<Option<Lyrics>> {
        let path = cache_path(cache_dir, track_id);
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(lyrics) = serde_json::from_str::<CachedLyrics>(&raw) {
                return Ok(Some(lyrics.into()));
            }
        }
        if let Some(lyrics) = self.lyrics_typed(track_id).await? {
            save_cached(&path, &lyrics);
            return Ok(Some(lyrics));
        }
        let lyrics = self.lyrics_lrclib(title, artist, duration_secs).await?;
        if let Some(lyrics) = &lyrics {
            save_cached(&path, lyrics);
        }
        Ok(lyrics)
    }

    async fn lyrics_lrclib(
        &self,
        title: &str,
        artist: &str,
        duration_secs: Option<u64>,
    ) -> Result<Option<Lyrics>> {
        let mut query: Vec<(&str, String)> = vec![
            ("track_name", title.to_string()),
            ("artist_name", artist.to_string()),
        ];
        if let Some(duration) = duration_secs {
            query.push(("duration", duration.to_string()));
        }
        // LRCLIB é terceiro: GET sem Authorization (nunca vaza o token).
        let Ok((status, body)) = self
            .get_external("https://lrclib.net/api/get", &query)
            .await
        else {
            return Ok(None);
        };
        if !(200..300).contains(&status) {
            return Ok(None);
        }
        let synced = body["syncedLyrics"].as_str().unwrap_or_default();
        if !synced.trim().is_empty() {
            let lines: Vec<LyricsLine> = parse_lrc(synced)
                .into_iter()
                .filter(|line| !line.text.is_empty())
                .collect();
            if !lines.is_empty() {
                return Ok(Some(Lyrics {
                    lines,
                    synced: true,
                    instrumental: false,
                    provider: Some("LRCLIB".to_string()),
                    rtl: false,
                }));
            }
        }
        let plain = body["plainLyrics"].as_str().unwrap_or_default();
        if plain.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(Lyrics {
            lines: plain
                .lines()
                .map(|line| LyricsLine {
                    at_ms: None,
                    text: line.trim_end().to_string(),
                })
                .collect(),
            synced: false,
            instrumental: false,
            provider: Some("LRCLIB".to_string()),
            rtl: false,
        }))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedLyrics {
    lines: Vec<(Option<u32>, String)>,
    synced: bool,
    instrumental: bool,
    provider: Option<String>,
    rtl: bool,
}

impl From<CachedLyrics> for Lyrics {
    fn from(cached: CachedLyrics) -> Self {
        Lyrics {
            lines: cached
                .lines
                .into_iter()
                .map(|(at_ms, text)| LyricsLine { at_ms, text })
                .collect(),
            synced: cached.synced,
            instrumental: cached.instrumental,
            provider: cached.provider,
            rtl: cached.rtl,
        }
    }
}

fn save_cached(path: &PathBuf, lyrics: &Lyrics) {
    let cached = CachedLyrics {
        lines: lyrics
            .lines
            .iter()
            .map(|line| (line.at_ms, line.text.clone()))
            .collect(),
        synced: lyrics.synced,
        instrumental: lyrics.instrumental,
        provider: lyrics.provider.clone(),
        rtl: lyrics.rtl,
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string(&cached) {
        let _ = std::fs::write(path, raw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_lrc_expands_multi_stamp_and_sorts() {
        let lines =
            parse_lrc("[00:10.50]segunda\n[00:01.00][00:05.00]primeira\n[ar:alguem]\n[00:20.00]\n");
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].at_ms, Some(1000));
        assert_eq!(lines[0].text, "primeira");
        assert_eq!(lines[2].at_ms, Some(10_500));
        assert_eq!(lines[3].text, "");
    }

    #[test]
    fn jsonapi_lyrics_prefers_lrc() {
        let document = json!({
            "data": [{ "id": "lyr-1", "type": "lyrics" }],
            "included": [{
                "id": "lyr-1",
                "type": "lyrics",
                "attributes": {
                    "lrcText": "[00:01.00]oi",
                    "text": "oi",
                    "provider": { "name": "MUSIXMATCH" }
                }
            }]
        });
        let lyrics = jsonapi_lyrics(&document).expect("letra");
        assert!(lyrics.synced);
        assert_eq!(lyrics.provider.as_deref(), Some("MUSIXMATCH"));
    }

    #[test]
    fn empty_attributes_are_instrumental() {
        let lyrics = lyrics_from_attributes(&json!({ "text": "" }));
        assert!(lyrics.instrumental);
    }
}
