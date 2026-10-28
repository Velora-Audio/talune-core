use crate::{Decoded, DeviceInfo};
use anyhow::{anyhow, bail, Result};
use std::time::{Duration, Instant};
use wasapi::*;

pub struct Output {
    client: AudioClient,
    render: AudioRenderClient,
    event: Option<Handle>,
    blockalign: usize,
    sample_rate: u32,
    channels: u16,
    bits: u16,
    valid_bits: u16,
    device_id: String,
    device_name: String,
    started: bool,
    buffer_frames: usize,
    exclusive: bool,
    polling: bool,
    underruns: u32,
}

impl Output {
    pub fn open(decoded: &Decoded, device: Option<&str>, exclusive: bool) -> Result<Self> {
        initialize_mta()
            .ok()
            .map_err(|error| anyhow!("COM: {:?}", error))?;
        let enumerator =
            DeviceEnumerator::new().map_err(|error| anyhow!("enumerator: {:?}", error))?;
        let (device, used_default) = resolve_device(&enumerator, device)?;
        let name = device
            .get_friendlyname()
            .unwrap_or_else(|_| "(sem nome)".to_string());
        let id = device.get_id().unwrap_or_default();
        if used_default {
            eprintln!("dispositivo de áudio não encontrado; usando o padrão: {name}");
        }

        let store_bits = decoded.bits;
        let valid_bits = decoded.valid_bits;
        let desired = WaveFormat::new(
            store_bits as usize,
            valid_bits as usize,
            &SampleType::Int,
            decoded.sample_rate as usize,
            decoded.channels as usize,
            None,
        );

        if exclusive {
            let negotiated = device
                .get_iaudioclient()
                .ok()
                .and_then(|client| client.is_supported_exclusive_with_quirks(&desired).ok());
            if let Some(negotiated) = negotiated.filter(|format| matches_exactly(format, decoded)) {
                let minimum_period = device
                    .get_iaudioclient()
                    .ok()
                    .and_then(|client| client.get_device_period().ok())
                    .map(|(_, minimum)| minimum)
                    .unwrap_or(0);
                let mut periods = Vec::new();
                if let Ok(client) = device.get_iaudioclient() {
                    for target in [200_000i64, 3 * minimum_period / 2] {
                        if let Ok(period) =
                            client.calculate_aligned_period_near(target, Some(128), &negotiated)
                        {
                            if !periods.contains(&period) {
                                periods.push(period);
                            }
                        }
                    }
                }
                if periods.is_empty() {
                    periods.push(minimum_period);
                }
                for period in periods {
                    if let Ok(mut client) = device.get_iaudioclient() {
                        if client
                            .initialize_client(
                                &negotiated,
                                &Direction::Render,
                                &StreamMode::EventsExclusive { period_hns: period },
                            )
                            .is_ok()
                        {
                            return Self::from_client(client, negotiated, true, true, id, name);
                        }
                    }
                    if let Ok(mut client) = device.get_iaudioclient() {
                        if client
                            .initialize_client(
                                &negotiated,
                                &Direction::Render,
                                &StreamMode::PollingExclusive {
                                    buffer_duration_hns: period * 4,
                                    period_hns: period,
                                },
                            )
                            .is_ok()
                        {
                            return Self::from_client(client, negotiated, true, false, id, name);
                        }
                    }
                }
            }
        }

        let mut client = device
            .get_iaudioclient()
            .map_err(|error| anyhow!("client: {:?}", error))?;
        let (default_period, _) = client
            .get_device_period()
            .map_err(|error| anyhow!("period: {:?}", error))?;
        client
            .initialize_client(
                &desired,
                &Direction::Render,
                &StreamMode::EventsShared {
                    autoconvert: true,
                    buffer_duration_hns: default_period,
                },
            )
            .map_err(|error| anyhow!("shared: {:?}", error))?;
        Self::from_client(client, desired, false, true, id, name)
    }

