use crate::stream::decode::PcmDecoder;
use anyhow::Result;
use std::fs::{self, File};
use std::path::Path;
use talune_player::audio::frame_bytes;
use talune_player::{AudioFormat, Pull, Source, SourceError};

pub struct FileSource {
    decoder: PcmDecoder,
    format: AudioFormat,
    total_frames: Option<u64>,
    cursor: u64,
    pending: Vec<u8>,
    pending_position: usize,
}

impl FileSource {
    pub fn open(path: &Path) -> Result<Self> {
        match Self::open_inner(path) {
            Ok(source) => Ok(source),
            Err(error) => {
                let _ = fs::remove_file(path);
                Err(error)
            }
        }
    }

    fn open_inner(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let extension = path.extension().and_then(|value| value.to_str());
        let trim = extension
            .filter(|extension| matches!(*extension, "m4a" | "mp4"))
            .and_then(|_| crate::stream::mp4::trim_from_path(path));
        let decoder = PcmDecoder::open_with_trim(file, extension, trim)?;
        let format = decoder.format();
        let total_frames = decoder.total_frames();
        Ok(Self {
            decoder,
            format,
            total_frames,
            cursor: 0,
            pending: Vec::new(),
            pending_position: 0,
        })
    }

    fn frame_bytes(&self) -> usize {
        frame_bytes(&self.format)
    }
}

impl Source for FileSource {
    fn format(&self) -> AudioFormat {
        self.format
    }

    fn total_frames(&self) -> Option<u64> {
        self.total_frames
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        let frame_bytes = self.frame_bytes();
        if frame_bytes == 0 || out.is_empty() {
            return Pull::Frames(0);
        }
        loop {
            if self.pending_position < self.pending.len() {
                let available = (self.pending.len() - self.pending_position) / frame_bytes;
                let frames = max_frames.min(out.len() / frame_bytes).min(available);
                if frames == 0 {
                    return Pull::Frames(0);
                }
                let start = self.pending_position;
                let end = start + frames * frame_bytes;
                out[..frames * frame_bytes].copy_from_slice(&self.pending[start..end]);
                self.pending_position = end;
                self.cursor += frames as u64;
                if self.pending_position >= self.pending.len() {
                    self.pending.clear();
                    self.pending_position = 0;
                }
                return Pull::Frames(frames);
            }
            match self.decoder.next_chunk() {
                Ok(Some(chunk)) => {
                    self.pending = chunk;
                    self.pending_position = 0;
                }
                Ok(None) => return Pull::End,
                Err(error) => return Pull::Failed(SourceError::Decode(error.to_string())),
            }
        }
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        let frame = self
            .total_frames
            .map(|total| frame.min(total))
            .unwrap_or(frame);
        let actual = self
            .decoder
            .seek_to(frame)
            .map_err(|error| SourceError::Decode(error.to_string()))?;
        let mut remaining = residual_frames(actual, frame)?;
        let frame_bytes = self.frame_bytes();
        if frame_bytes == 0 {
            return Err(SourceError::Decode("formato sem frames".to_string()));
        }
        self.pending.clear();
        self.pending_position = 0;
        while remaining > 0 {
            let Some(chunk) = self
                .decoder
                .next_chunk()
                .map_err(|error| SourceError::Decode(error.to_string()))?
            else {
                break;
            };
            let frames = (chunk.len() / frame_bytes) as u64;
            if frames == 0 {
                continue;
            }
            if frames <= remaining {
                remaining -= frames;
                continue;
            }
            self.pending = chunk[remaining as usize * frame_bytes..].to_vec();
            remaining = 0;
        }
        self.cursor = frame.saturating_sub(remaining);
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        if let Some(total) = self.total_frames {
            return total.saturating_sub(self.cursor) as usize;
        }
        let frame_bytes = self.frame_bytes();
        self.pending
            .len()
            .saturating_sub(self.pending_position)
            .checked_div(frame_bytes)
            .unwrap_or(0)
    }
}

fn residual_frames(actual: u64, target: u64) -> Result<u64, SourceError> {
    if actual > target {
        return Err(SourceError::Decode("seek além do alvo".to_string()));
    }
    Ok(target - actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_residual_frames_reject_a_position_after_the_target() {
        let error = residual_frames(1_100, 1_000).unwrap_err();
        assert_eq!(error, SourceError::Decode("seek além do alvo".to_string()));
        assert_eq!(residual_frames(900, 1_000), Ok(100));
        assert_eq!(residual_frames(1_000, 1_000), Ok(0));
    }
}
