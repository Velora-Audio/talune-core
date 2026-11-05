use std::sync::Arc;
use std::time::{Duration, Instant};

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

    fn dispatch(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<Value, talune_engine_dispatch::ProtocolError> {
        self.runtime
            .block_on(self.dispatcher.dispatch(method, params))
    }

    fn poll(&self, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "estado não convergiu em 5 s"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn probe_params(method: &str) -> Value {
    match method {
        methods::SEEK => json!({"seconds": 0.0}),
        methods::VOLUME_SET => json!({"volume": 0.5}),
        methods::EXCLUSIVE_SET => json!({"enabled": false}),
        methods::DEVICE_SELECT => json!({}),
        methods::PLAY => json!({"tracks": [1]}),
        methods::QUEUE_SET => json!({"tracks": [1], "index": 0}),
        _ => Value::Null,
    }
}

#[test]
fn status_matches_player_snapshot_field_by_field() {
    let harness = Harness::stopped();
    let expected = serde_json::to_value(harness.player.snapshot()).unwrap();
    let status = harness.dispatch(methods::STATUS, &Value::Null).unwrap();
    assert_eq!(status, expected);
    assert_eq!(status.get("status"), Some(&json!("Stopped")));
    assert_eq!(status.get("volume"), Some(&json!(1.0)));
}

#[test]
fn queue_get_empty_deserializes_into_contract_type() {
    let harness = Harness::stopped();
    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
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
    assert_eq!(
        snapshot.status,
        harness.dispatch(methods::STATUS, &Value::Null).unwrap()
    );
    assert_eq!(
        snapshot.queue,
        harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap()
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
        let result = harness.dispatch(method, &probe_params(method));
        match result {
            Ok(_) => supported.push(*method),
            Err(error) => assert_eq!(
                error.code,
                error_codes::UNSUPPORTED_METHOD,
                "método {method} fora do suporte deve responder unsupported_method"
            ),
        }
    }
    assert_eq!(
        supported,
        vec![
            methods::STATUS,
            methods::PLAY,
            methods::PAUSE,
            methods::RESUME,
            methods::STOP,
            methods::SEEK,
            methods::NEXT,
            methods::PREVIOUS,
            methods::QUEUE_GET,
            methods::QUEUE_SET,
            methods::DEVICE_SELECT,
            methods::EXCLUSIVE_SET,
            methods::VOLUME_SET,
        ]
    );
}

#[test]
fn ping_is_not_dispatched() {
    let harness = Harness::stopped();
    let error = harness.dispatch(methods::PING, &Value::Null).unwrap_err();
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
        let error = harness.dispatch(method, &Value::Null).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
    }
}

#[test]
fn unknown_method_reports_unsupported() {
    let harness = Harness::stopped();
    let error = harness.dispatch("settings.get", &Value::Null).unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
}

#[test]
fn transport_controls_answer_empty_result() {
    let harness = Harness::stopped();
    for method in [
        methods::PAUSE,
        methods::RESUME,
        methods::STOP,
        methods::NEXT,
        methods::PREVIOUS,
    ] {
        assert_eq!(
            harness.dispatch(method, &Value::Null).unwrap(),
            json!({}),
            "método {method}"
        );
    }
}

#[test]
fn seek_validates_and_clamps() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(methods::SEEK, &json!({"seconds": 12.5}))
            .unwrap(),
        json!({})
    );
    assert_eq!(
        harness
            .dispatch(methods::SEEK, &json!({"seconds": -3.0}))
            .unwrap(),
        json!({})
    );
    let missing = harness.dispatch(methods::SEEK, &Value::Null).unwrap_err();
    assert_eq!(missing.code, error_codes::INVALID_REQUEST);
    let wrong_type = harness
        .dispatch(methods::SEEK, &json!({"seconds": "30"}))
        .unwrap_err();
    assert_eq!(wrong_type.code, error_codes::INVALID_REQUEST);
}

#[test]
fn volume_set_updates_snapshot() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(methods::VOLUME_SET, &json!({"volume": 0.25}))
            .unwrap(),
        json!({})
    );
    harness.poll(|| {
        harness
            .dispatch(methods::STATUS, &Value::Null)
            .unwrap()
            .get("volume")
            == Some(&json!(0.25))
    });
    let missing = harness
        .dispatch(methods::VOLUME_SET, &json!({"force": true}))
        .unwrap_err();
    assert_eq!(missing.code, error_codes::INVALID_REQUEST);
}

#[test]
fn exclusive_set_requires_flag() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(methods::EXCLUSIVE_SET, &json!({"enabled": true}))
            .unwrap(),
        json!({})
    );
    let missing = harness
        .dispatch(methods::EXCLUSIVE_SET, &json!({}))
        .unwrap_err();
    assert_eq!(missing.code, error_codes::INVALID_REQUEST);
}

#[test]
fn device_select_accepts_and_clears() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(methods::DEVICE_SELECT, &json!({"device": "saida-1"}))
            .unwrap(),
        json!({})
    );
    assert_eq!(
        harness
            .dispatch(methods::DEVICE_SELECT, &json!({}))
            .unwrap(),
        json!({})
    );
    assert_eq!(
        harness
            .dispatch(methods::DEVICE_SELECT, &Value::Null)
            .unwrap(),
        json!({})
    );
}

#[test]
fn play_rejects_empty_queue() {
    let harness = Harness::stopped();
    for params in [Value::Null, json!({}), json!({"tracks": []})] {
        let error = harness.dispatch(methods::PLAY, &params).unwrap_err();
        assert_eq!(error.code, error_codes::QUEUE_EMPTY);
    }
}

#[test]
fn play_sets_queue_tracks() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(
                methods::PLAY,
                &json!({"tracks": [11, 22, 33], "quality": "LOSSLESS"})
            )
            .unwrap(),
        json!({})
    );
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([11, 22, 33]))
    });
}

#[test]
fn play_discards_non_integer_tracks() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(methods::PLAY, &json!({"tracks": [5, "x", 6.5, 7]}))
            .unwrap(),
        json!({})
    );
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([5, 7]))
    });
}

#[test]
fn queue_set_roundtrips_through_queue_get() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(
                methods::QUEUE_SET,
                &json!({
                    "tracks": [41, 42, 43],
                    "index": 1,
                    "source": {"kind": "album", "title": "t"},
                })
            )
            .unwrap(),
        json!({})
    );
    harness.poll(|| {
        let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
        queue.get("tracks") == Some(&json!([41, 42, 43])) && queue.get("index") == Some(&json!(1))
    });
    let snapshot: QueueSnapshot =
        serde_json::from_value(harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap())
            .unwrap();
    assert_eq!(snapshot.index, 1);
}
