pub mod client;
pub mod connector;
pub mod error;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
#[cfg(windows)]
mod pipe;
pub mod session;
pub mod supervisor;
pub mod wire;

pub use client::{
    channel, Client, ClientCommand, ClientEvent, ClientHandle, DegradeReason, RejectReason,
    SessionMode, Sink, Timing,
};
pub use connector::Connector;
pub use error::Error;
#[cfg(windows)]
pub use pipe::{
    PIPE_PREFIX, PipeConnector, current_user_sid, pipe_name_for_sid, user_pipe_name,
};
pub use session::{
    CLIENT_CAPABILITIES, Capability, Negotiated, Opened, SessionId, Shutdown, Snapshot,
    SnapshotReason, SubscribeOutcome, Subscription,
};
pub use supervisor::{ProcessState, Supervisor, kill_spawned, plan, poll_spawned, try_start};
pub use wire::{FrameReader, write_message};
