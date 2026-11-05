use crate::audio::AudioFormat;
use std::fmt;
use talune_protocol::payloads::{DeviceInfo, NegotiatedFormat};
use talune_protocol::{error_codes, output_modes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Exclusive,
    Shared,
}

impl OutputMode {
    pub fn as_str(self) -> &'static str {
        match self {
            OutputMode::Exclusive => output_modes::EXCLUSIVE,
            OutputMode::Shared => output_modes::SHARED,
        }
    }

    pub fn from_exclusive(exclusive: bool) -> Self {
        if exclusive {
            OutputMode::Exclusive
        } else {
            OutputMode::Shared
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputError {
    Disconnected(String),
    Busy(String),
    NotFound(String),
    FormatUnsupported(String),
    Other(String),
}

impl OutputError {
    pub fn code(&self) -> &'static str {
        match self {
            OutputError::Disconnected(_) => error_codes::DEVICE_DISCONNECTED,
            OutputError::Busy(_) => error_codes::DEVICE_BUSY,
            OutputError::NotFound(_) => error_codes::DEVICE_NOT_FOUND,
            OutputError::FormatUnsupported(_) => error_codes::FORMAT_UNSUPPORTED,
            OutputError::Other(_) => error_codes::PLAYBACK_FAILED,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            OutputError::Disconnected(message)
            | OutputError::Busy(message)
            | OutputError::NotFound(message)
            | OutputError::FormatUnsupported(message)
            | OutputError::Other(message) => message,
        }
    }
}

impl fmt::Display for OutputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for OutputError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    pub code: &'static str,
    pub message: String,
}

pub trait Output {
    fn format(&self) -> AudioFormat;
    fn mode(&self) -> OutputMode;
    fn bit_perfect(&self) -> bool;
    fn negotiated_format(&self) -> Option<NegotiatedFormat> {
        None
    }
    fn device_id(&self) -> Option<String>;
    fn device_name(&self) -> Option<String>;
    fn fallback(&self) -> Option<Fallback>;
    fn write(&mut self, pcm: &[u8]) -> Result<usize, OutputError>;
    fn flush(&mut self) -> Result<(), OutputError>;
    fn played_frames(&self) -> u64;
    fn pause(&mut self) -> Result<(), OutputError>;
    fn resume(&mut self) -> Result<(), OutputError>;
    fn drain(&mut self);
}

pub trait OutputFactory: Send + 'static {
    fn open(
        &mut self,
        format: AudioFormat,
        device: Option<&str>,
        mode: OutputMode,
    ) -> Result<Box<dyn Output>, OutputError>;

    fn devices(&self) -> Result<Vec<DeviceInfo>, OutputError>;
}
