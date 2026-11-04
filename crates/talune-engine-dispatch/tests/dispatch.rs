use std::sync::Arc;

use serde_json::{json, Value};
use talune_engine_dispatch::Dispatcher;
use talune_player::{
    AudioFormat, LoadFuture, Output, OutputError, OutputFactory, OutputMode, Player, Resolver,
};
use talune_protocol::{error_codes, methods, payloads::DeviceInfo, payloads::QueueSnapshot};
use tokio::runtime::Runtime;

struct StubFactory;

impl OutputFactory for StubFactory {
    fn open(
        &mut self,
        _format: AudioFormat,
        _device: Option<&str>,
        _mode: OutputMode,
    ) -> Result<Box<dyn Output>, OutputError> {
        Err(OutputError::Other("sem saída".to_string()))
    }

    fn devices(&self) -> Result<Vec<DeviceInfo>, OutputError> {
        Ok(Vec::new())
    }
}

struct StubResolver;

impl Resolver for StubResolver {
    fn load(&self, _track_id: i64, _quality: &str) -> LoadFuture {
        Box::pin(async { Err(anyhow::anyhow!("sem faixa")) })
    }
}

struct Harness {
    runtime: Runtime,
    player: Arc<Player>,
    dispatcher: Dispatcher,
}

impl Harness {
    fn stopped() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let player = Arc::new(
            Player::new(
                Box::new(StubFactory),
                Arc::new(StubResolver),
                runtime.handle().clone(),
            )
            .unwrap(),
        );
        let dispatcher = Dispatcher::new(player.clone());
        Self {
            runtime,
            player,
            dispatcher,
        }
    }

    fn dispatch(&self, method: &str) -> Result<Value, talune_engine_dispatch::ProtocolError> {
        self.runtime
            .block_on(self.dispatcher.dispatch(method, &Value::Null))
    }
}

#[test]
fn status_matches_player_snapshot_field_by_field() {
    let harness = Harness::stopped();
    let expected = serde_json::to_value(harness.player.snapshot()).unwrap();
    let status = harness.dispatch(methods::STATUS).unwrap();
    assert_eq!(status, expected);
    assert_eq!(status.get("status"), Some(&json!("Stopped")));
    assert_eq!(status.get("volume"), Some(&json!(1.0)));
}

#[test]
fn queue_get_empty_deserializes_into_contract_type() {
    let harness = Harness::stopped();
    let queue = harness.dispatch(methods::QUEUE_GET).unwrap();
    assert_eq!(queue.get("tracks"), Some(&json!([])));
    assert_eq!(queue.get("index"), Some(&json!(0)));
    let snapshot: QueueSnapshot = serde_json::from_value(queue).unwrap();
    assert!(snapshot.tracks.is_empty());
    assert_eq!(snapshot.index, 0);
}

#[test]
fn snapshot_reuses_status_and_queue_get() {
    let harness = Harness::stopped();
    let snapshot = harness.dispatcher.snapshot();
    assert_eq!(snapshot.status, harness.dispatch(methods::STATUS).unwrap());
    assert_eq!(
        snapshot.queue,
        harness.dispatch(methods::QUEUE_GET).unwrap()
    );
}

#[test]
fn capabilities_start_empty() {
    let harness = Harness::stopped();
    assert!(harness.dispatcher.capabilities().is_empty());
}

#[test]
fn every_wire_method_is_classified() {
    let harness = Harness::stopped();
    let mut supported = Vec::new();
    for method in methods::ALL {
        let result = harness.dispatch(method);
        match result {
            Ok(_) => supported.push(*method),
            Err(error) => assert_eq!(
                error.code,
                error_codes::UNSUPPORTED_METHOD,
                "método {method} fora do suporte deve responder unsupported_method"
            ),
        }
    }
    assert_eq!(supported, vec![methods::STATUS, methods::QUEUE_GET]);
}

#[test]
fn ping_is_not_dispatched() {
    let harness = Harness::stopped();
    let error = harness.dispatch(methods::PING).unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
}

#[test]
fn session_methods_are_not_dispatched() {
    let harness = Harness::stopped();
    for method in [
        "session.open",
        "session.subscribe",
        "session.resync",
        "session.close",
        "session.shutdown",
    ] {
        let error = harness.dispatch(method).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
    }
}

#[test]
fn unknown_method_reports_unsupported() {
    let harness = Harness::stopped();
    let error = harness.dispatch("settings.get").unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
}
