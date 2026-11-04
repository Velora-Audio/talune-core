use std::sync::{Arc, Mutex};

use serde_json::Value;
use talune_player::Player;
use talune_protocol::{error_codes, methods};

pub use talune_protocol::ProtocolError;

mod queue;
use queue::QueueState;

pub struct Snapshot {
    pub status: Value,
    pub queue: Value,
}

pub struct Dispatcher {
    player: Arc<Player>,
    queue: Mutex<QueueState>,
}

impl Dispatcher {
    pub fn new(player: Arc<Player>) -> Self {
        Self {
            player,
            queue: Mutex::new(QueueState::default()),
        }
    }

    pub fn capabilities(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            status: self.status_value(),
            queue: self.queue_value(),
        }
    }

    pub async fn dispatch(&self, method: &str, _params: &Value) -> Result<Value, ProtocolError> {
        match method {
            methods::STATUS => Ok(self.status_value()),
            methods::QUEUE_GET => Ok(self.queue_value()),
            other => Err(ProtocolError::new(
                error_codes::UNSUPPORTED_METHOD,
                format!("método não suportado: {other}"),
            )),
        }
    }

    fn status_value(&self) -> Value {
        serde_json::to_value(self.player.snapshot()).unwrap_or(Value::Null)
    }

    fn queue_value(&self) -> Value {
        let view = self.player.queue();
        let state = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        serde_json::to_value(state.snapshot(view.tracks, view.index, view.source))
            .unwrap_or(Value::Null)
    }
}
