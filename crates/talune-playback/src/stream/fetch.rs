#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    Network(String),
    Expired,
    RateLimited(Option<u64>),
    Status(u16),
    TooLarge(u64),
    Cancelled,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Network(message) => write!(formatter, "rede: {message}"),
            FetchError::Expired => formatter.write_str("url expirada"),
            FetchError::RateLimited(seconds) => match seconds {
                Some(seconds) => write!(formatter, "rate limited: {seconds}s"),
                None => formatter.write_str("rate limited"),
            },
            FetchError::Status(status) => write!(formatter, "status {status}"),
            FetchError::TooLarge(bytes) => write!(formatter, "segmento grande demais: {bytes}"),
            FetchError::Cancelled => formatter.write_str("cancelado"),
        }
    }
}

impl std::error::Error for FetchError {}
