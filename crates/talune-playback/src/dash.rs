use anyhow::{anyhow, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

#[derive(Debug, Clone)]
pub struct DashManifest {
    pub codecs: Option<String>,
    pub sample_rate: Option<u32>,
    pub init_url: String,
    pub media_url: String,
    pub start_number: u64,
    pub segment_count: u64,
}

impl DashManifest {
    pub fn parse(xml: &str) -> Result<Self> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);

        let mut codecs = None;
        let mut sample_rate = None;
        let mut init_url = None;
        let mut media_url = None;
        let mut start_number = 1u64;
        let mut segment_count = 0u64;

        loop {
            match reader.read_event() {
                Ok(Event::Start(element)) | Ok(Event::Empty(element)) => {
                    match element.name().as_ref() {
                        b"Representation" => {
                            codecs = attr(&element, b"codecs").or(codecs);
                            sample_rate = attr(&element, b"audioSamplingRate")
                                .and_then(|value| value.parse().ok())
                                .or(sample_rate);
                        }
                        b"SegmentTemplate" => {
                            init_url = attr(&element, b"initialization").or(init_url);
                            media_url = attr(&element, b"media").or(media_url);
                            start_number = attr(&element, b"startNumber")
                                .and_then(|value| value.parse().ok())
                                .unwrap_or(start_number);
                        }
                        b"S" => {
                            let repeat = attr(&element, b"r")
                                .and_then(|value| value.parse::<u64>().ok())
                                .unwrap_or(0);
                            segment_count += repeat + 1;
                        }
                        _ => {}
                    }
                }
                Ok(Event::Eof) => break,
                Err(error) => return Err(anyhow!("MPD invalido: {error}")),
                _ => {}
            }
        }

        let init_url = init_url.ok_or_else(|| anyhow!("MPD sem initialization"))?;
        let media_url = media_url.ok_or_else(|| anyhow!("MPD sem media"))?;
        if segment_count == 0 {
            return Err(anyhow!("MPD sem SegmentTimeline"));
        }

        Ok(Self {
            codecs,
            sample_rate,
            init_url,
            media_url,
            start_number,
            segment_count,
        })
    }

    pub fn segment_urls(&self) -> Vec<String> {
        (0..self.segment_count)
            .map(|index| {
                self.media_url
                    .replace("$Number$", &(self.start_number + index).to_string())
            })
            .collect()
    }
}

fn attr(element: &BytesStart<'_>, name: &[u8]) -> Option<String> {
    element
        .attributes()
        .flatten()
        .find(|attribute| attribute.key.as_ref() == name)
        .and_then(|attribute| attribute.unescape_value().ok())
        .map(|value| value.into_owned())
}

#[cfg(test)]
mod tests {
    use super::DashManifest;

    #[test]
    fn unescapes_template_urls() {
        let xml = r#"<MPD><Period><AdaptationSet><Representation codecs="flac" audioSamplingRate="96000"><SegmentTemplate initialization="https://cdn.invalid/0.mp4?a=1&amp;b=2" media="https://cdn.invalid/$Number$.mp4?a=1&amp;b=2" startNumber="1"><SegmentTimeline><S d="1" r="2"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#;
        let dash = DashManifest::parse(xml).unwrap();
        assert_eq!(dash.init_url, "https://cdn.invalid/0.mp4?a=1&b=2");
        assert_eq!(
            dash.segment_urls(),
            vec![
                "https://cdn.invalid/1.mp4?a=1&b=2",
                "https://cdn.invalid/2.mp4?a=1&b=2",
                "https://cdn.invalid/3.mp4?a=1&b=2",
            ]
        );
        assert_eq!(dash.sample_rate, Some(96000));
    }
}
