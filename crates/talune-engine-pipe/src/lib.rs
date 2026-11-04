pub mod connector;
pub mod error;
#[cfg(windows)]
mod pipe;
pub mod supervisor;
pub mod wire;

pub use connector::Connector;
pub use error::Error;
#[cfg(windows)]
pub use pipe::{
    PIPE_PREFIX, PipeConnector, current_user_sid, pipe_name_for_sid, user_pipe_name,
};
pub use supervisor::{ProcessState, Supervisor, kill_spawned, plan, poll_spawned, try_start};
pub use wire::{FrameReader, write_message};
