use crate::audio::Decoded;
use std::sync::{Arc, Mutex};
use talune_protocol::payloads::AudioFormat;

pub type SourceHandle = Arc<Mutex<Box<dyn Source>>>;

pub trait Source: Send {
    fn format(&self) -> AudioFormat;
    fn total_frames(&self) -> Option<u64>;
    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull;
    fn seek(&mut self, frame: u64) -> Result<(), SourceError>;
    fn buffered_frames(&self) -> usize;
    fn is_buffering(&self) -> bool {
        false
    }
    fn served_quality(&self) -> Option<&str> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pull {
    Frames(usize),
    Pending,
    End,
    Failed(SourceError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    Network(String),
    Decode(String),
    RateLimited,
    Cancelled,
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::Network(message) | SourceError::Decode(message) => {
                formatter.write_str(message)
            }
            SourceError::RateLimited => formatter.write_str("rate limited"),
            SourceError::Cancelled => formatter.write_str("cancelled"),
        }
    }
}

impl std::error::Error for SourceError {}

pub struct DecodedSource {
    decoded: Arc<Decoded>,
    cursor: usize,
    served_quality: Option<String>,
}

impl DecodedSource {
    pub fn new(decoded: Arc<Decoded>) -> Self {
        Self {
            decoded,
            cursor: 0,
            served_quality: None,
        }
    }

    pub fn with_quality(decoded: Arc<Decoded>, served_quality: impl Into<String>) -> Self {
        Self {
            decoded,
            cursor: 0,
            served_quality: Some(served_quality.into()),
        }
    }
}

impl Source for DecodedSource {
    fn format(&self) -> AudioFormat {
        self.decoded.format()
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.decoded.frames() as u64)
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        let frame_bytes = self.decoded.frame_bytes();
        if frame_bytes == 0 || out.len() < frame_bytes {
            return Pull::Frames(0);
        }
        let remaining = self.decoded.frames().saturating_sub(self.cursor);
        if remaining == 0 {
            return Pull::End;
        }
        let frames = max_frames.min(out.len() / frame_bytes).min(remaining);
        if frames == 0 {
            return Pull::Frames(0);
        }
        let start = self.cursor * frame_bytes;
        let end = start + frames * frame_bytes;
        out[..frames * frame_bytes].copy_from_slice(&self.decoded.pcm[start..end]);
        self.cursor += frames;
        Pull::Frames(frames)
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        let frame = usize::try_from(frame).unwrap_or(usize::MAX);
        self.cursor = frame.min(self.decoded.frames());
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.decoded.frames().saturating_sub(self.cursor)
    }

    fn served_quality(&self) -> Option<&str> {
        self.served_quality.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_decoded(frames: usize) -> Decoded {
        Decoded {
            sample_rate: 44_100,
            channels: 2,
            bits: 16,
            valid_bits: 16,
            pcm: vec![0; frames * 4],
        }
    }

    #[test]
    fn decoded_source_pulls_in_chunks_and_ends() {
        let decoded = Arc::new(fixture_decoded(10));
        let mut source = DecodedSource::new(decoded);
        let mut out = vec![0u8; 32];
        assert!(matches!(source.pull(&mut out, 2), Pull::Frames(2)));
        assert!(matches!(source.pull(&mut out, 8), Pull::Frames(8)));
        assert!(matches!(source.pull(&mut out, 2), Pull::End));
    }

    #[test]
    fn decoded_source_seeks_in_frames() {
        let decoded = Arc::new(fixture_decoded(10));
        let mut source = DecodedSource::new(decoded);
        source.seek(4).unwrap();
        assert_eq!(source.buffered_frames(), 6);
        let mut out = vec![0u8; 8];
        assert!(matches!(source.pull(&mut out, 2), Pull::Frames(2)));
    }

    #[test]
    fn decoded_source_never_buffers() {
        let source = DecodedSource::new(Arc::new(fixture_decoded(10)));
        assert!(!source.is_buffering());
    }

    #[test]
    fn decoded_source_reports_served_quality_when_known() {
        let source = DecodedSource::new(Arc::new(fixture_decoded(10)));
        assert_eq!(source.served_quality(), None);
        let source = DecodedSource::with_quality(Arc::new(fixture_decoded(10)), "HIGH");
        assert_eq!(source.served_quality(), Some("HIGH"));
    }
}
