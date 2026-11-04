use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid session id")]
    InvalidSessionId,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
