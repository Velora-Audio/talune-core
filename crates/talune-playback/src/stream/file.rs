use crate::{decode_cached, Decoded};
use anyhow::Result;
use std::path::Path;
use std::sync::Arc;
use talune_player::{AudioFormat, Pull, Source, SourceError};

pub struct FileSource {
    decoded: Arc<Decoded>,
    cursor: usize,
}

impl FileSource {
    pub fn open(path: &Path) -> Result<Self> {
        let decoded = decode_cached(&path.to_path_buf())?;
        Ok(Self {
            decoded: Arc::new(decoded),
            cursor: 0,
        })
    }

    fn frame_bytes(&self) -> usize {
        self.decoded.frame_bytes()
    }
}

impl Source for FileSource {
    fn format(&self) -> AudioFormat {
        self.decoded.format()
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.decoded.frames() as u64)
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        let frame_bytes = self.frame_bytes();
        if frame_bytes == 0 || out.len() < frame_bytes {
            return Pull::Frames(0);
        }
        let remaining = self.decoded.frames().saturating_sub(self.cursor);
        if remaining == 0 {
            return Pull::End;
        }
        let frames = max_frames.min(out.len() / frame_bytes).min(remaining);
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
}
