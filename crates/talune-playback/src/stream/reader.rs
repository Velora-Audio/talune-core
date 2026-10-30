use crate::stream::fetch::FetchError;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use symphonia::core::io::MediaSource;
use tokio::sync::mpsc;

pub struct SegmentReader {
    current: Vec<u8>,
    position: usize,
    rx: mpsc::Receiver<Result<Vec<u8>, FetchError>>,
    cancel: Arc<AtomicBool>,
    error_slot: Option<Arc<Mutex<Option<FetchError>>>>,
    closed: bool,
}

impl SegmentReader {
    pub fn new(
        init: Vec<u8>,
        rx: mpsc::Receiver<Result<Vec<u8>, FetchError>>,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            current: init,
            position: 0,
            rx,
            cancel,
            error_slot: None,
            closed: false,
        }
    }

    pub fn with_error_slot(mut self, slot: Arc<Mutex<Option<FetchError>>>) -> Self {
        self.error_slot = Some(slot);
        self
    }
}

impl Read for SegmentReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "cancelado",
                ));
            }
            if self.position < self.current.len() {
                let length = (self.current.len() - self.position).min(buf.len());
                buf[..length].copy_from_slice(&self.current[self.position..self.position + length]);
                self.position += length;
                return Ok(length);
            }
            if self.closed {
                return Ok(0);
            }
            match self.rx.try_recv() {
                Ok(Ok(bytes)) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    self.current = bytes;
                    self.position = 0;
                }
                Ok(Err(error)) => {
                    if let Some(slot) = &self.error_slot {
                        if let Ok(mut slot) = slot.lock() {
                            *slot = Some(error.clone());
                        }
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        error.to_string(),
                    ));
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.closed = true;
                    return Ok(0);
                }
            }
        }
    }
}

impl Seek for SegmentReader {
    fn seek(&mut self, _position: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "stream não é seekable",
        ))
    }
}

impl MediaSource for SegmentReader {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}
