pub mod fetch;
pub mod http;
pub mod reader;

pub use fetch::FetchError;
pub use http::client;
pub use reader::SegmentReader;