    fn from_client(
        client: AudioClient,
        format: WaveFormat,
        exclusive: bool,
        with_event: bool,
        device_id: String,
        device_name: String,
    ) -> Result<Self> {
        let blockalign = format.get_blockalign() as usize;
        let sample_rate = format.get_samplespersec();
        let channels = format.get_nchannels();
        let bits = format.get_bitspersample();
        let valid_bits = format.get_validbitspersample();
        let event = if with_event {
            Some(
                client
                    .set_get_eventhandle()
                    .map_err(|error| anyhow!("event: {:?}", error))?,
            )
        } else {
            None
        };
        let render = client
            .get_audiorenderclient()
            .map_err(|error| anyhow!("render: {:?}", error))?;
        let buffer_frames = client
            .get_buffer_size()
            .map_err(|error| anyhow!("buffer size: {:?}", error))?
            as usize;
        Ok(Self {
            client,
            render,
            event,
            blockalign,
            sample_rate,
            channels,
            bits,
            valid_bits,
            device_id,
            device_name,
            started: false,
            buffer_frames,
            exclusive,
            polling: !with_event,
            underruns: 0,
        })
    }

    pub fn format(&self) -> (u32, u16, u16) {
        (self.sample_rate, self.channels, self.bits)
    }

    pub fn valid_bits(&self) -> u16 {
        self.valid_bits
    }

