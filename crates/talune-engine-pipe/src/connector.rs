use std::future::Future;
use std::io;

use tokio::io::{AsyncRead, AsyncWrite};

pub trait Connector: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn connect(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send;
}
