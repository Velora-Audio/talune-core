use crate::stream::decode::PcmDecoder;
use anyhow::{anyhow, Result};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use talune_player::audio::frame_bytes;
use talune_player::{AudioFormat, Pull, Source, SourceError};

pub struct FileSource {
    path: PathBuf,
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
        let decoder = PcmDecoder::open(file, extension)?;
        let format = decoder.format();
        let total_frames = decoder.total_frames();
        Ok(Self {
            path: path.to_path_buf(),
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

    fn reopen(&self, frame: u64) -> Result<(PcmDecoder, Vec<u8>)> {
        let file = File::open(&self.path)?;
        let extension = self.path.extension().and_then(|value| value.to_str());
        let mut decoder = PcmDecoder::open(file, extension)?;
        let frame_bytes = frame_bytes(&self.format);
        if frame_bytes == 0 {
            return Err(anyhow!("formato sem frames"));
        }
        let mut skipped = 0u64;
        let mut pending = Vec::new();
        while skipped < frame {
            let Some(chunk) = decoder.next_chunk()? else {
                break;
            };
            let frames = (chunk.len() / frame_bytes) as u64;
            if frames == 0 {
                continue;
            }
            if skipped + frames <= frame {
                skipped += frames;
                continue;
            }
            let drop_frames = (frame - skipped) as usize;
            pending.extend_from_slice(&chunk[drop_frames * frame_bytes..]);
            skipped = frame;
        }
        Ok((decoder, pending))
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
        let (decoder, pending) = self
            .reopen(frame)
            .map_err(|error| SourceError::Decode(error.to_string()))?;
        self.decoder = decoder;
        self.pending = pending;
        self.pending_position = 0;
        self.cursor = frame;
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