    pub fn is_exclusive(&self) -> bool {
        self.exclusive
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn underruns(&self) -> u32 {
        self.underruns
    }

    pub fn start(&mut self) -> Result<()> {
        if self.started {
            return Ok(());
        }
        self.client
            .start_stream()
            .map_err(|error| anyhow!("start: {:?}", error))?;
        self.started = true;
        Ok(())
    }

    pub fn write_all(
        &mut self,
        pcm: &[u8],
        start_frame: usize,
        max_frames: Option<usize>,
    ) -> Result<usize> {
        let total_frames = pcm.len() / self.blockalign;
        let start = start_frame.min(total_frames);
        let end = max_frames
            .map(|frames| (start + frames).min(total_frames))
            .unwrap_or(total_frames);
        let mut frame = start;

        let initial = self
            .client
            .get_available_space_in_frames()
            .map_err(|error| anyhow!("space: {:?}", error))? as usize;
        frame = self.write_chunk(pcm, frame, end, initial)?;
        self.start()?;

        while frame < end {
            if let Some(event) = self.event.as_ref() {
                if event.wait_for_event(1000).is_err() {
                    self.underruns = self.underruns.saturating_add(1);
                    bail!("timeout no dispositivo de áudio");
                }
            } else {
                self.wait(5);
            }
            let available =
                self.client
                    .get_available_space_in_frames()
                    .map_err(|error| anyhow!("space: {:?}", error))? as usize;
            frame = self.write_chunk(pcm, frame, end, available)?;
        }
        Ok(frame)
    }

    pub fn available_frames(&self) -> Result<usize> {
        self.client
            .get_available_space_in_frames()
            .map(|frames| frames as usize)
            .map_err(|error| anyhow!("space: {:?}", error))
    }

    pub fn current_padding(&self) -> usize {
        self.client
            .get_current_padding()
            .map(|frames| frames as usize)
            .unwrap_or(0)
    }

    pub fn wait(&self, milliseconds: u32) {
        if self.polling {
            std::thread::sleep(Duration::from_millis(5));
        } else if let Some(event) = self.event.as_ref() {
            let _ = event.wait_for_event(milliseconds);
        } else {
            std::thread::sleep(Duration::from_millis(milliseconds.min(10) as u64));
        }
    }

    pub fn stop(&mut self) {
        if self.started {
            let _ = self.client.stop_stream();
            self.started = false;
        }
    }

    pub fn blockalign(&self) -> usize {
        self.blockalign
    }

    pub fn buffer_frames(&self) -> usize {
        self.buffer_frames
    }

    pub fn write_buffer(&mut self, data: &[u8], frames: usize) -> Result<()> {
        self.render
            .write_to_device(frames, data, None)
            .map_err(|error| anyhow!("write: {:?}", error))
    }

    pub fn write_from(
        &mut self,
        pcm: &[u8],
        frame: usize,
        end: usize,
        available: usize,
    ) -> Result<usize> {
        self.write_chunk(pcm, frame, end, available)
    }

    fn write_chunk(
        &mut self,
        pcm: &[u8],
        frame: usize,
        end: usize,
        available: usize,
    ) -> Result<usize> {
        if frame >= end || available == 0 {
            return Ok(frame);
        }
        let wanted = self.buffer_frames.min(available);
        let take = wanted.min(end - frame);
        let mut data = vec![0u8; wanted * self.blockalign];
        let source = &pcm[frame * self.blockalign..(frame + take) * self.blockalign];
        data[..source.len()].copy_from_slice(source);
        self.render
            .write_to_device(wanted, &data, None)
            .map_err(|error| anyhow!("write: {:?}", error))?;
        Ok(frame + take)
    }

    pub fn drain(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.started && Instant::now() < deadline {
            if self.current_padding() == 0 {
                break;
            }
            self.wait(20);
        }
        self.stop();
    }
}

fn resolve_device(enumerator: &DeviceEnumerator, selector: Option<&str>) -> Result<(Device, bool)> {
    if let Some(value) = selector {
        if let Ok(device) = enumerator.get_device(value) {
            return Ok((device, false));
        }
        if let Ok(collection) = enumerator.get_device_collection(&Direction::Render) {
            if let Ok(device) = collection.get_device_with_name(value) {
                return Ok((device, false));
            }
        }
    }
    let device = enumerator
        .get_default_device(&Direction::Render)
        .map_err(|error| anyhow!("device: {:?}", error))?;
    Ok((device, selector.is_some()))
}

fn matches_exactly(format: &WaveFormat, decoded: &Decoded) -> bool {
    format.get_samplespersec() == decoded.sample_rate
        && format.get_nchannels() == decoded.channels
        && format.get_bitspersample() == decoded.bits
        && format.get_validbitspersample() == decoded.valid_bits
        && matches!(format.get_subformat(), Ok(SampleType::Int))
}

pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    initialize_mta()
        .ok()
        .map_err(|error| anyhow!("COM: {:?}", error))?;
    let enumerator = DeviceEnumerator::new().map_err(|error| anyhow!("enumerator: {:?}", error))?;
    let default_id = enumerator
        .get_default_device(&Direction::Render)
        .ok()
        .and_then(|device| device.get_id().ok());
    let collection = enumerator
        .get_device_collection(&Direction::Render)
        .map_err(|error| anyhow!("collection: {:?}", error))?;
    let mut devices = Vec::new();
    for device in (&collection).into_iter().flatten() {
        let Ok(id) = device.get_id() else { continue };
        let name = device
            .get_friendlyname()
            .unwrap_or_else(|_| "(sem nome)".to_string());
        devices.push(DeviceInfo {
            is_default: default_id.as_deref() == Some(id.as_str()),
            id,
            name,
        });
    }
    devices.sort_by(|left, right| {
        right
            .is_default
            .cmp(&left.is_default)
            .then(left.name.cmp(&right.name))
    });
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(sample_rate: u32, channels: u16, bits: u16, valid_bits: u16) -> Decoded {
        Decoded {
            sample_rate,
            channels,
            bits,
            valid_bits,
            pcm: Vec::new(),
        }
    }

    #[test]
    fn exact_format_requires_int_and_matching_depth() {
        let format = WaveFormat::new(32, 24, &SampleType::Int, 96_000, 2, None);
        assert!(matches_exactly(&format, &decoded(96_000, 2, 32, 24)));

        let wrong_rate = decoded(48_000, 2, 32, 24);
        assert!(!matches_exactly(&format, &wrong_rate));

        let float = WaveFormat::new(32, 24, &SampleType::Float, 96_000, 2, None);
        assert!(!matches_exactly(&float, &decoded(96_000, 2, 32, 24)));
    }
}
