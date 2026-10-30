use crate::cache::{self, PartWriter};
use crate::stream::decode::{spawn_decoder, PcmDecoder, PcmRing};
use crate::stream::fetch::{fetch_bytes, FetchPlan, SegmentFetcher};
use crate::stream::file::FileSource;
use crate::stream::reader::SegmentReader;
use crate::{dash::DashManifest, ensure_full_track};
use anyhow::{anyhow, Result};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle as ThreadHandle;
use std::time::Duration;
use talune_api::V1Client;
use talune_player::{AudioFormat, Pull, Source, SourceError};
use tokio::runtime::Handle;
use tokio::task::JoinHandle as TaskHandle;

enum Inner {
    File(FileSource),
    Stream(Box<StreamInner>),
}

pub struct StreamSource {
    inner: Inner,
    format: AudioFormat,
    total_frames: Option<u64>,
}

struct StreamInner {
    runtime: Handle,
    plan: FetchPlan,
    init: Vec<u8>,
    format: AudioFormat,
    total_frames: Option<u64>,
    ring: Arc<PcmRing>,
    cancel: Arc<AtomicBool>,
    fetcher: Option<TaskHandle<()>>,
    decoder: Option<ThreadHandle<()>>,
    writer: Option<Arc<Mutex<Option<PartWriter>>>>,
    delivered: u64,
}

impl StreamSource {
    pub async fn open(
        client: V1Client,
        track_id: i64,
        quality: &str,
        legacy: bool,
    ) -> Result<Self> {
        if let Some(path) = cache::find(track_id, quality)? {
            return Self::from_file(&path);
        }

        let info = client.playback_info(track_id, quality).await?;
        ensure_full_track(&info)?;
        let actual_quality = info.audio_quality.as_deref().unwrap_or(quality);
        if actual_quality != quality {
            if let Some(path) = cache::find(track_id, actual_quality)? {
                return Self::from_file(&path);
            }
        }
        if legacy {
            return Err(StreamUnsupported("modo legado".to_string()).into());
        }
        if !info.is_dash() {
            return Err(StreamUnsupported("manifesto não é DASH".to_string()).into());
        }
        let xml = String::from_utf8(info.manifest_bytes()?).map_err(anyhow::Error::from)?;
        let dash = DashManifest::parse(&xml)?;
        let is_flac = dash
            .codecs
            .as_deref()
            .map(|codecs| codecs.to_ascii_lowercase().contains("flac"))
            .unwrap_or(false);
        if !is_flac {
            return Err(StreamUnsupported("codec não é FLAC".to_string()).into());
        }
        let urls = dash.segment_urls();
        if urls.is_empty() {
            return Err(anyhow!("MPD sem segmentos"));
        }
        let starts = dash.segment_starts();
        let total_seconds = dash.total_seconds();
        let init = fetch_bytes(&dash.init_url).await?;
        let first = fetch_bytes(&urls[0]).await?;
        let mut prefix = init.clone();
        prefix.extend_from_slice(&first);
        let probe = PcmDecoder::open(Cursor::new(prefix.clone()), Some("mp4"))?;
        let format = probe.format();
        drop(probe);
        let total_frames =
            total_seconds.map(|seconds| (seconds * f64::from(format.sample_rate)) as u64);
        let writer = PartWriter::new(track_id, actual_quality, urls.len() + 1)
            .ok()
            .map(|mut writer| {
                let _ = writer.append(&init);
                let _ = writer.append(&first);
                Arc::new(Mutex::new(Some(writer)))
            });
        let plan = FetchPlan {
            init_url: dash.init_url,
            segment_urls: urls,
            segment_starts: starts,
            total_seconds,
            actual_quality: actual_quality.to_string(),
        };
        let runtime = Handle::current();
        let mut inner = StreamInner::new(runtime, plan, init, format, total_frames);
        inner
            .start(1, prefix, 0, writer)
            .map_err(|error| anyhow!(error.to_string()))?;
        Ok(Self {
            inner: Inner::Stream(Box::new(inner)),
            format,
            total_frames,
        })
    }

    pub fn from_file(path: &std::path::Path) -> Result<Self> {
        let source = FileSource::open(path)?;
        let format = source.format();
        let total_frames = source.total_frames();
        Ok(Self {
            inner: Inner::File(source),
            format,
            total_frames,
        })
    }
}

impl Source for StreamSource {
    fn format(&self) -> AudioFormat {
        self.format
    }

    fn total_frames(&self) -> Option<u64> {
        self.total_frames
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        match &mut self.inner {
            Inner::File(source) => source.pull(out, max_frames),
            Inner::Stream(source) => source.pull(out, max_frames),
        }
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        match &mut self.inner {
            Inner::File(source) => source.seek(frame),
            Inner::Stream(source) => source.seek(frame),
        }
    }

