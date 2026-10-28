use crate::Decoded;
use anyhow::{anyhow, Result};
use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::macos_helpers::{
    audio_unit_from_device_id, find_matching_physical_format, get_audio_device_ids,
    get_default_device_id, get_device_name, get_hogging_pid, set_device_physical_stream_format,
    set_device_sample_rate, toggle_hog_mode,
};
use coreaudio::audio_unit::render_callback::{self, data};
use coreaudio::audio_unit::{AudioUnit, Element, SampleFormat, Scope, StreamFormat};
use objc2_audio_toolbox::kAudioUnitProperty_StreamFormat;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Clone, Copy)]
enum Kind {
    I16,
    I32,
}

struct Queue {
    samples: VecDeque<i64>,
    played: u64,
}

pub struct Output {
    unit: AudioUnit,
    device_id: u32,
    hogged: bool,
    kind: Kind,
    channels: u16,
    sample_rate: u32,
    bits: u16,
    device_name: String,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    enqueued: u64,
    started: bool,
}

impl Output {
    pub fn open(decoded: &Decoded, device_name: Option<&str>) -> Result<Self> {
        let device_id = match device_name {
            Some(name) => get_device_id(name)?,
            None => get_default_device_id(false)
                .map_err(|error| anyhow!("default device: {:?}", error))?,
        };
        let name = get_device_name(device_id).unwrap_or_else(|_| "(sem nome)".to_string());
        set_device_sample_rate(device_id, decoded.sample_rate as f64)
            .map_err(|error| anyhow!("sample rate: {:?}", error))?;

        let pid = get_hogging_pid(device_id).map_err(|error| anyhow!("hog pid: {:?}", error))?;
        let hogged = if pid == -1 {
            toggle_hog_mode(device_id).map_err(|error| anyhow!("hog: {:?}", error))?
                == std::process::id() as i32
        } else {
            false
        };

        let mut unit = audio_unit_from_device_id(device_id, false)
            .map_err(|error| anyhow!("audio unit: {:?}", error))?;

        let kind = if decoded.bits <= 16 {
            Kind::I16
        } else {
            Kind::I32
        };
        let sample_format = match kind {
            Kind::I16 => SampleFormat::I16,
            Kind::I32 => SampleFormat::I32,
        };
        let flags = LinearPcmFlags::IS_SIGNED_INTEGER | LinearPcmFlags::IS_PACKED;
        let stream_format = StreamFormat {
            sample_rate: decoded.sample_rate as f64,
            sample_format,
            flags,
            channels: decoded.channels as u32,
        };
        let hardware = StreamFormat {
            sample_rate: decoded.sample_rate as f64,
            sample_format,
            flags: LinearPcmFlags::empty(),
            channels: decoded.channels as u32,
        };
        let hardware = find_matching_physical_format(device_id, hardware)
            .ok_or_else(|| anyhow!("formato físico não suportado"))?;
        set_device_physical_stream_format(device_id, hardware)
            .map_err(|error| anyhow!("physical format: {:?}", error))?;
        unit.set_property(
            kAudioUnitProperty_StreamFormat,
            Scope::Input,
            Element::Output,
            Some(&stream_format.to_asbd()),
        )
        .map_err(|error| anyhow!("stream format: {:?}", error))?;

        let queue = Arc::new((
            Mutex::new(Queue {
                samples: VecDeque::new(),
                played: 0,
            }),
            Condvar::new(),
        ));

        match kind {
            Kind::I16 => {
                let queue = queue.clone();
                unit.set_render_callback(
                    move |args: render_callback::Args<data::Interleaved<i16>>| {
                        let mut state = queue.0.lock().unwrap();
                        for sample in args.data.buffer.iter_mut() {
                            *sample = state.samples.pop_front().unwrap_or(0) as i16;
                        }
                        let channels = args.data.buffer.len() / args.num_frames.max(1);
                        state.played += args.num_frames as u64 * channels as u64;
                        queue.1.notify_all();
                        Ok(())
                    },
                )
                .map_err(|error| anyhow!("callback: {:?}", error))?;
            }
            Kind::I32 => {
                let queue = queue.clone();
                unit.set_render_callback(
                    move |args: render_callback::Args<data::Interleaved<i32>>| {
                        let mut state = queue.0.lock().unwrap();
                        for sample in args.data.buffer.iter_mut() {
                            *sample = state.samples.pop_front().unwrap_or(0) as i32;
                        }
                        let channels = args.data.buffer.len() / args.num_frames.max(1);
                        state.played += args.num_frames as u64 * channels as u64;
                        queue.1.notify_all();
                        Ok(())
                    },
                )
                .map_err(|error| anyhow!("callback: {:?}", error))?;
            }
        }

        Ok(Self {
            unit,
            device_id,
            hogged,
            kind,
            channels: decoded.channels,
            sample_rate: decoded.sample_rate,
            bits: decoded.bits,
            device_name: name,
            queue,
            enqueued: 0,
            started: false,
        })
    }

