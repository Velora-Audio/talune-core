use anyhow::{anyhow, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub number: u64,
    pub time: u64,
    pub duration: u64,
}

#[derive(Debug, Clone)]
pub struct DashManifest {
    pub codecs: Option<String>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u16>,
    pub bandwidth: Option<u64>,
    pub init_url: String,
    pub media_url: String,
    pub start_number: u64,
    pub timescale: u64,
    pub timeline: Vec<Segment>,
    pub explicit_urls: Vec<String>,
    pub segment_count: u64,
}

impl DashManifest {
    pub fn parse(xml: &str) -> Result<Self> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);

        let mut bases: Vec<Option<String>> = Vec::new();
        let mut depth: Vec<String> = Vec::new();
        let mut representations: Vec<Representation> = Vec::new();
        let mut current: Option<Representation> = None;
        let mut protected = false;

        loop {
            match reader.read_event() {
                Ok(Event::Start(element)) => {
                    let name = local_name(element.name().as_ref());
                    let base = attr(&element, b"BaseURL");
                    let inherited = base.clone().or_else(|| bases.last().cloned().flatten());
                    bases.push(inherited);
                    depth.push(name.clone());

                    match name.as_str() {
                        "Representation" => {
                            current = Some(Representation::new(&element));
                        }
                        "SegmentTemplate" => {
                            if let Some(representation) = current.as_mut() {
                                representation.template(&element);
                            }
                        }
                        "SegmentList" => {
                            if let Some(representation) = current.as_mut() {
                                representation.list(&element);
                            }
                        }
                        "SegmentURL" => {
                            if let Some(representation) = current.as_mut() {
                                representation.segment_url(&element);
                            }
                        }
                        "S" => {
                            if let Some(representation) = current.as_mut() {
                                representation.timeline_segment(&element);
                            }
                        }
                        "ContentProtection" => protected = true,
                        _ => {}
                    }
                }
                Ok(Event::Empty(element)) => {
                    let name = local_name(element.name().as_ref());
                    match name.as_str() {
                        "Representation" => {
                            let representation = Representation::new(&element);
                            representations.push(representation);
                        }
                        "SegmentTemplate" => {
                            if let Some(representation) = current.as_mut() {
                                representation.template(&element);
                            }
                        }
                        "SegmentList" => {
                            if let Some(representation) = current.as_mut() {
                                representation.list(&element);
                            }
                        }
                        "SegmentURL" => {
                            if let Some(representation) = current.as_mut() {
                                representation.segment_url(&element);
                            }
                        }
                        "S" => {
                            if let Some(representation) = current.as_mut() {
                                representation.timeline_segment(&element);
                            }
                        }
                        "ContentProtection" => protected = true,
                        "BaseURL" => {
                            if let Some(slot) = bases.last_mut() {
                                *slot = attr(&element, b"BaseURL")
                                    .or_else(|| text_base(&mut reader).ok())
                                    .or(slot.take());
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::End(_)) => {
                    let name = depth.pop().unwrap_or_default();
                    let base = bases.pop().flatten();
                    if name == "BaseURL" {
                        if let Some(slot) = bases.last_mut() {
                            *slot = base.clone().or(slot.take());
                        }
                    }
                    if name == "Representation" {
                        if let Some(mut representation) = current.take() {
                            representation.base_url = base;
                            representations.push(representation);
                        }
                    }
                }
                Ok(Event::Text(text)) => {
                    if depth.last().map(String::as_str) == Some("BaseURL") {
                        let value = text.decode().unwrap_or_default().trim().to_string();
                        if !value.is_empty() {
                            if let Some(slot) = bases.last_mut() {
                                *slot = Some(value);
                            }
                        }
                    }
                }
                Ok(Event::Eof) => break,
                Err(error) => return Err(anyhow!("MPD invalido: {error}")),
                _ => {}
            }
        }

        if protected {
            return Err(anyhow!("MPD protegido por ContentProtection"));
        }

        let representation = representations
            .into_iter()
            .max_by_key(|item| item.priority())
            .ok_or_else(|| anyhow!("MPD sem Representation"))?;

        representation.finish()
    }

    pub fn segment_urls(&self) -> Vec<String> {
        if !self.explicit_urls.is_empty() {
            return self.explicit_urls.clone();
        }
        (0..self.segment_count)
            .map(|index| {
                let segment = self
                    .timeline
                    .get(index as usize)
                    .cloned()
                    .unwrap_or(Segment {
                        number: self.start_number + index,
                        time: 0,
                        duration: 0,
                    });
                self.media_url
                    .replace("$Number$", &segment.number.to_string())
                    .replace("$Time$", &segment.time.to_string())
            })
            .collect()
    }

    pub fn duration_seconds(&self) -> Option<f64> {
        let total: u64 = self.timeline.iter().map(|segment| segment.duration).sum();
        if total == 0 {
            return None;
        }
        Some(total as f64 / self.timescale.max(1) as f64)
    }
}

#[derive(Debug, Clone)]
struct Representation {
    id: Option<String>,
    codecs: Option<String>,
    sample_rate: Option<u32>,
    bit_depth: Option<u16>,
    bandwidth: Option<u64>,
    base_url: Option<String>,
    media: Option<String>,
    initialization: Option<String>,
    start_number: u64,
    timescale: Option<u64>,
    duration: Option<u64>,
    timeline: Vec<Segment>,
    list_urls: Vec<String>,
}

impl Representation {
    fn new(element: &BytesStart<'_>) -> Self {
        Self {
            id: attr(element, b"id"),
            codecs: attr(element, b"codecs"),
            sample_rate: attr(element, b"audioSamplingRate").and_then(|value| value.parse().ok()),
            bit_depth: attr(element, b"audioBitDepth")
                .or_else(|| attr(element, b"bitDepth"))
                .and_then(|value| value.parse().ok()),
            bandwidth: attr(element, b"bandwidth").and_then(|value| value.parse().ok()),
            base_url: None,
            media: None,
            initialization: None,
            start_number: 1,
            timescale: None,
            duration: None,
            timeline: Vec::new(),
            list_urls: Vec::new(),
        }
    }

    fn template(&mut self, element: &BytesStart<'_>) {
        self.media = attr(element, b"media").or(self.media.take());
        self.initialization = attr(element, b"initialization").or(self.initialization.take());
        if let Some(start) = attr(element, b"startNumber").and_then(|value| value.parse().ok()) {
            self.start_number = start;
        }
        if let Some(timescale) = attr(element, b"timescale").and_then(|value| value.parse().ok()) {
            self.timescale = Some(timescale);
        }
        if let Some(duration) = attr(element, b"duration").and_then(|value| value.parse().ok()) {
            self.duration = Some(duration);
        }
    }

    fn list(&mut self, element: &BytesStart<'_>) {
        if let Some(initialization) = attr(element, b"initialization") {
            self.initialization = Some(initialization);
        }
        if let Some(timescale) = attr(element, b"timescale").and_then(|value| value.parse().ok()) {
            self.timescale = Some(timescale);
        }
        if let Some(duration) = attr(element, b"duration").and_then(|value| value.parse().ok()) {
            self.duration = Some(duration);
        }
    }

    fn segment_url(&mut self, element: &BytesStart<'_>) {
        if let Some(media) = attr(element, b"media") {
            self.list_urls.push(media);
        }
    }

    fn timeline_segment(&mut self, element: &BytesStart<'_>) {
        let duration = attr(element, b"d")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let repeat = attr(element, b"r")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        let mut time = attr(element, b"t")
            .and_then(|value| value.parse().ok())
            .or_else(|| {
                self.timeline
                    .last()
                    .map(|last: &Segment| last.time + last.duration)
            })
            .unwrap_or(0);
        let repeat = if repeat < 0 { 0 } else { repeat as u64 };
        for _ in 0..=repeat {
            self.timeline.push(Segment {
                number: self.start_number + self.timeline.len() as u64,
                time,
                duration,
            });
            time += duration;
        }
    }

    fn priority(&self) -> (u8, u64) {
        let flac = self
            .codecs
            .as_deref()
            .map(|codecs| codecs.to_ascii_lowercase().contains("flac"))
            .unwrap_or(false);
        (u8::from(flac), self.bandwidth.unwrap_or(0))
    }

    fn finish(self) -> Result<DashManifest> {
        let base = self.base_url.unwrap_or_default();
        let join = |value: &str| -> String {
            if value.starts_with("http://") || value.starts_with("https://") || base.is_empty() {
                value.to_string()
            } else if base.ends_with('/') {
                format!("{base}{value}")
            } else {
                format!("{base}/{value}")
            }
        };
        let substitute = |template: &str| -> String {
            let mut value = template.to_string();
            if let Some(id) = &self.id {
                value = value.replace("$RepresentationID$", id);
            }
            if let Some(bandwidth) = self.bandwidth {
                value = value.replace("$Bandwidth$", &bandwidth.to_string());
            }
            value
        };

        if !self.list_urls.is_empty() {
            let init = self
                .initialization
                .as_deref()
                .map(|value| join(&substitute(value)))
                .ok_or_else(|| anyhow!("MPD SegmentList sem initialization"))?;
            let urls: Vec<String> = self
                .list_urls
                .iter()
                .map(|value| join(&substitute(value)))
                .collect();
            let timeline: Vec<Segment> = urls
                .iter()
                .enumerate()
                .map(|(index, _)| Segment {
                    number: self.start_number + index as u64,
                    time: 0,
                    duration: self.duration.unwrap_or(0),
                })
                .collect();
            let segment_count = urls.len() as u64;
            return Ok(DashManifest {
                codecs: self.codecs,
                sample_rate: self.sample_rate,
                bit_depth: self.bit_depth,
                bandwidth: self.bandwidth,
                init_url: init,
                media_url: urls.first().cloned().unwrap_or_default(),
                start_number: self.start_number,
                timescale: self.timescale.unwrap_or(1),
                timeline,
                explicit_urls: urls,
                segment_count,
            });
        }

        let media = self
            .media
            .as_deref()
            .map(|value| join(&substitute(value)))
            .ok_or_else(|| anyhow!("MPD sem media"))?;
        let init = self
            .initialization
            .as_deref()
            .map(|value| join(&substitute(value)))
            .ok_or_else(|| anyhow!("MPD sem initialization"))?;

        let timeline = if !self.timeline.is_empty() {
            self.timeline
        } else if let Some(duration) = self.duration {
            vec![Segment {
                number: self.start_number,
                time: 0,
                duration,
            }]
        } else {
            return Err(anyhow!("MPD sem SegmentTimeline"));
        };

        let segment_count = if media.contains("$Number$") || media.contains("$Time$") {
            timeline.len() as u64
        } else {
            1
        };

        Ok(DashManifest {
            codecs: self.codecs,
            sample_rate: self.sample_rate,
            bit_depth: self.bit_depth,
            bandwidth: self.bandwidth,
            init_url: init,
            media_url: media,
            start_number: self.start_number,
            timescale: self.timescale.unwrap_or(1),
            timeline,
            explicit_urls: Vec::new(),
            segment_count,
        })
    }
}

fn local_name(name: &[u8]) -> String {
    let text = String::from_utf8_lossy(name);
    text.rsplit(':').next().unwrap_or(&text).to_string()
}

fn attr(element: &BytesStart<'_>, name: &[u8]) -> Option<String> {
    element
        .attributes()
        .flatten()
        .find(|attribute| local_name(attribute.key.as_ref()).as_bytes() == name)
        .and_then(|attribute| attribute.unescape_value().ok())
        .map(|value| value.into_owned())
}

fn text_base(reader: &mut Reader<&[u8]>) -> Result<String> {
    let mut buffer = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Text(text)) => {
                buffer.push_str(&text.decode().unwrap_or_default());
            }
            Ok(Event::End(_)) => return Ok(buffer.trim().to_string()),
            Ok(Event::Eof) => return Ok(buffer.trim().to_string()),
            Err(error) => return Err(anyhow!("{error}")),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DashManifest;

    #[test]
    fn parses_number_template_with_base_url() {
        let xml = r#"<MPD><BaseURL>https://cdn.invalid/base/</BaseURL><Period><AdaptationSet><Representation id="audio" codecs="flac" audioSamplingRate="44100" bandwidth="900000"><SegmentTemplate initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/$Number$.m4s" startNumber="1"><SegmentTimeline><S d="4" r="2"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#;
        let dash = DashManifest::parse(xml).unwrap();
        assert_eq!(dash.init_url, "https://cdn.invalid/base/audio/init.mp4");
        assert_eq!(dash.segment_count, 3);
        assert_eq!(
            dash.segment_urls(),
            vec![
                "https://cdn.invalid/base/audio/1.m4s",
                "https://cdn.invalid/base/audio/2.m4s",
                "https://cdn.invalid/base/audio/3.m4s",
            ]
        );
    }

    #[test]
    fn parses_time_template() {
        let xml = r#"<MPD><Period><AdaptationSet><Representation codecs="flac"><SegmentTemplate initialization="init.mp4" media="$Time$.m4s" timescale="48000"><SegmentTimeline><S t="0" d="192000" r="1"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#;
        let dash = DashManifest::parse(xml).unwrap();
        assert_eq!(dash.segment_urls(), vec!["0.m4s", "192000.m4s"]);
    }

    #[test]
    fn rejects_content_protection() {
        let xml = r#"<MPD><Period><AdaptationSet><ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/><Representation><SegmentTemplate initialization="i" media="$Number$"><SegmentTimeline><S d="1"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#;
        assert!(DashManifest::parse(xml).is_err());
    }

    #[test]
    fn parses_segment_list() {
        let xml = r#"<MPD><Period><AdaptationSet><Representation><SegmentList initialization="init.mp4"><SegmentURL media="s1.m4s"/><SegmentURL media="s2.m4s"/></SegmentList></Representation></AdaptationSet></Period></MPD>"#;
        let dash = DashManifest::parse(xml).unwrap();
        assert_eq!(dash.init_url, "init.mp4");
        assert_eq!(dash.segment_count, 2);
        assert_eq!(dash.segment_urls(), vec!["s1.m4s", "s2.m4s"]);
    }

    #[test]
    fn prefers_flac_representation() {
        let xml = r#"<MPD><Period><AdaptationSet>
            <Representation codecs="mp4a.40.2" bandwidth="999999"><SegmentTemplate initialization="a/init" media="a/$Number$"><SegmentTimeline><S d="1"/></SegmentTimeline></SegmentTemplate></Representation>
            <Representation codecs="flac" bandwidth="100"><SegmentTemplate initialization="b/init" media="b/$Number$"><SegmentTimeline><S d="1"/></SegmentTimeline></SegmentTemplate></Representation>
        </AdaptationSet></Period></MPD>"#;
        let dash = DashManifest::parse(xml).unwrap();
        assert_eq!(dash.codecs.as_deref(), Some("flac"));
        assert_eq!(dash.init_url, "b/init");
    }
}
