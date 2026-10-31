pub mod decode;
pub mod fetch;
pub mod file;
pub mod http;
pub mod mp4;
pub mod reader;
pub mod source;

pub use decode::{decode_reader, spawn_decoder, PcmDecoder, PcmRing};
pub use fetch::FetchError;
pub use file::FileSource;
pub use http::client;
pub use reader::SegmentReader;
pub use source::{StreamSource, StreamUnsupported};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamMode {
    #[default]
    Buffered,
    Streaming,
}