    pub fn format(&self) -> (u32, u16, u16) {
        (self.sample_rate, self.channels, self.bits)
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn write_all(
        &mut self,
        pcm: &[u8],
        start_frame: usize,
        max_frames: Option<usize>,
    ) -> Result<usize> {
        if !self.started {
            self.unit
                .start()
                .map_err(|error| anyhow!("start: {:?}", error))?;
            self.started = true;
        }
        let bytes = self.bits as usize / 8;
        let frame_bytes = bytes * self.channels as usize;
        let total = pcm.len() / frame_bytes;
        let start = start_frame.min(total);
        let end = max_frames
            .map(|frames| (start + frames).min(total))
            .unwrap_or(total);
        if start >= end {
            return Ok(start);
        }
        let mut values = Vec::with_capacity((end - start) * self.channels as usize);
        match self.kind {
            Kind::I16 => {
                for frame in start..end {
                    for channel in 0..self.channels as usize {
                        let offset = frame * frame_bytes + channel * 2;
                        values.push(i16::from_le_bytes([pcm[offset], pcm[offset + 1]]) as i64);
                    }
                }
            }
            Kind::I32 => {
                for frame in start..end {
                    for channel in 0..self.channels as usize {
                        let offset = frame * frame_bytes + channel * 4;
                        values.push(i32::from_le_bytes([
                            pcm[offset],
                            pcm[offset + 1],
                            pcm[offset + 2],
                            pcm[offset + 3],
                        ]) as i64);
                    }
                }
            }
        }

        {
            let mut state = self.queue.0.lock().unwrap();
            state.samples.extend(values);
            self.enqueued += (end - start) as u64 * self.channels as u64;
        }
        let mut state = self.queue.0.lock().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state.played < self.enqueued {
            if std::time::Instant::now() >= deadline {
                break;
            }
            let (next, _) = self
                .queue
                .1
                .wait_timeout(state, std::time::Duration::from_millis(100))
                .unwrap();
            state = next;
        }
        Ok(end)
    }

    pub fn drain(&mut self) {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let _ = self.unit.stop();
        if self.hogged {
            let _ = toggle_hog_mode(self.device_id);
        }
    }
}

pub fn list_devices() -> Result<Vec<String>> {
    let ids = get_audio_device_ids().map_err(|error| anyhow!("devices: {:?}", error))?;
    let mut names = Vec::new();
    for id in ids {
        if let Ok(name) = get_device_name(id) {
            names.push(name);
        }
    }
    Ok(names)
}

fn get_device_id(name: &str) -> Result<u32> {
    let ids = get_audio_device_ids().map_err(|error| anyhow!("devices: {:?}", error))?;
    for id in ids {
        if let Ok(device_name) = get_device_name(id) {
            if device_name == name {
                return Ok(id);
            }
        }
    }
    Err(anyhow!("dispositivo não encontrado: {name}"))
}
