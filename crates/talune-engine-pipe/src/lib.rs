pub mod client;
pub mod connector;
pub mod error;
pub mod exit;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
#[cfg(windows)]
mod pipe;
pub mod session;
pub mod supervisor;
#[cfg(unix)]
mod unix;
pub mod wire;

pub use client::{
    channel, Client, ClientCommand, ClientEvent, ClientHandle, DegradeReason, RejectReason,
    SessionMode, Sink, Timing,
};
pub use connector::Connector;
pub use error::Error;
pub use exit::stop_and_shutdown;
#[cfg(windows)]
pub use pipe::{current_user_sid, pipe_name_for_sid, user_pipe_name, PipeConnector, PIPE_PREFIX};
pub use session::{
    Capability, Negotiated, Opened, SessionId, Shutdown, Snapshot, SnapshotReason,
    SubscribeOutcome, Subscription, CLIENT_CAPABILITIES,
};
pub use supervisor::{kill_spawned, plan, poll_spawned, try_start, ProcessState, Supervisor};
#[cfg(unix)]
pub use unix::{socket_path_for, user_socket_path, UnixConnector, SOCKET_PREFIX};
pub use wire::{write_message, FrameReader};