    fn buffered_frames(&self) -> usize {
        match &self.inner {
            Inner::File(source) => source.buffered_frames(),
            Inner::Stream(source) => source.buffered_frames(),
        }
    }
}

impl StreamInner {
    fn new(
        runtime: Handle,
        plan: FetchPlan,
        init: Vec<u8>,
        format: AudioFormat,
        total_frames: Option<u64>,
    ) -> Self {
        Self {
            runtime,
            plan,
            init,
            format,
            total_frames,
            ring: PcmRing::new(1),
            cancel: Arc::new(AtomicBool::new(false)),
            fetcher: None,
            decoder: None,
            writer: None,
            delivered: 0,
        }
    }

    fn start(
        &mut self,
        segment: usize,
        prefix: Vec<u8>,
        skip_frames: u64,
        writer: Option<Arc<Mutex<Option<PartWriter>>>>,
    ) -> Result<(), SourceError> {
        self.stop();
        self.writer = writer;
        self.cancel = Arc::new(AtomicBool::new(false));
        let (rx, task) = SegmentFetcher::spawn(
            &self.runtime,
            self.plan.clone(),
            segment,
            self.writer.clone(),
            self.cancel.clone(),
        );
        let reader = SegmentReader::new(prefix, rx, self.cancel.clone());
        let ring = PcmRing::new(3 * self.format.sample_rate as usize);
        let decoder = spawn_decoder(
            reader,
            "mp4",
            skip_frames,
            ring.clone(),
            self.cancel.clone(),
        );
        self.ring = ring;
        self.fetcher = Some(task);
        self.decoder = Some(decoder);
        Ok(())
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(task) = self.fetcher.take() {
            task.abort();
        }
        if let Some(writer) = self.writer.take() {
            if let Ok(mut guard) = writer.lock() {
                if let Some(mut writer) = guard.take() {
                    writer.invalidate();
                }
            }
        }
        self.ring.close();
        if let Some(decoder) = self.decoder.take() {
            let _ = decoder.join();
        }
    }

    fn pull(&mut self, out: &mut [u8], max_frames: usize) -> Pull {
        let pulled = self.ring.pull(out, max_frames);
        if let Pull::Frames(frames) = pulled {
            self.delivered = self.delivered.saturating_add(frames as u64);
        }
        pulled
    }

    fn seek(&mut self, frame: u64) -> Result<(), SourceError> {
        let frame = self
            .total_frames
            .map(|total| frame.min(total))
            .unwrap_or(frame);
        let buffered_end = self
            .delivered
            .saturating_add(self.ring.buffered_frames() as u64);
        if frame >= self.delivered && frame <= buffered_end {
            let mut remaining = frame - self.delivered;
            let frame_bytes = usize::from(self.format.channels) * usize::from(self.format.bits / 8);
            if frame_bytes == 0 {
                return Err(SourceError::Decode("formato sem frames".to_string()));
            }
            let mut scratch = vec![0u8; frame_bytes * 4096];
            while remaining > 0 {
                let request = (remaining as usize).min(4096);
                match self.ring.pull(&mut scratch, request) {
                    Pull::Frames(0) | Pull::Pending => std::thread::sleep(Duration::from_millis(5)),
                    Pull::Frames(frames) => {
                        remaining = remaining.saturating_sub(frames as u64);
                        self.delivered = self.delivered.saturating_add(frames as u64);
                    }
                    Pull::End => {
                        return Err(SourceError::Decode(
                            "fim antes do ponto de seek".to_string(),
                        ))
                    }
                    Pull::Failed(error) => return Err(error),
                }
            }
            return Ok(());
        }

        let rate = f64::from(self.format.sample_rate.max(1));
        let seconds = frame as f64 / rate;
        let mut segment = 0usize;
        for (index, start) in self.plan.segment_starts.iter().enumerate() {
            if seconds >= *start {
                segment = index;
            } else {
                break;
            }
        }
        if segment >= self.plan.segment_urls.len() {
            return Err(SourceError::Decode("seek fora da faixa".to_string()));
        }
        let start_frame = (self
            .plan
            .segment_starts
            .get(segment)
            .copied()
            .unwrap_or(0.0)
            * rate) as u64;
        let skip = frame.saturating_sub(start_frame);
        self.start(segment, self.init.clone(), skip, None)?;
        self.delivered = frame;
        Ok(())
    }

    fn buffered_frames(&self) -> usize {
        self.ring.buffered_frames()
    }
}

impl Drop for StreamInner {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug)]
pub struct StreamUnsupported(pub String);

impl std::fmt::Display for StreamUnsupported {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for StreamUnsupported {}
