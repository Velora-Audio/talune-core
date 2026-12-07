use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use talune_api::{Auth, BrowserOpener, Catalog, Config, LastFmClient, LastFmTransport, V1Client};
use talune_engine_dispatch::{CollectionCovers, Dispatcher, ScrobbleService};
use talune_player::{
    AudioFormat, LoadFuture, Output, OutputError, OutputFactory, OutputMode, Player, Resolver,
};
use talune_protocol::{
    capabilities, cover_settings, error_codes, events, methods, payloads::DeviceInfo,
    payloads::QueueSnapshot, payloads::QueueUnshuffleResult,
};
use tokio::runtime::Runtime;

struct MemoryStore {
    values: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl MemoryStore {
    fn new() -> Self {
        Self {
            values: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl talune_api::SecretStore for MemoryStore {
    fn load(&self, account: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(account)
            .cloned())
    }

    fn save(&self, account: &str, value: &str) -> anyhow::Result<()> {
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(account.to_string(), value.to_string());
        Ok(())
    }

    fn clear(&self, account: &str) -> anyhow::Result<()> {
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(account);
        Ok(())
    }
}

fn test_config(secret: Option<String>) -> Config {
    Config {
        client_id: "test-client".to_string(),
        client_secret: secret,
        redirect_uri: "https://localhost/callback".to_string(),
        scopes: "r_usr".to_string(),
        country: "BR".to_string(),
        client_unique_key: None,
    }
}

fn dispatcher_with_catalog(secret: Option<String>) -> Harness {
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
    let auth = Auth::new(
        test_config(secret),
        Arc::new(MemoryStore::new()) as Arc<dyn talune_api::SecretStore>,
    );
    let dispatcher = Dispatcher::new(player.clone()).with_catalog(Catalog::new(auth));
    Harness {
        runtime,
        player,
        dispatcher,
    }
}

fn dispatcher_with_api() -> Harness {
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
    let dispatcher =
        Dispatcher::new(player.clone()).with_api(V1Client::new(String::new(), "BR"), "test-user");
    Harness {
        runtime,
        player,
        dispatcher,
    }
}

fn temp_library_path(tag: &str) -> std::path::PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    // Prefixo `library-` como em produção: cada teste ganha um irmão
    // `recent-plays-*.json` único (sem isso todos dividiriam um só arquivo).
    std::env::temp_dir().join(format!(
        "library-dispatch-test-{}-{}-{}.sqlite",
        std::process::id(),
        id,
        tag
    ))
}

fn dispatcher_with_library(path: std::path::PathBuf) -> Harness {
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
    let dispatcher = Dispatcher::new(player.clone()).with_library(path);
    Harness {
        runtime,
        player,
        dispatcher,
    }
}

fn dispatcher_with_login() -> Harness {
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
    let auth = Auth::new(
        test_config(None),
        Arc::new(MemoryStore::new()) as Arc<dyn talune_api::SecretStore>,
    );
    let dispatcher = Dispatcher::new(player.clone())
        .with_login(talune_api::LoginManager::new(auth))
        .with_country("BR");
    Harness {
        runtime,
        player,
        dispatcher,
    }
}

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
        Ok(vec![
            DeviceInfo {
                id: "saida-1".to_string(),
                name: "Saída 1".to_string(),
                is_default: true,
            },
            DeviceInfo {
                id: "saida-2".to_string(),
                name: "Saída 2".to_string(),
                is_default: false,
            },
        ])
    }
}

struct FailingFactory(OutputError);

impl OutputFactory for FailingFactory {
    fn open(
        &mut self,
        _format: AudioFormat,
        _device: Option<&str>,
        _mode: OutputMode,
    ) -> Result<Box<dyn Output>, OutputError> {
        Err(self.0.clone())
    }

    fn devices(&self) -> Result<Vec<DeviceInfo>, OutputError> {
        Err(self.0.clone())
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
        Self::with_factory(Box::new(StubFactory))
    }

    fn with_factory(factory: Box<dyn OutputFactory>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let player = Arc::new(
            Player::new(factory, Arc::new(StubResolver), runtime.handle().clone()).unwrap(),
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
        methods::MUTE_SET => json!({"muted": true}),
        methods::REPEAT_SET => json!({"mode": "Off"}),
        methods::EXCLUSIVE_SET => json!({"enabled": false}),
        methods::DEVICE_SELECT => json!({}),
        methods::PLAY => json!({"tracks": [1]}),
        methods::QUEUE_SET => json!({"tracks": [1], "index": 0}),
        methods::QUEUE_SHUFFLE => json!({"seed": 3}),
        methods::QUEUE_UNSHUFFLE => json!({}),
        methods::QUEUE_SKIP_OCCURRENCE => json!({}),
        methods::QUEUE_RESTORE => json!({}),
        methods::QUEUE_BLOCK_ARTIST => json!({"artist_id": "a-1"}),
        methods::QUEUE_UNBLOCK_ARTIST => json!({"artist_id": "a-1"}),
        methods::CROSSFADE_SET => json!({"ms": 0}),
        methods::CROSSFADE_GET => json!({}),
        methods::CATALOG_ALBUM_REVIEW => json!({"id": "1"}),
        methods::CATALOG_ARTIST_BIO => json!({"id": "1"}),
        methods::QUALITY_SET => json!({"quality": "LOSSLESS"}),
        methods::CATALOG_HOME => json!({}),
        methods::CATALOG_ARTIST => json!({"id": "1"}),
        methods::CATALOG_ALBUM => json!({"id": "2"}),
        methods::CATALOG_PLAYLIST => json!({"id": "p-1"}),
        methods::CATALOG_MORE => json!({"cursor": "cur-1"}),
        methods::SEARCH => json!({"query": "bob"}),
        methods::SUGGEST => json!({"query": "bob"}),
        methods::TRACK => json!({"id": 1}),
        methods::LYRICS => json!({"track_id": 1}),
        methods::LIBRARY_QUERY => json!({"kind": "albums"}),
        methods::LIBRARY_STATS => json!({}),
        methods::LIBRARY_SYNC => json!({}),
        methods::AUTH_STATUS => json!({}),
        methods::AUTH_LOGIN => json!({}),
        methods::AUTH_COMPLETE => json!({"login_id": "x", "callback_url": "https://localhost/cb"}),
        methods::AUTH_LOGOUT => json!({}),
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
            Err(error) => {
                // queue.restore é roteado; sem stash, responde queue_empty.
                if *method == methods::QUEUE_RESTORE && error.code == error_codes::QUEUE_EMPTY {
                    supported.push(*method);
                    continue;
                }
                assert_eq!(
                    error.code,
                    error_codes::UNSUPPORTED_METHOD,
                    "método {method} fora do suporte deve responder unsupported_method"
                );
            }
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
            methods::QUEUE_SHUFFLE,
            methods::QUEUE_UNSHUFFLE,
            methods::QUEUE_SKIP_OCCURRENCE,
            methods::QUEUE_RESTORE,
            methods::QUEUE_BLOCK_ARTIST,
            methods::QUEUE_UNBLOCK_ARTIST,
            methods::DEVICES_LIST,
            methods::DEVICE_SELECT,
            methods::EXCLUSIVE_SET,
            methods::VOLUME_SET,
            methods::MUTE_SET,
            methods::CROSSFADE_SET,
            methods::CROSSFADE_GET,
            methods::REPEAT_SET,
            methods::QUALITY_SET,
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
fn crossfade_set_clamps_and_get_returns_ms() {
    use talune_engine_dispatch::{CROSSFADE_GET, CROSSFADE_SET};

    let harness = Harness::stopped();
    assert_eq!(
        harness.dispatch(CROSSFADE_GET, &json!({})).unwrap(),
        json!({"ms": 0})
    );
    assert_eq!(
        harness
            .dispatch(CROSSFADE_SET, &json!({"ms": 2000}))
            .unwrap(),
        json!({})
    );
    assert_eq!(
        harness.dispatch(CROSSFADE_GET, &json!({})).unwrap(),
        json!({"ms": 2000})
    );
    assert_eq!(
        harness
            .dispatch(CROSSFADE_SET, &json!({"ms": 99_999}))
            .unwrap(),
        json!({})
    );
    assert_eq!(
        harness.dispatch(CROSSFADE_GET, &json!({})).unwrap(),
        json!({"ms": 12_000})
    );
    for params in [json!({}), json!({"ms": "2000"}), json!({"ms": -1})] {
        let error = harness.dispatch(CROSSFADE_SET, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    assert_eq!(
        harness.dispatch(CROSSFADE_GET, &json!({})).unwrap(),
        json!({"ms": 12_000})
    );
}

#[test]
fn repeat_set_updates_snapshot_and_rejects_an_unknown_mode() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch(methods::REPEAT_SET, &json!({"mode": "All"}))
            .unwrap(),
        json!({})
    );
    harness.poll(|| harness.player.snapshot().repeat == "All");
    assert_eq!(
        harness
            .dispatch(methods::REPEAT_SET, &json!({"mode": "All"}))
            .unwrap(),
        json!({})
    );
    assert_eq!(harness.player.snapshot().repeat, "All");
    for params in [
        json!({}),
        json!({"mode": "off"}),
        json!({"mode": 1}),
        json!({"repeat": "One"}),
    ] {
        let error = harness.dispatch(methods::REPEAT_SET, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
        assert_eq!(harness.player.snapshot().repeat, "All");
    }
    assert_eq!(
        harness
            .dispatch(methods::REPEAT_SET, &json!({"mode": "Off"}))
            .unwrap(),
        json!({})
    );
    harness.poll(|| harness.player.snapshot().repeat == "Off");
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
fn play_with_shuffle_keeps_every_explicit_track() {
    let harness = Harness::stopped();
    let tracks: Vec<i64> = (1..=150).collect();
    harness
        .dispatch(methods::PLAY, &json!({"tracks": tracks, "shuffle": true}))
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            .and_then(|tracks| tracks.as_array())
            .map(|tracks| tracks.len())
            == Some(150)
    });
    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    let mut played: Vec<i64> = serde_json::from_value(queue["tracks"].clone()).unwrap();
    played.sort_unstable();
    assert_eq!(played, tracks);
    assert_eq!(queue.get("shuffled"), Some(&json!(true)));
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

#[test]
fn queue_shuffle_keeps_the_same_order_for_the_same_seed() {
    let harness = Harness::stopped();
    let original = json!([1, 2, 3, 4, 5, 6]);
    harness
        .dispatch(
            methods::QUEUE_SET,
            &json!({"tracks": [1, 2, 3, 4, 5, 6], "index": 0}),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&original)
    });
    let first = harness
        .dispatch(methods::QUEUE_SHUFFLE, &json!({"seed": 42}))
        .unwrap();
    assert_eq!(first.get("seed"), Some(&json!(42)));
    assert_eq!(first.get("shuffled"), Some(&json!(true)));
    assert_eq!(first.get("index"), Some(&json!(0)));
    assert_eq!(
        first
            .get("tracks")
            .and_then(|tracks| tracks.as_array())
            .and_then(|tracks| tracks.first()),
        Some(&json!(1))
    );
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == first.get("tracks")
    });
    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    assert_eq!(queue.get("seed"), Some(&json!(42)));
    assert_eq!(queue.get("shuffled"), Some(&json!(true)));
    harness
        .dispatch(
            methods::QUEUE_SET,
            &json!({"tracks": [1, 2, 3, 4, 5, 6], "index": 0}),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&original)
    });
    let second = harness
        .dispatch(methods::QUEUE_SHUFFLE, &json!({"seed": 42}))
        .unwrap();
    assert_eq!(first, second);
}

#[test]
fn queue_shuffle_rejects_an_invalid_seed() {
    let harness = Harness::stopped();
    for params in [json!({"seed": -1}), json!({"seed": "42"})] {
        let error = harness
            .dispatch(methods::QUEUE_SHUFFLE, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST);
    }
}

#[test]
fn queue_unshuffle_restores_the_original_order_at_the_current_track() {
    let harness = Harness::stopped();
    let original = json!([1, 2, 3, 4, 5, 6]);
    harness
        .dispatch(
            methods::QUEUE_SET,
            &json!({"tracks": [1, 2, 3, 4, 5, 6], "index": 0}),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&original)
    });
    let shuffled = harness
        .dispatch(methods::QUEUE_SHUFFLE, &json!({"seed": 42}))
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == shuffled.get("tracks")
    });
    let order: Vec<i64> = serde_json::from_value(shuffled["tracks"].clone()).unwrap();
    let expected = [1, 2, 3, 4, 5, 6]
        .iter()
        .position(|track| *track == order[0])
        .unwrap();
    let result: QueueUnshuffleResult = serde_json::from_value(
        harness
            .dispatch(methods::QUEUE_UNSHUFFLE, &json!({}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result.tracks, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(result.index, expected);
    assert_eq!(result.seed, None);
    assert!(!result.shuffled);
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&original)
    });
    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    assert_eq!(queue.get("seed"), None);
    assert_eq!(queue.get("shuffled"), Some(&json!(false)));
    assert_eq!(queue.get("index"), Some(&json!(expected)));
}

#[test]
fn queue_unshuffle_preserves_source_without_params() {
    let harness = Harness::stopped();
    harness
        .dispatch(
            methods::QUEUE_SET,
            &json!({
                "tracks": [11, 22, 33],
                "index": 0,
                "source": {"kind": "album", "title": "t"},
            }),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([11, 22, 33]))
    });
    let shuffled = harness
        .dispatch(methods::QUEUE_SHUFFLE, &json!({"seed": 7, "pivot": 22}))
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == shuffled.get("tracks")
    });
    let result: QueueUnshuffleResult = serde_json::from_value(
        harness
            .dispatch(methods::QUEUE_UNSHUFFLE, &Value::Null)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result.tracks, vec![11, 22, 33]);
    assert_eq!(result.index, 1);
    assert!(result.source.is_some());
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([11, 22, 33]))
    });
}

#[test]
fn queue_unshuffle_keeps_the_current_track_mid_shuffle() {
    let harness = Harness::stopped();
    let original: Vec<i64> = (640..=649).collect();
    harness
        .dispatch(methods::QUEUE_SET, &json!({"tracks": original, "index": 4}))
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([640, 641, 642, 643, 644, 645, 646, 647, 648, 649]))
    });
    let shuffled = harness
        .dispatch(methods::QUEUE_SHUFFLE, &json!({"seed": 42}))
        .unwrap();
    let order: Vec<i64> = serde_json::from_value(shuffled["tracks"].clone()).unwrap();
    let at = order.iter().position(|track| *track == 644).unwrap();
    harness.player.set_queue(order.clone(), at, None);
    harness.poll(|| harness.player.queue().index == at);
    assert_eq!(harness.player.queue().tracks[at], 644);

    let result: QueueUnshuffleResult = serde_json::from_value(
        harness
            .dispatch(methods::QUEUE_UNSHUFFLE, &json!({}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result.tracks, original);
    assert_eq!(result.index, 4);
    assert_eq!(result.seed, None);
    assert!(!result.shuffled);

    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([640, 641, 642, 643, 644, 645, 646, 647, 648, 649]))
    });
    let view = harness.player.queue();
    assert_eq!(view.tracks, original);
    assert_eq!(view.index, 4);
    assert_eq!(view.tracks[view.index], 644);
    assert_eq!(view.tracks[view.index + 1], 645);
}

#[test]
fn queue_unshuffle_falls_back_to_zero_when_the_current_track_left() {
    let harness = Harness::stopped();
    harness
        .dispatch(
            methods::QUEUE_SET,
            &json!({"tracks": [1, 2, 3], "index": 0}),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([1, 2, 3]))
    });
    harness.player.set_queue(vec![7, 8, 9], 1, None);
    harness.poll(|| harness.player.queue().index == 1);
    let result: QueueUnshuffleResult = serde_json::from_value(
        harness
            .dispatch(methods::QUEUE_UNSHUFFLE, &Value::Null)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result.tracks, vec![1, 2, 3]);
    assert_eq!(result.index, 0);
}

#[test]
fn queue_unshuffle_empty_stays_empty() {
    let harness = Harness::stopped();
    for params in [Value::Null, json!({})] {
        let result: QueueUnshuffleResult =
            serde_json::from_value(harness.dispatch(methods::QUEUE_UNSHUFFLE, &params).unwrap())
                .unwrap();
        assert!(result.tracks.is_empty());
        assert_eq!(result.index, 0);
        assert_eq!(result.seed, None);
        assert!(!result.shuffled);
    }
}

#[test]
fn devices_list_returns_the_factory_devices() {
    let harness = Harness::stopped();
    let devices: Vec<DeviceInfo> = serde_json::from_value(
        harness
            .dispatch(methods::DEVICES_LIST, &Value::Null)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].id, "saida-1");
    assert!(devices[0].is_default);
    assert_eq!(devices[1].id, "saida-2");
    assert!(!devices[1].is_default);
}

#[test]
fn devices_list_maps_busy_to_a_retryable_error() {
    let harness = Harness::with_factory(Box::new(FailingFactory(OutputError::Busy(
        "ocupado".to_string(),
    ))));
    let error = harness
        .dispatch(methods::DEVICES_LIST, &Value::Null)
        .unwrap_err();
    assert_eq!(error.code, error_codes::DEVICE_BUSY);
    assert!(error.retryable);
}

#[test]
fn devices_list_maps_other_without_retry() {
    let harness = Harness::with_factory(Box::new(FailingFactory(OutputError::Other(
        "falha".to_string(),
    ))));
    let error = harness
        .dispatch(methods::DEVICES_LIST, &Value::Null)
        .unwrap_err();
    assert_eq!(error.code, error_codes::PLAYBACK_FAILED);
    assert!(!error.retryable);
}

#[test]
fn quality_set_accepts_known_tiers_and_rejects_unknown() {
    let harness = Harness::stopped();
    for quality in ["LOW", "HIGH", "LOSSLESS", "HI_RES_LOSSLESS", "HI_RES"] {
        assert_eq!(
            harness
                .dispatch(methods::QUALITY_SET, &json!({"quality": quality}))
                .unwrap(),
            json!({}),
            "tier {quality}"
        );
    }
    for params in [
        Value::Null,
        json!({}),
        json!({"quality": "MEGA_LOSSLESS"}),
        json!({"quality": 5}),
    ] {
        let error = harness.dispatch(methods::QUALITY_SET, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
}

#[test]
fn catalog_without_family_is_unsupported() {
    let harness = Harness::stopped();
    for (method, params) in [
        (methods::CATALOG_HOME, json!({})),
        (methods::CATALOG_ARTIST, json!({"id": "1"})),
        (methods::CATALOG_ALBUM, json!({"id": "2"})),
        (methods::CATALOG_PLAYLIST, json!({"id": "p-1"})),
        (methods::CATALOG_MORE, json!({"cursor": "cur-1"})),
        (methods::CATALOG_ALBUM_CREDITS, json!({"id": "1"})),
        // Nomes do wire 1.28 (viram methods::CATALOG_* no pin 1.28).
        ("catalog.albumReview", json!({"id": "1"})),
        ("catalog.artistBio", json!({"id": "1"})),
        (methods::CATALOG_EXPLORE, json!({})),
        (methods::CATALOG_VIDEO, json!({"id": "1"})),
        (methods::COLLECTION_FEED, json!({})),
    ] {
        let error = harness.dispatch(method, &params).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
    }
}

#[test]
fn capabilities_announce_catalog_and_conditional_guest() {
    let guest = dispatcher_with_catalog(Some("segredo".to_string()));
    let names = guest.dispatcher.capabilities();
    assert!(names.iter().any(|name| name == capabilities::CATALOG));
    assert!(names
        .iter()
        .any(|name| name == capabilities::CATALOG_BROWSE));
    assert!(names.iter().any(|name| name == capabilities::CATALOG_GUEST));

    let public = dispatcher_with_catalog(None);
    let names = public.dispatcher.capabilities();
    assert!(names.iter().any(|name| name == capabilities::CATALOG));
    assert!(names
        .iter()
        .any(|name| name == capabilities::CATALOG_BROWSE));
    assert!(!names.iter().any(|name| name == capabilities::CATALOG_GUEST));
}

#[test]
fn collection_mixes_requires_catalog_and_is_advertised_with_it() {
    let with_catalog = dispatcher_with_catalog(None);
    assert!(with_catalog
        .dispatcher
        .capabilities()
        .contains(&capabilities::COLLECTION_MIXES.to_string()));
    let without = Harness::stopped();
    assert!(!without
        .dispatcher
        .capabilities()
        .contains(&capabilities::COLLECTION_MIXES.to_string()));
    let error = without
        .dispatch(methods::COLLECTION_MIXES, &json!({}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
}

#[test]
fn collection_feed_requires_catalog_and_is_advertised_with_it() {
    let with_catalog = dispatcher_with_catalog(None);
    assert!(with_catalog
        .dispatcher
        .capabilities()
        .contains(&capabilities::COLLECTION_FEED.to_string()));
    let without = Harness::stopped();
    assert!(!without
        .dispatcher
        .capabilities()
        .contains(&capabilities::COLLECTION_FEED.to_string()));
    let error = without
        .dispatch(methods::COLLECTION_FEED, &json!({}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
}

#[test]
fn search_suggest_track_lyrics_without_family_are_unsupported() {
    let harness = Harness::stopped();
    for (method, params) in [
        (methods::SEARCH, json!({"query": "bob"})),
        (methods::SUGGEST, json!({"query": "bob"})),
        (methods::TRACK, json!({"id": 1})),
        (methods::LYRICS, json!({"track_id": 1})),
    ] {
        let error = harness.dispatch(method, &params).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
    }
}

#[test]
fn search_expects_client_minor_nine_without_payload_adaptation() {
    assert!(
        client_minor_supported() >= 9,
        "dispatch exige cliente minor >= 9 sem adaptacao de payload"
    );
}

fn client_minor_supported() -> u16 {
    std::env::var("TALUNE_PROTOCOL_MINOR")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(talune_protocol::PROTOCOL_MINOR)
}

#[test]
fn search_rejects_invalid_params_before_the_api() {
    let harness = dispatcher_with_api();
    for params in [
        json!({}),
        json!({"query": ""}),
        json!({"query": "bob", "limit": 0}),
        json!({"query": "bob", "scope": "future"}),
        json!({"query": "bob", "sort": "downloads"}),
    ] {
        let error = harness.dispatch(methods::SEARCH, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
}

#[test]
fn suggest_track_lyrics_reject_invalid_params_before_the_api() {
    let harness = dispatcher_with_api();
    for params in [
        json!({}),
        json!({"query": ""}),
        json!({"query": "bob", "limit": 0}),
    ] {
        let error = harness.dispatch(methods::SUGGEST, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    for params in [json!({}), json!({"id": "1"})] {
        let error = harness.dispatch(methods::TRACK, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    for params in [json!({}), json!({"track_id": "1"})] {
        let error = harness.dispatch(methods::LYRICS, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
}

#[test]
fn capabilities_announce_playback_and_lyrics_with_api() {
    let harness = dispatcher_with_api();
    let names = harness.dispatcher.capabilities();
    assert!(names.iter().any(|name| name == capabilities::PLAYBACK));
    assert!(names.iter().any(|name| name == capabilities::LYRICS));
}

#[test]
fn library_without_path_is_unsupported() {
    let harness = Harness::stopped();
    for (method, params) in [
        (methods::LIBRARY_QUERY, json!({"kind": "albums"})),
        (methods::LIBRARY_STATS, json!({})),
        (methods::LIBRARY_SYNC, json!({})),
    ] {
        let error = harness.dispatch(method, &params).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
    }
}

#[test]
fn library_query_stats_use_temp_sqlite_and_reject_invalid_params() {
    let path = temp_library_path("s8");
    let harness = dispatcher_with_library(path.clone());
    let names = harness.dispatcher.capabilities();
    assert!(names.iter().any(|name| name == capabilities::LIBRARY));

    let stats = harness
        .dispatch(methods::LIBRARY_STATS, &json!({}))
        .unwrap();
    assert_eq!(stats.get("tracks"), Some(&json!(0)));

    let result = harness
        .dispatch(methods::LIBRARY_QUERY, &json!({"kind": "albums"}))
        .unwrap();
    assert_eq!(result.get("total"), Some(&json!(0)));

    for params in [
        json!({}),
        json!({"kind": "future"}),
        json!({"kind": "albums", "limit": 0}),
        json!({"kind": "albums", "limit": 101}),
    ] {
        let error = harness
            .dispatch(methods::LIBRARY_QUERY, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn library_search_scope_uses_temp_sqlite_without_network() {
    let path = temp_library_path("s8search");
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
    let dispatcher = Dispatcher::new(player.clone())
        .with_api(V1Client::new(String::new(), "BR"), "test-user")
        .with_library(path.clone());
    let harness = Harness {
        runtime,
        player,
        dispatcher,
    };
    let result = harness
        .dispatch(
            methods::SEARCH,
            &json!({"query": "bob", "scope": "library"}),
        )
        .unwrap();
    assert!(result.get("tracks").is_some() || result.is_object());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn auth_without_family_is_unsupported() {
    let harness = Harness::stopped();
    for (method, params) in [
        (methods::AUTH_STATUS, json!({})),
        (methods::AUTH_LOGIN, json!({})),
        (
            methods::AUTH_COMPLETE,
            json!({"login_id": "x", "callback_url": "https://localhost/cb"}),
        ),
        (methods::AUTH_LOGOUT, json!({})),
    ] {
        let error = harness.dispatch(method, &params).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
    }
}

#[test]
fn auth_status_reports_logged_out_without_network() {
    let harness = dispatcher_with_login();
    let state: talune_protocol::payloads::AuthState =
        serde_json::from_value(harness.dispatch(methods::AUTH_STATUS, &json!({})).unwrap())
            .unwrap();
    assert!(!state.logged_in);
}

#[test]
fn auth_rejects_invalid_params_and_flow_before_the_core() {
    let harness = dispatcher_with_login();
    let error = harness
        .dispatch(methods::AUTH_LOGIN, &json!({"flow": "carrier_pigeon"}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_CAPABILITY);
    for params in [
        json!({"login_id": "login-1"}),
        json!({"login_id": "", "callback_url": "https://localhost/cb"}),
    ] {
        let error = harness
            .dispatch(methods::AUTH_COMPLETE, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
}

#[test]
fn capabilities_announce_auth_trio_with_login() {
    let harness = dispatcher_with_login();
    let names = harness.dispatcher.capabilities();
    assert!(names.iter().any(|name| name == capabilities::AUTH));
    assert!(names.iter().any(|name| name == capabilities::AUTH_DEVICE));
    assert!(names.iter().any(|name| name == capabilities::AUTH_EXTERNAL));
}

#[test]
fn full_dispatcher_supports_s6_s9_without_unsupported() {
    let path = temp_library_path("full");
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
    let auth = Auth::new(
        test_config(Some("segredo".to_string())),
        Arc::new(MemoryStore::new()) as Arc<dyn talune_api::SecretStore>,
    );
    let dispatcher = Dispatcher::new(player.clone())
        .with_catalog(Catalog::new(auth.clone()))
        .with_api(V1Client::new(String::new(), "BR"), "test-user")
        .with_library(path.clone())
        .with_login(talune_api::LoginManager::new(auth));
    let harness = Harness {
        runtime,
        player,
        dispatcher,
    };
    let supported: Vec<(&str, Value)> = vec![
        (methods::STATUS, Value::Null),
        (methods::PLAY, json!({"tracks": [1]})),
        (methods::PAUSE, Value::Null),
        (methods::RESUME, Value::Null),
        (methods::STOP, Value::Null),
        (methods::SEEK, json!({"seconds": 0.0})),
        (methods::NEXT, Value::Null),
        (methods::PREVIOUS, Value::Null),
        (methods::QUEUE_GET, Value::Null),
        (methods::QUEUE_SET, json!({"tracks": [1], "index": 0})),
        (methods::QUEUE_SHUFFLE, json!({"seed": 3})),
        (methods::QUEUE_UNSHUFFLE, json!({})),
        (methods::DEVICES_LIST, Value::Null),
        (methods::DEVICE_SELECT, json!({})),
        (methods::EXCLUSIVE_SET, json!({"enabled": false})),
        (methods::VOLUME_SET, json!({"volume": 0.5})),
        (methods::MUTE_SET, json!({"muted": true})),
        (methods::REPEAT_SET, json!({"mode": "Off"})),
        (methods::QUALITY_SET, json!({"quality": "LOSSLESS"})),
        (methods::CATALOG_HOME, json!({"limit": 101})),
        (methods::CATALOG_ARTIST, json!({"id": " "})),
        (methods::CATALOG_ALBUM, json!({"id": "1", "limit": 0})),
        (
            methods::CATALOG_PLAYLIST,
            json!({"id": "p-1", "limit": 101}),
        ),
        (methods::CATALOG_MORE, json!({"cursor": ""})),
        (methods::CATALOG_ALBUM_CREDITS, json!({"id": " "})),
        (methods::CATALOG_EXPLORE, json!({"limit": 101})),
        (methods::CATALOG_VIDEO, json!({"id": "1", "limit": 0})),
        (methods::SEARCH, json!({"query": ""})),
        (methods::SUGGEST, json!({"query": ""})),
        (methods::TRACK, json!({})),
        (methods::LYRICS, json!({})),
        (methods::LIBRARY_QUERY, json!({"kind": "albums"})),
        (methods::LIBRARY_STATS, json!({})),
        (methods::LIBRARY_SYNC, json!({})),
        (methods::AUTH_STATUS, json!({})),
        (methods::AUTH_LOGIN, json!({"flow": "carrier_pigeon"})),
        (
            methods::AUTH_COMPLETE,
            json!({"login_id": "", "callback_url": "https://localhost/cb"}),
        ),
        (methods::AUTH_LOGOUT, json!({})),
    ];
    assert_eq!(supported.len(), 38);
    for (method, params) in supported {
        match harness.dispatch(method, &params) {
            Ok(_) => {}
            Err(error) => assert_ne!(
                error.code,
                error_codes::UNSUPPORTED_METHOD,
                "método {method} não pode devolver unsupported_method"
            ),
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn mute_set_dispatches_and_returns_snapshot() {
    let harness = Harness::stopped();
    let res = harness
        .dispatch(methods::MUTE_SET, &json!({"muted": true}))
        .unwrap();
    assert_eq!(res.get("muted"), Some(&json!(true)));
    assert_eq!(harness.player.snapshot().muted, Some(true));

    let res2 = harness
        .dispatch(methods::MUTE_SET, &json!({"muted": false}))
        .unwrap();
    assert_eq!(res2.get("muted"), Some(&json!(false)));
    assert_eq!(harness.player.snapshot().muted, Some(false));
}

#[test]
fn play_with_index_and_bounds() {
    let harness = Harness::stopped();
    harness
        .dispatch(
            methods::PLAY,
            &json!({"tracks": [10, 20, 30, 40], "index": 3}),
        )
        .unwrap();
    harness.poll(|| harness.player.snapshot().index == 3);
    assert_eq!(harness.player.snapshot().index, 3);
    assert_eq!(harness.player.snapshot().track_id, Some(40));

    let err = harness
        .dispatch(methods::PLAY, &json!({"tracks": [10, 20], "index": 5}))
        .unwrap_err();
    assert_eq!(err.code, error_codes::INVALID_REQUEST);
}

#[test]
fn play_with_shuffle_reorders_ignores_index_and_unshuffle_restores() {
    let harness = Harness::stopped();
    let tracks: Vec<i64> = (1..=30).collect();
    harness
        .dispatch(
            methods::PLAY,
            &json!({"tracks": tracks, "shuffle": true, "index": 5}),
        )
        .unwrap();
    harness.poll(|| harness.player.snapshot().track_id.is_some());
    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    assert_eq!(queue.get("shuffled"), Some(&json!(true)));
    assert_eq!(queue.get("index"), Some(&json!(0)));
    let order: Vec<i64> = serde_json::from_value(queue["tracks"].clone()).unwrap();
    assert_ne!(order, tracks);
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, tracks);
    assert_eq!(harness.player.snapshot().track_id, Some(order[0]));

    let restored = harness
        .dispatch(methods::QUEUE_UNSHUFFLE, &Value::Null)
        .unwrap();
    assert_eq!(restored["tracks"], json!(tracks));
    let expected = tracks.iter().position(|track| *track == order[0]).unwrap();
    assert_eq!(restored["index"], json!(expected));

    harness
        .dispatch(
            methods::PLAY,
            &json!({"tracks": [1, 2, 3], "shuffle": false}),
        )
        .unwrap();
    let plain = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    assert_eq!(plain.get("shuffled"), Some(&json!(false)));
    assert_eq!(plain["tracks"], json!([1, 2, 3]));
}

#[test]
fn quality_requested_preference_persistence_and_play() {
    let path = temp_library_path("pref");
    let harness = dispatcher_with_library(path.clone());

    assert_eq!(
        harness.player.snapshot().quality_requested.as_deref(),
        Some("LOSSLESS")
    );

    harness
        .dispatch(methods::QUALITY_SET, &json!({"quality": "HI_RES_LOSSLESS"}))
        .unwrap();
    assert_eq!(
        harness.player.snapshot().quality_requested.as_deref(),
        Some("HI_RES_LOSSLESS")
    );

    harness
        .dispatch(methods::PLAY, &json!({"tracks": [100]}))
        .unwrap();
    assert_eq!(
        harness.player.snapshot().quality_requested.as_deref(),
        Some("HI_RES_LOSSLESS")
    );

    harness
        .dispatch(methods::PLAY, &json!({"tracks": [200], "quality": "LOW"}))
        .unwrap();
    assert_eq!(
        harness.player.snapshot().quality_requested.as_deref(),
        Some("HI_RES_LOSSLESS")
    );

    drop(harness);

    let reloaded = dispatcher_with_library(path.clone());
    assert_eq!(
        reloaded.player.snapshot().quality_requested.as_deref(),
        Some("HI_RES_LOSSLESS")
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn play_shuffle_replaces_a_queue_already_playing_another_track() {
    let harness = Harness::stopped();
    harness
        .dispatch(methods::PLAY, &json!({"tracks": [1, 2, 3]}))
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([1, 2, 3]))
    });
    assert_eq!(
        harness
            .dispatch(
                methods::PLAY,
                &json!({"tracks": [10, 20, 30, 40, 50], "shuffle": true})
            )
            .unwrap(),
        json!({})
    );
    harness.poll(|| {
        let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
        let mut tracks: Vec<i64> = queue
            .get("tracks")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        tracks.sort_unstable();
        tracks == vec![10, 20, 30, 40, 50] && queue.get("shuffled") == Some(&json!(true))
    });
}

struct CountingFetcher {
    calls: std::sync::atomic::AtomicUsize,
    urls: std::sync::Mutex<Vec<String>>,
}

impl talune_api::images::ImageFetcher for CountingFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> talune_api::images::FetchFuture<'a> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.urls.lock().unwrap().push(url.to_string());
        Box::pin(async {
            Ok(talune_api::images::FetchedImage {
                content_type: "image/jpeg".to_string(),
                bytes: b"synthetic-jpeg-bytes".to_vec(),
            })
        })
    }
}

fn harness_with_images(
    tag: &str,
    registry: Arc<talune_api::image_ticket::TicketRegistry>,
) -> (Harness, Arc<CountingFetcher>, std::path::PathBuf) {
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
    let fetcher = Arc::new(CountingFetcher {
        calls: std::sync::atomic::AtomicUsize::new(0),
        urls: std::sync::Mutex::new(Vec::new()),
    });
    let dir = std::env::temp_dir().join(format!(
        "talune-dispatch-images-{}-{}",
        std::process::id(),
        tag
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let service = talune_api::ImageService::with_parts(
        fetcher.clone(),
        registry,
        talune_api::images::ImageCache::new(dir.clone(), 1024 * 1024),
    );
    let dispatcher = Dispatcher::new(player.clone()).with_image_service(service);
    (
        Harness {
            runtime,
            player,
            dispatcher,
        },
        fetcher,
        dir,
    )
}

fn image_registry(ttl: Duration) -> Arc<talune_api::image_ticket::TicketRegistry> {
    Arc::new(talune_api::image_ticket::TicketRegistry::new(ttl, 16))
}

#[test]
fn image_get_is_unsupported_without_a_service() {
    let harness = Harness::stopped();
    let error = harness
        .dispatch(methods::IMAGE_GET, &json!({"image_id": "aa/bb"}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
    assert!(!harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::IMAGES.to_string()));
}

#[test]
fn image_get_serves_bytes_and_hits_the_cache_the_second_time() {
    let registry = image_registry(Duration::from_secs(600));
    let ticket = registry.issue("https://images.tidal.com/0/aa/bb?token=SYNTHETIC-TOKEN");
    let (harness, fetcher, dir) = harness_with_images("hit", registry);
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::IMAGES.to_string()));

    let params = json!({"image_id": ticket, "size": 320});
    let first = harness.dispatch(methods::IMAGE_GET, &params).unwrap();
    assert_eq!(first["mime"], "image/jpeg");
    let second = harness.dispatch(methods::IMAGE_GET, &params).unwrap();
    assert_eq!(first, second);
    assert_eq!(fetcher.calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let wire = serde_json::to_string(&first).unwrap();
    assert!(!wire.contains("SYNTHETIC") && !wire.contains("tidal"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn image_get_always_uses_the_max_size_and_ignores_the_requested_size() {
    let (harness, fetcher, dir) =
        harness_with_images("max-size", image_registry(Duration::from_secs(600)));
    for size in [Some(320), Some(640), Some(1280), None] {
        let params = match size {
            Some(size) => json!({"image_id": "aa/bb/cc", "size": size}),
            None => json!({"image_id": "aa/bb/cc"}),
        };
        harness.dispatch(methods::IMAGE_GET, &params).unwrap();
    }
    assert_eq!(fetcher.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        fetcher.urls.lock().unwrap().as_slice(),
        ["https://resources.tidal.com/images/aa/bb/cc/1280x1280.jpg"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn image_get_template_id_works_and_bad_params_are_invalid_requests() {
    let (harness, fetcher, dir) =
        harness_with_images("params", image_registry(Duration::from_secs(60)));
    let ok = harness
        .dispatch(
            methods::IMAGE_GET,
            &json!({"image_id": "aa/bb/cc", "size": 640}),
        )
        .unwrap();
    assert_eq!(ok["mime"], "image/jpeg");
    for params in [
        json!({}),
        json!({"image_id": ""}),
        json!({"image_id": "aa/bb", "size": 100}),
        json!({"image_id": "aa/bb", "size": "big"}),
        json!({"image_id": "https://images.tidal.com/0/aa?token=x"}),
        Value::Null,
    ] {
        let error = harness.dispatch(methods::IMAGE_GET, &params).unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    assert_eq!(fetcher.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn image_get_expired_or_unknown_ticket_is_a_typed_not_found() {
    let registry = image_registry(Duration::ZERO);
    let expired = registry.issue("https://images.tidal.com/0/aa/bb?token=SYNTHETIC-TOKEN");
    let (harness, fetcher, dir) = harness_with_images("expired", registry);
    for ticket in [expired.as_str(), "t:00112233445566778899aabbccddeeff"] {
        let error = harness
            .dispatch(methods::IMAGE_GET, &json!({"image_id": ticket}))
            .unwrap_err();
        assert_eq!(error.code, error_codes::NOT_FOUND);
        assert_eq!(error.details["reason"], "ticket_expired");
        let wire = serde_json::to_string(&error).unwrap();
        assert!(!wire.contains("SYNTHETIC") && !wire.contains("tidal"));
    }
    assert_eq!(fetcher.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

struct RecordingVideoFetcher {
    urls: std::sync::Mutex<Vec<String>>,
}

impl talune_api::images::ImageFetcher for RecordingVideoFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> talune_api::images::FetchFuture<'a> {
        self.urls.lock().unwrap().push(url.to_string());
        Box::pin(async {
            Ok(talune_api::images::FetchedImage {
                content_type: "video/mp4".to_string(),
                bytes: b"synthetic-mp4-bytes".to_vec(),
            })
        })
    }
}

fn harness_with_videos(
    tag: &str,
    with_settings: bool,
) -> (
    Harness,
    Arc<RecordingVideoFetcher>,
    std::path::PathBuf,
    std::path::PathBuf,
) {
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
    let fetcher = Arc::new(RecordingVideoFetcher {
        urls: std::sync::Mutex::new(Vec::new()),
    });
    let dir = std::env::temp_dir().join(format!(
        "talune-dispatch-videos-{}-{}",
        std::process::id(),
        tag
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let settings = dir.join("settings.sqlite");
    std::fs::create_dir_all(&dir).unwrap();
    let service = talune_api::VideoService::with_parts(
        fetcher.clone(),
        talune_api::VideoService::cache_at(dir.join("video"), 1024 * 1024),
    );
    let mut dispatcher = Dispatcher::new(player.clone()).with_video_service(service);
    if with_settings {
        dispatcher = dispatcher.with_settings(settings.clone());
    }
    (
        Harness {
            runtime,
            player,
            dispatcher,
        },
        fetcher,
        settings,
        dir,
    )
}

#[test]
fn video_get_and_settings_are_unsupported_without_their_services() {
    let harness = Harness::stopped();
    for (method, params) in [
        (methods::VIDEO_GET, json!({"video_id": "aa/bb"})),
        (methods::SETTINGS_GET, json!({"key": "cover.quality"})),
        (
            methods::SETTINGS_SET,
            json!({"key": "cover.animated", "value": false}),
        ),
        (methods::CACHE_STATS, json!({"scope": "covers"})),
        (methods::CACHE_PRUNE, json!({"scope": "covers"})),
        (methods::CACHE_CLEAR, json!({"scope": "covers"})),
    ] {
        let error = harness.dispatch(method, &params).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
    }
    let names = harness.dispatcher.capabilities();
    assert!(!names.contains(&capabilities::VIDEOS.to_string()));
    assert!(!names.contains(&capabilities::SETTINGS.to_string()));
    assert!(!names.contains(&capabilities::CACHE_COVERS.to_string()));
    let error = harness
        .dispatch(methods::CACHE_STATS, &json!({"scope": "radio"}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::INVALID_REQUEST);
}

#[test]
fn with_images_advertises_images_and_videos_and_with_settings_advertises_settings() {
    let dir = std::env::temp_dir().join(format!("talune-dispatch-caps-{}", std::process::id()));
    let harness = Harness::stopped();
    let dispatcher = harness.dispatcher.with_images(dir.clone());
    let names = dispatcher.capabilities();
    assert!(names.contains(&capabilities::IMAGES.to_string()));
    assert!(names.contains(&capabilities::VIDEOS.to_string()));
    assert!(!names.contains(&capabilities::SETTINGS.to_string()));
    assert!(!names.contains(&capabilities::CACHE_COVERS.to_string()));
    let names = dispatcher
        .with_settings(dir.join("s.sqlite"))
        .capabilities();
    assert!(names.contains(&capabilities::SETTINGS.to_string()));
    assert!(names.contains(&capabilities::CACHE_COVERS.to_string()));
    let _ = std::fs::remove_dir_all(dir);
}

fn harness_with_covers(tag: &str) -> (Harness, std::path::PathBuf) {
    let harness = Harness::stopped();
    let dir = std::env::temp_dir().join(format!(
        "talune-dispatch-covers-{}-{}",
        std::process::id(),
        tag
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("video")).unwrap();
    let dispatcher = harness
        .dispatcher
        .with_images(dir.clone())
        .with_settings(dir.join("settings.sqlite"));
    (
        Harness {
            dispatcher,
            ..harness
        },
        dir,
    )
}

#[test]
fn cover_cache_stats_reports_files_budget_and_time_window() {
    let (harness, dir) = harness_with_covers("stats");
    let empty = harness
        .dispatch(methods::CACHE_STATS, &json!({"scope": "covers"}))
        .unwrap();
    assert_eq!(
        empty,
        json!({
            "files": 0,
            "bytes": 0,
            "max_bytes": 1024 * 1024 * 1024,
            "oldest": null,
            "newest": null,
        })
    );

    std::fs::write(dir.join("aa.jpg"), b"12345").unwrap();
    std::fs::write(dir.join("video").join("bb.mp4"), b"1234567890").unwrap();
    let stats = harness
        .dispatch(methods::CACHE_STATS, &json!({"scope": "covers"}))
        .unwrap();
    assert_eq!(stats["files"], 2);
    assert_eq!(stats["bytes"], 15);
    assert_eq!(stats["max_bytes"], 1024 * 1024 * 1024);
    assert!(stats["oldest"].as_u64().is_some());
    assert!(stats["newest"].as_u64().is_some());
    let wire = serde_json::to_string(&stats).unwrap();
    assert!(!wire.contains("http") && !wire.contains("token"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cover_cache_budget_from_settings_is_the_effective_max_bytes() {
    let (harness, dir) = harness_with_covers("budget");
    assert_eq!(
        harness
            .dispatch(
                methods::SETTINGS_SET,
                &json!({"key": "cover.cache_budget_mb", "value": 256}),
            )
            .unwrap(),
        json!({"key": "cover.cache_budget_mb", "value": 256})
    );
    let stats = harness
        .dispatch(methods::CACHE_STATS, &json!({"scope": "covers"}))
        .unwrap();
    assert_eq!(stats["max_bytes"], 256 * 1024 * 1024);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cover_cache_prune_and_clear_remove_covers_and_report_counts() {
    let (harness, dir) = harness_with_covers("clear");
    std::fs::write(dir.join("aa.jpg"), b"12345").unwrap();
    std::fs::write(dir.join("video").join("bb.mp4"), b"1234567890").unwrap();

    let prune = harness
        .dispatch(methods::CACHE_PRUNE, &json!({"scope": "covers"}))
        .unwrap();
    assert_eq!(prune, json!({"removed": 0, "freed_bytes": 0}));

    let cleared = harness
        .dispatch(methods::CACHE_CLEAR, &json!({"scope": "covers"}))
        .unwrap();
    assert_eq!(cleared, json!({"removed": 2}));
    let stats = harness
        .dispatch(methods::CACHE_STATS, &json!({"scope": "covers"}))
        .unwrap();
    assert_eq!(stats["files"], 0);
    assert_eq!(stats["bytes"], 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cover_cache_rejects_unknown_scope_and_keeps_audio_unsupported() {
    let (harness, dir) = harness_with_covers("scope");
    for method in [
        methods::CACHE_STATS,
        methods::CACHE_PRUNE,
        methods::CACHE_CLEAR,
    ] {
        let error = harness
            .dispatch(method, &json!({"scope": "radio"}))
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{method}");
        for params in [json!({}), json!({"scope": "audio"}), Value::Null] {
            let error = harness.dispatch(method, &params).unwrap_err();
            assert_eq!(
                error.code,
                error_codes::UNSUPPORTED_METHOD,
                "{method} {params}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn settings_return_defaults_persist_and_validate() {
    let (harness, _fetcher, settings_path, dir) = harness_with_videos("settings", true);
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::SETTINGS.to_string()));

    let quality = harness
        .dispatch(methods::SETTINGS_GET, &json!({"key": "cover.quality"}))
        .unwrap();
    assert_eq!(quality, json!({"key": "cover.quality", "value": "maximum"}));
    let animated = harness
        .dispatch(methods::SETTINGS_GET, &json!({"key": "cover.animated"}))
        .unwrap();
    assert_eq!(animated, json!({"key": "cover.animated", "value": true}));
    let budget = harness
        .dispatch(
            methods::SETTINGS_GET,
            &json!({"key": "cover.cache_budget_mb"}),
        )
        .unwrap();
    assert_eq!(
        budget,
        json!({"key": "cover.cache_budget_mb", "value": 1024})
    );
    let scrobble = harness
        .dispatch(methods::SETTINGS_GET, &json!({"key": "scrobble.enabled"}))
        .unwrap();
    assert_eq!(scrobble, json!({"key": "scrobble.enabled", "value": false}));
    let set = harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "scrobble.enabled", "value": true}),
        )
        .unwrap();
    assert_eq!(set, json!({"key": "scrobble.enabled", "value": true}));

    for legacy in cover_settings::QUALITIES {
        let set = harness
            .dispatch(
                methods::SETTINGS_SET,
                &json!({"key": "cover.quality", "value": legacy}),
            )
            .unwrap();
        assert_eq!(set, json!({"key": "cover.quality", "value": "maximum"}));
    }
    let set = harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "cover.animated", "value": false}),
        )
        .unwrap();
    assert_eq!(set, json!({"key": "cover.animated", "value": false}));
    let set = harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "cover.cache_budget_mb", "value": 256}),
        )
        .unwrap();
    assert_eq!(set, json!({"key": "cover.cache_budget_mb", "value": 256}));

    for params in [
        json!({"key": "cover.quality", "value": "ultra"}),
        json!({"key": "cover.quality", "value": 640}),
        json!({"key": "cover.quality", "value": null}),
        json!({"key": "cover.quality", "value": "HIGH"}),
        json!({"key": "cover.animated", "value": "true"}),
        json!({"key": "cover.animated", "value": 1}),
        json!({"key": "cover.animated"}),
        json!({"key": "cover.cache_budget_mb", "value": 512}),
        json!({"key": "cover.cache_budget_mb", "value": 2048}),
        json!({"key": "cover.cache_budget_mb", "value": 0}),
        json!({"key": "cover.cache_budget_mb", "value": -1024}),
        json!({"key": "cover.cache_budget_mb", "value": "1024"}),
        json!({"key": "cover.cache_budget_mb", "value": null}),
        json!({"key": "cover.cache_budget_mb"}),
        json!({"key": "scrobble.enabled", "value": "true"}),
        json!({"key": "scrobble.enabled", "value": 1}),
        json!({"key": "scrobble.enabled"}),
        json!({"value": true}),
        Value::Null,
    ] {
        let error = harness
            .dispatch(methods::SETTINGS_SET, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    for params in [json!({}), json!({"key": 3}), Value::Null] {
        let error = harness
            .dispatch(methods::SETTINGS_GET, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    for key in ["theme", "quality.requested", "cover", ""] {
        let error = harness
            .dispatch(methods::SETTINGS_GET, &json!({"key": key}))
            .unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{key}");
        let error = harness
            .dispatch(methods::SETTINGS_SET, &json!({"key": key, "value": "x"}))
            .unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{key}");
    }

    let reloaded = Harness::stopped();
    let dispatcher = reloaded.dispatcher.with_settings(settings_path);
    let quality = reloaded
        .runtime
        .block_on(dispatcher.dispatch(methods::SETTINGS_GET, &json!({"key": "cover.quality"})))
        .unwrap();
    assert_eq!(quality["value"], "maximum");
    let animated = reloaded
        .runtime
        .block_on(dispatcher.dispatch(methods::SETTINGS_GET, &json!({"key": "cover.animated"})))
        .unwrap();
    assert_eq!(animated["value"], false);
    let budget = reloaded
        .runtime
        .block_on(dispatcher.dispatch(
            methods::SETTINGS_GET,
            &json!({"key": "cover.cache_budget_mb"}),
        ))
        .unwrap();
    assert_eq!(budget["value"], 256);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn video_get_always_uses_the_max_clip_size() {
    let (harness, fetcher, _settings, dir) = harness_with_videos("size", true);
    harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "cover.quality", "value": "economy"}),
        )
        .unwrap();
    let params = json!({"video_id": "aa/bb/cc"});

    let first = harness.dispatch(methods::VIDEO_GET, &params).unwrap();
    assert_eq!(first["mime"], "video/mp4");
    let urls = fetcher.urls.lock().unwrap().clone();
    assert_eq!(
        urls,
        vec!["https://resources.tidal.com/videos/aa/bb/cc/1280x1280.mp4"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn video_get_without_settings_uses_the_max_size_and_validates_params() {
    let (harness, fetcher, _settings, dir) = harness_with_videos("nosettings", false);
    harness
        .dispatch(methods::VIDEO_GET, &json!({"video_id": "aa/bb"}))
        .unwrap();
    assert_eq!(
        fetcher.urls.lock().unwrap().as_slice(),
        ["https://resources.tidal.com/videos/aa/bb/1280x1280.mp4"]
    );
    for params in [
        json!({}),
        json!({"video_id": ""}),
        json!({"video_id": "t:00112233445566778899aabbccddeeff"}),
        json!({"video_id": "https://resources.tidal.com/videos/a/b/640x640.mp4"}),
        json!({"video_id": "aa/bb", "size": 1280}),
        Value::Null,
    ] {
        let result = harness.dispatch(methods::VIDEO_GET, &params);
        if params.get("size").is_some() {
            assert!(result.is_ok());
            continue;
        }
        assert_eq!(
            result.unwrap_err().code,
            error_codes::INVALID_REQUEST,
            "{params}"
        );
    }
    let urls = fetcher.urls.lock().unwrap().clone();
    assert!(urls
        .iter()
        .all(|url| url == "https://resources.tidal.com/videos/aa/bb/1280x1280.mp4"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn video_get_ignores_the_animated_switch_and_the_client_cannot_pick_the_size() {
    let (harness, fetcher, _settings, dir) = harness_with_videos("switch", true);
    harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "cover.animated", "value": false}),
        )
        .unwrap();
    harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "cover.quality", "value": "economy"}),
        )
        .unwrap();
    harness
        .dispatch(
            methods::VIDEO_GET,
            &json!({"video_id": "aa/bb", "size": 1280}),
        )
        .unwrap();
    assert_eq!(
        fetcher.urls.lock().unwrap().as_slice(),
        ["https://resources.tidal.com/videos/aa/bb/1280x1280.mp4"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn library_path_also_provides_the_settings_store() {
    let path = temp_library_path("settings-from-library");
    let harness = dispatcher_with_library(path.clone());
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::SETTINGS.to_string()));
    let set = harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "cover.quality", "value": "maximum"}),
        )
        .unwrap();
    assert_eq!(set["value"], "maximum");
    let _ = std::fs::remove_file(path);
}

struct FakeLastFm {
    seen: std::sync::Mutex<Vec<Vec<(String, String)>>>,
    session_override: std::sync::Mutex<Option<String>>,
}

impl FakeLastFm {
    fn new() -> Self {
        Self {
            seen: std::sync::Mutex::new(Vec::new()),
            session_override: std::sync::Mutex::new(None),
        }
    }

    fn fail_session_once(&self, body: &str) {
        *self
            .session_override
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(body.to_string());
    }

    fn methods(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter_map(|params| {
                params
                    .iter()
                    .find(|(name, _)| name == "method")
                    .map(|(_, value)| value.clone())
            })
            .collect()
    }

    fn scrobbles(&self) -> usize {
        self.methods()
            .iter()
            .filter(|method| method.as_str() == "track.scrobble")
            .count()
    }

    fn body(&self, method: &str) -> String {
        match method {
            "auth.getToken" => r#"{"token":"token-de-teste"}"#.to_string(),
            "auth.getSession" => self
                .session_override
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
                .unwrap_or_else(|| {
                    r#"{"session":{"name":"ouvinte","key":"sessao","subscriber":0}}"#.to_string()
                }),
            "track.updateNowPlaying" => r#"{"nowplaying":{}}"#.to_string(),
            "track.scrobble" => r#"{"scrobbles":{"@attr":{"accepted":1}}}"#.to_string(),
            _ => r#"{"error":3,"message":"Invalid Method"}"#.to_string(),
        }
    }
}

impl LastFmTransport for FakeLastFm {
    fn call<'a>(&'a self, params: &'a [(String, String)]) -> talune_api::lastfm::LastFmFuture<'a> {
        self.seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(params.to_vec());
        let method = params
            .iter()
            .find(|(name, _)| name == "method")
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        let body = self.body(&method);
        Box::pin(async move {
            Ok(talune_api::lastfm::LastFmResponse {
                status: 200,
                retry_after: None,
                body,
            })
        })
    }
}

#[derive(Default)]
struct FakeOpener {
    urls: std::sync::Mutex<Vec<String>>,
}

impl BrowserOpener for FakeOpener {
    fn open(&self, url: &str) -> bool {
        self.urls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(url.to_string());
        true
    }
}

fn scrobble_service(
    player: Arc<Player>,
    store: Arc<MemoryStore>,
    transport: Arc<FakeLastFm>,
    opener: Arc<FakeOpener>,
    path: std::path::PathBuf,
) -> ScrobbleService {
    ScrobbleService::new(
        LastFmClient::new("chave-publica", "segredo").with_transport(transport),
        None,
        store as Arc<dyn talune_api::SecretStore>,
        path,
        player,
        opener,
    )
}

fn harness_with_scrobble() -> (
    Harness,
    Arc<FakeLastFm>,
    Arc<FakeOpener>,
    Arc<MemoryStore>,
    std::path::PathBuf,
) {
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
    let path = temp_library_path("scrobble");
    let transport = Arc::new(FakeLastFm::new());
    let opener = Arc::new(FakeOpener::default());
    let store = Arc::new(MemoryStore::new());
    let service = scrobble_service(
        player.clone(),
        store.clone(),
        transport.clone(),
        opener.clone(),
        path.clone(),
    );
    let dispatcher = Dispatcher::new(player.clone())
        .with_library(path.clone())
        .with_scrobble_service(Arc::new(service));
    (
        Harness {
            runtime,
            player,
            dispatcher,
        },
        transport,
        opener,
        store,
        path,
    )
}

#[test]
fn scrobble_login_complete_and_logout_use_the_secret_store() {
    let (harness, transport, opener, store, path) = harness_with_scrobble();
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::SCROBBLE.to_string()));

    let status = harness
        .dispatch(methods::SCROBBLE_STATUS, &json!({}))
        .unwrap();
    assert_eq!(status["connected"], json!(false));
    assert!(status.get("username").is_none());

    let challenge = harness
        .dispatch(methods::SCROBBLE_LOGIN, &json!({}))
        .unwrap();
    let login_id = challenge["login_id"].as_str().unwrap().to_string();
    assert_eq!(login_id.len(), 16);
    let verification_uri = challenge["verification_uri"].as_str().unwrap().to_string();
    assert!(verification_uri.starts_with("https://www.last.fm/api/auth/?"));
    assert!(verification_uri.contains("api_key=chave-publica"));
    assert!(verification_uri.contains("token=token-de-teste"));
    assert!(!verification_uri.to_lowercase().contains("cb="));
    assert!(!verification_uri.to_lowercase().contains("sk="));
    assert!(!verification_uri.contains("segredo"));
    assert!(!verification_uri.contains("api_sig"));
    assert!(challenge["expires_in"].as_u64().unwrap() <= 300);
    assert_eq!(transport.methods(), vec!["auth.getToken".to_string()]);

    let challenge_again = harness
        .dispatch(methods::SCROBBLE_LOGIN, &json!({}))
        .unwrap();
    assert_eq!(challenge_again["login_id"], json!(login_id));
    assert_eq!(challenge_again["verification_uri"], json!(verification_uri));
    assert_eq!(transport.methods(), vec!["auth.getToken".to_string()]);
    let opened = opener.urls.lock().unwrap().clone();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0], verification_uri);

    let error = harness
        .dispatch(
            methods::SCROBBLE_COMPLETE,
            &json!({"login_id": "desconhecido"}),
        )
        .unwrap_err();
    assert_eq!(error.code, error_codes::INVALID_REQUEST);

    transport.fail_session_once(r#"{"error":14,"message":"Unauthorized Token"}"#);
    let pending = harness
        .dispatch(
            methods::SCROBBLE_COMPLETE,
            &json!({"login_id": login_id.clone()}),
        )
        .unwrap_err();
    assert_eq!(pending.code, error_codes::UNAUTHORIZED);
    assert!(pending.retryable);

    let status = harness
        .dispatch(methods::SCROBBLE_COMPLETE, &json!({"login_id": login_id}))
        .unwrap();
    assert_eq!(status["connected"], json!(true));
    assert_eq!(status["username"], json!("ouvinte"));
    assert!(store
        .values
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains_key(talune_api::lastfm::SESSION_ACCOUNT));

    harness
        .dispatch(methods::SCROBBLE_LOGOUT, &json!({}))
        .unwrap();
    let status = harness
        .dispatch(methods::SCROBBLE_STATUS, &json!({}))
        .unwrap();
    assert_eq!(status["connected"], json!(false));
    assert!(!store
        .values
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains_key(talune_api::lastfm::SESSION_ACCOUNT));
    let _ = std::fs::remove_file(path);
}

#[test]
fn scrobble_worker_sends_the_pending_queue() {
    let (harness, transport, _opener, store, _path) = harness_with_scrobble();
    let queue_path = temp_library_path("scrobble-queue");
    talune_api::lastfm::LastFmSession {
        key: "sessao".to_string(),
        username: "ouvinte".to_string(),
    }
    .save(store.as_ref() as &dyn talune_api::SecretStore)
    .unwrap();
    let library = talune_library::Library::open(&queue_path).unwrap();
    library.save_scrobble_enabled(true).unwrap();
    library
        .enqueue_scrobble(&talune_library::NewScrobble {
            artist: "Artista".into(),
            title: "Faixa".into(),
            album: None,
            duration_ms: 200_000,
            played_at: 1_760_000_000,
        })
        .unwrap();
    drop(library);
    let service = scrobble_service(
        harness.player.clone(),
        store.clone(),
        transport.clone(),
        Arc::new(FakeOpener::default()),
        queue_path.clone(),
    );
    let dispatcher = Dispatcher::new(harness.player.clone())
        .with_library(temp_library_path("scrobble-worker"))
        .with_scrobble_service(Arc::new(service));
    harness
        .runtime
        .block_on(dispatcher.dispatch(methods::SCROBBLE_STATUS, &json!({})))
        .unwrap();
    harness.poll(|| transport.scrobbles() == 1);
    let library = talune_library::Library::open(&queue_path).unwrap();
    assert_eq!(library.scrobbles_waiting().unwrap(), 0);
    let _ = std::fs::remove_file(queue_path);
}

#[test]
fn collection_purchases_are_unsupported_with_a_reason() {
    let path = temp_library_path("collection");
    let harness = dispatcher_with_library(path.clone());
    assert!(!harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::COLLECTION_EXTRAS.to_string()));
    // Save-later já tem fonte no core (collection.rs): sem api_client, cai
    // no unsupported genérico; compras seguem sem fonte, com a razão.
    for (method, params) in [
        (methods::COLLECTION_SAVE_LATER, json!({})),
        (
            methods::COLLECTION_SAVE_LATER_ADD,
            json!({"kind": "album", "id": "1"}),
        ),
        (
            methods::COLLECTION_SAVE_LATER_REMOVE,
            json!({"kind": "album", "id": "1"}),
        ),
    ] {
        let error = harness.dispatch(method, &params).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
        assert!(
            !error.message.contains("sem fonte na API do core"),
            "{method}: {}",
            error.message
        );
    }
    let error = harness
        .dispatch(methods::COLLECTION_PURCHASES, &json!({}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
    assert!(
        error.message.contains("sem fonte na API do core"),
        "{}",
        error.message
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn scrobble_without_configuration_is_unsupported_with_a_reason() {
    let harness = Harness::stopped();
    assert!(!harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::SCROBBLE.to_string()));
    for method in [
        methods::SCROBBLE_STATUS,
        methods::SCROBBLE_LOGIN,
        methods::SCROBBLE_COMPLETE,
        methods::SCROBBLE_LOGOUT,
    ] {
        let error = harness.dispatch(method, &json!({})).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);
        assert!(
            error.message.contains("TALUNE_LASTFM_API_KEY"),
            "{method}: {}",
            error.message
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SeenRequest {
    method: String,
    path: String,
    body: String,
}

fn read_request(stream: &mut std::net::TcpStream) -> SeenRequest {
    use std::io::Read;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    while let Ok(read) = stream.read(&mut chunk) {
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let header_end = buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
        .unwrap_or(buffer.len());
    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = headers.lines();
    let request_line = lines.next().unwrap_or_default().to_string();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let content_length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let Ok(read) = stream.read(&mut chunk) else {
            break;
        };
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    SeenRequest {
        method,
        path,
        body: String::from_utf8_lossy(&body).to_string(),
    }
}

fn mock_server(responses: Vec<u16>) -> (String, Arc<std::sync::Mutex<Vec<SeenRequest>>>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        for status in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let request = read_request(&mut stream);
            record
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(request);
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (base, seen)
}

fn dispatcher_with_session(base: &str, path: std::path::PathBuf) -> Harness {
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
    let client = V1Client::with_base_url("token".to_string(), "BR", base).expect("base");
    let dispatcher = Dispatcher::new(player.clone())
        .with_api(client, "user-1")
        .with_library(path);
    Harness {
        runtime,
        player,
        dispatcher,
    }
}

const TOKEN_UID_777: &str = "cabecalho.eyJ1aWQiOjc3N30.assinatura";

fn dispatcher_with_session_token(base: &str, token: &str, path: std::path::PathBuf) -> Harness {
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
    let client = V1Client::with_base_url(token.to_string(), "BR", base).expect("base");
    let dispatcher = Dispatcher::new(player.clone())
        .with_session_api(client)
        .with_library(path);
    Harness {
        runtime,
        player,
        dispatcher,
    }
}

#[test]
fn library_sync_uses_the_user_id_of_the_session_token() {
    let path = temp_library_path("sync-session-user");
    let (base, seen) = mock_server(vec![200, 200, 200, 200]);
    let harness = dispatcher_with_session_token(&base, TOKEN_UID_777, path.clone());

    let stats = harness.dispatch(methods::LIBRARY_SYNC, &json!({})).unwrap();
    assert_eq!(
        stats,
        json!({"tracks": 0, "albums": 0, "artists": 0, "playlists": 0})
    );
    let requests = seen.lock().unwrap_or_else(|error| error.into_inner());
    let paths: Vec<&str> = requests
        .iter()
        .map(|request| request.path.split('?').next().unwrap_or_default())
        .collect();
    assert_eq!(
        paths,
        vec![
            "/users/777/favorites/tracks",
            "/users/777/favorites/albums",
            "/users/777/favorites/artists",
            "/users/777/favorites/playlists",
        ]
    );
    assert!(requests.iter().all(|request| !request.path.contains("//")));
    drop(requests);
    let _ = std::fs::remove_file(path);
}

#[test]
fn library_sync_without_a_session_user_is_unauthorized_and_makes_no_request() {
    for (tag, token) in [("empty", ""), ("opaque", "token-opaco")] {
        let path = temp_library_path(&format!("sync-no-user-{tag}"));
        let (base, seen) = mock_server(vec![200]);
        let harness = dispatcher_with_session_token(&base, token, path.clone());

        let error = harness
            .dispatch(methods::LIBRARY_SYNC, &json!({}))
            .unwrap_err();
        assert_eq!(error.code, error_codes::UNAUTHORIZED, "{tag}");
        assert!(!error.message.contains("users"), "{}", error.message);
        if !token.is_empty() {
            assert!(!error.message.contains(token), "{}", error.message);
        }
        assert!(seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty());
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn library_sync_with_a_blank_explicit_user_falls_back_to_the_session_token() {
    let path = temp_library_path("sync-blank-explicit");
    let (base, seen) = mock_server(vec![200, 200, 200, 200]);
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
    let client = V1Client::with_base_url(TOKEN_UID_777.to_string(), "BR", &base).expect("base");
    let dispatcher = Dispatcher::new(player.clone())
        .with_api(client, "")
        .with_library(path.clone());
    let harness = Harness {
        runtime,
        player,
        dispatcher,
    };

    harness.dispatch(methods::LIBRARY_SYNC, &json!({})).unwrap();
    let requests = seen.lock().unwrap_or_else(|error| error.into_inner());
    assert!(requests
        .iter()
        .all(|request| request.path.starts_with("/users/777/favorites/")));
    drop(requests);
    let _ = std::fs::remove_file(path);
}

#[test]
fn library_save_without_a_session_user_is_unauthorized_and_makes_no_request() {
    let path = temp_library_path("save-no-user");
    let (base, seen) = mock_server(vec![200]);
    let harness = dispatcher_with_session_token(&base, "", path.clone());
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::LIBRARY_WRITE.to_string()));

    for method in [methods::LIBRARY_SAVE, methods::LIBRARY_REMOVE] {
        let error = harness
            .dispatch(method, &json!({"kind": "artist", "id": "5"}))
            .unwrap_err();
        assert_eq!(error.code, error_codes::UNAUTHORIZED, "{method}");
    }
    assert!(seen
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .is_empty());
    let _ = std::fs::remove_file(path);
}

#[test]
fn library_save_uses_the_user_id_of_the_session_token() {
    let path = temp_library_path("save-session-user");
    let (base, seen) = mock_server(vec![200]);
    let harness = dispatcher_with_session_token(&base, TOKEN_UID_777, path.clone());
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::LIBRARY_WRITE.to_string()));

    harness
        .dispatch(methods::LIBRARY_SAVE, &json!({"kind": "artist", "id": "5"}))
        .unwrap();
    let requests = seen.lock().unwrap_or_else(|error| error.into_inner());
    assert_eq!(
        requests[0].path,
        "/users/777/favorites/artists?countryCode=BR"
    );
    drop(requests);
    let _ = std::fs::remove_file(path);
}

#[test]
fn library_save_and_remove_write_to_favorites_and_the_local_mirror() {
    let path = temp_library_path("save-artist");
    let (base, seen) = mock_server(vec![200, 200]);
    let harness = dispatcher_with_session(&base, path.clone());
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::LIBRARY_WRITE.to_string()));

    let saved = harness
        .dispatch(methods::LIBRARY_SAVE, &json!({"kind": "artist", "id": "5"}))
        .unwrap();
    assert_eq!(saved, json!({"kind": "artist", "id": "5", "saved": true}));
    {
        let library = talune_library::Library::open(&path).unwrap();
        assert!(library
            .saved_state()
            .unwrap()
            .keys
            .contains("artist\u{1f}5"));
    }
    let removed = harness
        .dispatch(
            methods::LIBRARY_REMOVE,
            &json!({"kind": "artist", "id": "5"}),
        )
        .unwrap();
    assert_eq!(
        removed,
        json!({"kind": "artist", "id": "5", "saved": false})
    );

    {
        let library = talune_library::Library::open(&path).unwrap();
        let state = library.saved_state().unwrap();
        assert!(!state.keys.contains("artist\u{1f}5"));
    }
    let requests = seen.lock().unwrap_or_else(|error| error.into_inner());
    assert_eq!(requests[0].method, "POST");
    assert_eq!(
        requests[0].path,
        "/users/user-1/favorites/artists?countryCode=BR"
    );
    assert_eq!(requests[0].body, "artistIds=5");
    assert_eq!(requests[1].method, "DELETE");
    assert_eq!(
        requests[1].path,
        "/users/user-1/favorites/artists/5?countryCode=BR"
    );
    drop(requests);
    let _ = std::fs::remove_file(path);
}

#[test]
fn library_save_routes_playlists_and_mixes_to_the_collection_api() {
    let path = temp_library_path("save-playlist");
    let mix = "0123456789abcdef0123456789abcd";
    let (base, seen) = mock_server(vec![200, 200]);
    let harness = dispatcher_with_session(&base, path.clone());
    harness
        .dispatch(
            methods::LIBRARY_SAVE,
            &json!({"kind": "playlist", "id": "p-1"}),
        )
        .unwrap();
    harness
        .dispatch(
            methods::LIBRARY_SAVE,
            &json!({"kind": "playlist", "id": mix}),
        )
        .unwrap();
    let requests = seen.lock().unwrap_or_else(|error| error.into_inner());
    assert_eq!(requests[0].method, "PUT");
    assert_eq!(
        requests[0].path,
        "/v2/my-collection/playlists/folders/add-favorites?folderId=root&uuids=p-1"
    );
    assert_eq!(requests[1].method, "PUT");
    assert_eq!(
        requests[1].path,
        format!("/v2/favorites/mixes/add?mixIds={mix}&onArtifactNotFound=FAIL")
    );
    drop(requests);
    let _ = std::fs::remove_file(path);
}

#[test]
fn library_save_falls_back_to_the_singular_form_and_maps_errors() {
    let path = temp_library_path("save-fallback");
    let (base, seen) = mock_server(vec![400, 200]);
    let harness = dispatcher_with_session(&base, path.clone());
    harness
        .dispatch(methods::LIBRARY_SAVE, &json!({"kind": "track", "id": "7"}))
        .unwrap();
    let requests = seen.lock().unwrap_or_else(|error| error.into_inner());
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, "trackIds=7");
    assert_eq!(requests[1].body, "trackId=7");
    drop(requests);

    let (base, _) = mock_server(vec![404]);
    let harness = dispatcher_with_session(&base, path.clone());
    let error = harness
        .dispatch(methods::LIBRARY_SAVE, &json!({"kind": "album", "id": "9"}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::NOT_FOUND);

    let (base, _) = mock_server(vec![401]);
    let harness = dispatcher_with_session(&base, path.clone());
    let error = harness
        .dispatch(methods::LIBRARY_SAVE, &json!({"kind": "album", "id": "9"}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::UNAUTHORIZED);

    let _ = std::fs::remove_file(path);
}

#[test]
fn library_write_is_unsupported_without_a_library_and_unauthorized_without_session() {
    let harness = Harness::stopped();
    let error = harness
        .dispatch(methods::LIBRARY_SAVE, &json!({"kind": "album", "id": "1"}))
        .unwrap_err();
    assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD);

    let path = temp_library_path("write-no-session");
    let harness = dispatcher_with_library(path.clone());
    assert!(!harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::LIBRARY_WRITE.to_string()));
    for method in [methods::LIBRARY_SAVE, methods::LIBRARY_REMOVE] {
        let error = harness
            .dispatch(method, &json!({"kind": "album", "id": "1"}))
            .unwrap_err();
        assert_eq!(error.code, error_codes::UNAUTHORIZED, "{method}");
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn library_save_rejects_invalid_params_before_the_network() {
    let path = temp_library_path("save-invalid");
    let (base, seen) = mock_server(vec![]);
    let harness = dispatcher_with_session(&base, path.clone());
    for params in [
        json!({}),
        json!({"kind": "", "id": "1"}),
        json!({"kind": "future", "id": "1"}),
        json!({"kind": "album", "id": ""}),
        json!({"kind": "album", "id": "a/b"}),
        json!({"kind": "album", "id": "1 2"}),
    ] {
        let error = harness
            .dispatch(methods::LIBRARY_SAVE, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    assert!(seen
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .is_empty());
    let _ = std::fs::remove_file(path);
}

fn started_event(track_id: i64) -> talune_player::PlayerEvent {
    talune_player::PlayerEvent::TrackStarted(talune_protocol::payloads::TrackStarted {
        track_id,
        index: 0,
        format: talune_protocol::payloads::AudioFormat {
            sample_rate: 44_100,
            channels: 2,
            bits: 16,
            valid_bits: 16,
        },
        bit_perfect: false,
        device: None,
        device_id: None,
        mode: None,
        quality_tier: None,
        quality_label: None,
        title: Some("Faixa".to_string()),
        artist: Some("Artista".to_string()),
        album: Some("Álbum".to_string()),
        image_id: Some("alb/1".to_string()),
        duration_ms: Some(200_000),
        output: None,
        converted: None,
        fallback: None,
        saved: None,
    })
}

fn ended_event(track_id: i64, seconds: f64, completed: bool) -> talune_player::PlayerEvent {
    talune_player::PlayerEvent::TrackEnded(talune_protocol::payloads::TrackEnded {
        track_id,
        seconds,
        completed,
    })
}

fn album_source() -> talune_protocol::payloads::QueueSource {
    talune_protocol::payloads::QueueSource {
        kind: "album".to_string(),
        title: "Álbum".to_string(),
        item_type: Some("album".to_string()),
        item_id: Some("10".to_string()),
    }
}

fn bare_started_event(track_id: i64) -> talune_player::PlayerEvent {
    match started_event(track_id) {
        talune_player::PlayerEvent::TrackStarted(mut started) => {
            started.title = None;
            started.artist = None;
            started.album = None;
            started.image_id = None;
            started.duration_ms = None;
            talune_player::PlayerEvent::TrackStarted(started)
        }
        other => other,
    }
}

fn track_json_server(body: &'static str, requests: usize) -> String {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        for _ in 0..requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = read_request(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    base
}

fn first_recent_image(harness: &Harness) -> Option<String> {
    let result = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    result["days"][0]["entries"][0]["image_id"]
        .as_str()
        .map(str::to_owned)
}

const TRACK_BODY: &str = r#"{"id":1,"title":"Faixa","artist":{"id":9,"name":"Artista"},"album":{"id":100,"title":"Álbum","cover":"0a1b2c3d-4e5f-6a7b-8c9d-0e1f2a3b4c5d"},"duration":200}"#;

#[test]
fn track_started_without_metadata_fills_recents_cover_and_history_title_from_the_track_endpoint() {
    let path = temp_library_path("recents-metadata");
    let base = track_json_server(TRACK_BODY, 1);
    let harness = dispatcher_with_session(&base, path.clone());
    harness.player.set_queue(vec![1], 0, Some(album_source()));

    {
        let _guard = harness.runtime.enter();
        harness
            .dispatcher
            .observe_player_event(&bare_started_event(1));
    }
    let mut image = None;
    for _ in 0..200 {
        image = first_recent_image(&harness);
        if image.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert_eq!(
        image.as_deref(),
        Some("0a1b2c3d/4e5f/6a7b/8c9d/0e1f2a3b4c5d")
    );

    harness
        .dispatcher
        .observe_player_event(&ended_event(1, 45.0, false));
    let history = harness
        .dispatch(methods::LIBRARY_HISTORY, &json!({"limit": 5}))
        .unwrap();
    assert_eq!(history["items"][0]["title"], "Faixa");
    assert_eq!(history["items"][0]["artist"], "Artista");
    assert_eq!(history["items"][0]["album"], "Álbum");
    assert_eq!(
        history["items"][0]["image_id"],
        "0a1b2c3d/4e5f/6a7b/8c9d/0e1f2a3b4c5d"
    );
}

#[test]
fn track_started_metadata_fill_announces_the_recents_change() {
    let path = temp_library_path("recents-metadata-event");
    let base = track_json_server(TRACK_BODY, 1);
    let harness = dispatcher_with_session(&base, path);
    harness.player.set_queue(vec![1], 0, Some(album_source()));
    let mut events = harness.dispatcher.subscribe_events();

    {
        let _guard = harness.runtime.enter();
        harness
            .dispatcher
            .observe_player_event(&bare_started_event(1));
    }
    let mut announced = 0;
    for _ in 0..200 {
        while let Ok(event) = events.try_recv() {
            if event.method == talune_protocol::events::LIBRARY_RECENTS_CHANGED {
                announced += 1;
            }
        }
        if announced >= 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    assert_eq!(announced, 2);
}

#[test]
fn track_started_metadata_fetch_failure_keeps_the_recent_without_cover() {
    let path = temp_library_path("recents-metadata-failure");
    let (base, seen) = mock_server(vec![500]);
    let harness = dispatcher_with_session(&base, path);
    harness.player.set_queue(vec![1], 0, Some(album_source()));

    {
        let _guard = harness.runtime.enter();
        harness
            .dispatcher
            .observe_player_event(&bare_started_event(1));
    }
    for _ in 0..200 {
        if !seen.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));

    let result = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    assert_eq!(result["days"][0]["entries"][0]["item_id"], "10");
    assert_eq!(first_recent_image(&harness), None);
}

#[test]
fn track_started_with_metadata_does_not_hit_the_track_endpoint() {
    let path = temp_library_path("recents-metadata-present");
    let (base, seen) = mock_server(vec![200]);
    let harness = dispatcher_with_session(&base, path);
    harness.player.set_queue(vec![1], 0, Some(album_source()));

    {
        let _guard = harness.runtime.enter();
        harness.dispatcher.observe_player_event(&started_event(1));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));

    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(first_recent_image(&harness).as_deref(), Some("alb/1"));
}

#[test]
fn recents_count_completed_plays_and_publish_the_change_event() {
    let path = temp_library_path("recents");
    let harness = dispatcher_with_library(path.clone());
    assert!(harness
        .dispatcher
        .capabilities()
        .contains(&capabilities::LIBRARY.to_string()));
    harness.player.set_queue(vec![1], 0, Some(album_source()));
    let mut events = harness.dispatcher.subscribe_events();

    harness.dispatcher.observe_player_event(&started_event(1));
    harness
        .dispatcher
        .observe_player_event(&ended_event(1, 45.0, false));

    let event = events.try_recv().expect("recentsChanged");
    assert_eq!(
        event.method,
        talune_protocol::events::LIBRARY_RECENTS_CHANGED
    );
    assert_eq!(event.params, json!({}));

    let result = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({"day_limit": 7}))
        .unwrap();
    let days = result["days"].as_array().expect("days");
    assert_eq!(days.len(), 1);
    assert_eq!(days[0]["entries"][0]["kind"], "album");
    assert_eq!(days[0]["entries"][0]["item_id"], "10");
    assert_eq!(days[0]["entries"][0]["play_count"], 1);
    assert_eq!(days[0]["entries"][0]["subtitle"], "Artista");
    assert_eq!(days[0]["entries"][0]["image_id"], "alb/1");

    let removed = harness
        .dispatch(
            methods::LIBRARY_RECENTS_REMOVE,
            &json!({"kind": "album", "item_id": "10"}),
        )
        .unwrap();
    assert_eq!(removed, json!({"removed": true}));
    let again = harness
        .dispatch(
            methods::LIBRARY_RECENTS_REMOVE,
            &json!({"kind": "album", "item_id": "10"}),
        )
        .unwrap();
    assert_eq!(again, json!({"removed": false}));
    let empty = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    assert_eq!(empty, json!({"days": []}));

    let library = talune_library::Library::open(&path).unwrap();
    assert_eq!(library.stats().unwrap().history, 1);
    let tracks = library.played_tracks(1).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].track_id, 1);
    assert_eq!(tracks[0].title.as_deref(), Some("Faixa"));
    assert_eq!(tracks[0].artist.as_deref(), Some("Artista"));
    assert_eq!(tracks[0].album.as_deref(), Some("Álbum"));
    assert_eq!(tracks[0].image_id.as_deref(), Some("alb/1"));
    assert_eq!(tracks[0].duration_ms, Some(200_000));
    assert_eq!(tracks[0].seconds, 45.0);
    drop(library);
    let _ = std::fs::remove_file(path);
}

#[test]
fn recents_ignore_short_plays_and_origins_without_a_destination() {
    let path = temp_library_path("recents-filter");
    let harness = dispatcher_with_library(path.clone());

    harness.player.set_queue(vec![1], 0, Some(album_source()));
    harness.dispatcher.observe_player_event(&started_event(1));
    harness
        .dispatcher
        .observe_player_event(&ended_event(1, 29.0, false));

    for kind in ["search", "library", "section", "unknown"] {
        harness.player.set_queue(
            vec![2],
            0,
            Some(talune_protocol::payloads::QueueSource {
                kind: kind.to_string(),
                title: "Origem".to_string(),
                item_type: None,
                item_id: None,
            }),
        );
        harness.dispatcher.observe_player_event(&started_event(2));
        harness
            .dispatcher
            .observe_player_event(&ended_event(2, 100.0, true));
    }

    let result = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    let entries = result["days"][0]["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["kind"], "album");
    assert_eq!(entries[0]["item_id"], "10");
    assert_eq!(entries[0]["play_count"], 0);
    let library = talune_library::Library::open(&path).unwrap();
    assert_eq!(library.stats().unwrap().history, 5);
    drop(library);
    let _ = std::fs::remove_file(path);
}

#[test]
fn started_touches_the_origin_and_only_an_eligible_play_counts() {
    let path = temp_library_path("recents-touch");
    let harness = dispatcher_with_library(path.clone());
    harness.player.set_queue(vec![1], 0, Some(album_source()));
    let mut events = harness.dispatcher.subscribe_events();

    harness.dispatcher.observe_player_event(&started_event(1));

    let event = events.try_recv().expect("recentsChanged");
    assert_eq!(
        event.method,
        talune_protocol::events::LIBRARY_RECENTS_CHANGED
    );
    assert_eq!(event.params, json!({}));
    assert!(events.try_recv().is_err());
    let touched = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    let entry = &touched["days"][0]["entries"][0];
    assert_eq!(entry["item_id"], "10");
    assert_eq!(entry["play_count"], 0);
    assert_eq!(entry["subtitle"], "Artista");
    assert_eq!(entry["image_id"], "alb/1");
    let library = talune_library::Library::open(&path).unwrap();
    assert_eq!(library.stats().unwrap().history, 0);
    assert_eq!(library.played_tracks(10).unwrap().len(), 0);
    drop(library);

    harness
        .dispatcher
        .observe_player_event(&ended_event(1, 30.0, false));
    let counted = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    assert_eq!(counted["days"][0]["entries"][0]["play_count"], 1);
    let _ = std::fs::remove_file(path);
}

#[test]
fn started_does_not_touch_origins_without_a_destination() {
    let path = temp_library_path("recents-touch-filter");
    let harness = dispatcher_with_library(path.clone());
    let mut events = harness.dispatcher.subscribe_events();

    harness.dispatcher.observe_player_event(&started_event(1));
    for kind in ["search", "library", "section", "unknown"] {
        harness.player.set_queue(
            vec![2],
            0,
            Some(talune_protocol::payloads::QueueSource {
                kind: kind.to_string(),
                title: "Origem".to_string(),
                item_type: None,
                item_id: None,
            }),
        );
        harness.dispatcher.observe_player_event(&started_event(2));
    }

    assert!(events.try_recv().is_err());
    let result = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    assert_eq!(result, json!({"days": []}));
    let _ = std::fs::remove_file(path);
}

fn playlist_source(id: &str) -> talune_protocol::payloads::QueueSource {
    talune_protocol::payloads::QueueSource {
        kind: "playlist".to_string(),
        title: "Daily Mix 1".to_string(),
        item_type: Some("playlist".to_string()),
        item_id: Some(id.to_string()),
    }
}

fn mix_page(id: &str, image_id: &str) -> talune_protocol::payloads::CatalogPage {
    let mut item = talune_protocol::payloads::CatalogItem::new("playlist", id, "Daily Mix 1");
    item.image_id = Some(image_id.to_string());
    let mut page = talune_protocol::payloads::CatalogPage::new(Vec::new());
    page.item = Some(item);
    page
}

fn dispatcher_with_covers(path: std::path::PathBuf, covers: Arc<CollectionCovers>) -> Harness {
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
    let dispatcher = Dispatcher::new(player.clone())
        .with_library(path)
        .with_collection_covers(covers);
    Harness {
        runtime,
        player,
        dispatcher,
    }
}

#[test]
fn playlist_started_records_the_collection_cover_instead_of_the_first_track_cover() {
    let path = temp_library_path("recents-mix-cover");
    let covers = Arc::new(CollectionCovers::default());
    covers.remember(&mix_page("mix-1", "mix/capa"));
    let harness = dispatcher_with_covers(path.clone(), covers);
    harness
        .player
        .set_queue(vec![1], 0, Some(playlist_source("mix-1")));

    harness.dispatcher.observe_player_event(&started_event(1));

    assert_eq!(first_recent_image(&harness).as_deref(), Some("mix/capa"));
    let _ = std::fs::remove_file(path);
}

fn first_recent_entry(harness: &Harness) -> serde_json::Value {
    harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap()["days"][0]["entries"][0]
        .clone()
}

#[test]
fn playlist_started_does_not_attribute_the_track_artist_to_the_collection() {
    let path = temp_library_path("recents-playlist-no-artist");
    let harness = dispatcher_with_library(path.clone());
    harness
        .player
        .set_queue(vec![1], 0, Some(playlist_source("mix-1")));

    harness.dispatcher.observe_player_event(&started_event(1));

    let entry = first_recent_entry(&harness);
    assert_eq!(entry["kind"], "playlist");
    assert_eq!(entry["title"], "Daily Mix 1");
    assert!(entry.get("subtitle").is_none(), "{entry}");
    assert!(entry.get("owner").is_none(), "{entry}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn playlist_replay_and_counted_play_do_not_bring_the_artist_back() {
    let path = temp_library_path("recents-playlist-replay");
    let harness = dispatcher_with_library(path.clone());
    harness
        .player
        .set_queue(vec![1], 0, Some(playlist_source("mix-1")));

    harness.dispatcher.observe_player_event(&started_event(1));
    harness
        .dispatcher
        .observe_player_event(&ended_event(1, 45.0, false));
    harness.dispatcher.observe_player_event(&started_event(1));
    harness
        .dispatcher
        .observe_player_event(&ended_event(1, 100.0, true));

    let entry = first_recent_entry(&harness);
    assert_eq!(entry["play_count"], 2);
    assert!(entry.get("subtitle").is_none(), "{entry}");
    assert!(entry.get("owner").is_none(), "{entry}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn playlist_row_saved_with_the_artist_loses_it_on_the_next_open_and_play() {
    let path = temp_library_path("recents-playlist-legacy-row");
    let harness = dispatcher_with_library(path.clone());
    let library = talune_library::Library::open(&path).unwrap();
    library
        .touch_recent_origin(&talune_library::PlayOrigin {
            kind: "playlist".to_string(),
            title: "Daily Mix 1".to_string(),
            subtitle: Some("Artista".to_string()),
            item_type: Some("playlist".to_string()),
            item_id: Some("mix-1".to_string()),
            owner: Some("Artista".to_string()),
            ..Default::default()
        })
        .unwrap();
    drop(library);
    let migrated = first_recent_entry(&harness);
    assert!(migrated.get("subtitle").is_none(), "{migrated}");
    assert!(migrated.get("owner").is_none(), "{migrated}");

    harness
        .player
        .set_queue(vec![1], 0, Some(playlist_source("mix-1")));
    harness.dispatcher.observe_player_event(&started_event(1));

    let entry = first_recent_entry(&harness);
    assert!(entry.get("subtitle").is_none(), "{entry}");
    assert!(entry.get("owner").is_none(), "{entry}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn artist_origin_keeps_the_track_artist_as_subtitle_and_owner() {
    let path = temp_library_path("recents-artist-keeps-artist");
    let harness = dispatcher_with_library(path.clone());
    harness.player.set_queue(
        vec![1],
        0,
        Some(talune_protocol::payloads::QueueSource {
            kind: "artist".to_string(),
            title: "Artista".to_string(),
            item_type: Some("artist".to_string()),
            item_id: Some("9".to_string()),
        }),
    );

    harness.dispatcher.observe_player_event(&started_event(1));

    let entry = first_recent_entry(&harness);
    assert_eq!(entry["subtitle"], "Artista");
    assert_eq!(entry["owner"], "Artista");
    let _ = std::fs::remove_file(path);
}

#[test]
fn playlist_without_a_known_collection_cover_falls_back_to_the_track_cover() {
    let path = temp_library_path("recents-mix-fallback");
    let covers = Arc::new(CollectionCovers::default());
    covers.remember(&mix_page("outro-mix", "mix/capa"));
    let harness = dispatcher_with_covers(path.clone(), covers);
    harness
        .player
        .set_queue(vec![1], 0, Some(playlist_source("mix-1")));

    harness.dispatcher.observe_player_event(&started_event(1));

    assert_eq!(first_recent_image(&harness).as_deref(), Some("alb/1"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_collection_cover_learned_later_replaces_the_track_cover_and_survives_the_counted_play() {
    let path = temp_library_path("recents-mix-late-cover");
    let covers = Arc::new(CollectionCovers::default());
    let harness = dispatcher_with_covers(path.clone(), covers.clone());
    harness
        .player
        .set_queue(vec![1, 2], 0, Some(playlist_source("mix-1")));
    harness.dispatcher.observe_player_event(&started_event(1));
    assert_eq!(first_recent_image(&harness).as_deref(), Some("alb/1"));

    covers.remember(&mix_page("mix-1", "mix/capa"));
    harness.dispatcher.observe_player_event(&started_event(2));
    assert_eq!(first_recent_image(&harness).as_deref(), Some("mix/capa"));

    harness
        .dispatcher
        .observe_player_event(&ended_event(2, 45.0, false));
    let result = harness
        .dispatch(methods::LIBRARY_RECENTS, &json!({}))
        .unwrap();
    assert_eq!(result["days"][0]["entries"][0]["play_count"], 1);
    assert_eq!(first_recent_image(&harness).as_deref(), Some("mix/capa"));
    let _ = std::fs::remove_file(path);
}

fn mix_list_page(id: &str, image_id: &str) -> talune_protocol::payloads::CatalogPage {
    let mut item = talune_protocol::payloads::CatalogItem::new("playlist", id, "Daily Mix 1");
    item.image_id = Some(image_id.to_string());
    talune_protocol::payloads::CatalogPage::new(vec![
        talune_protocol::payloads::CatalogSection::new("mixes", "mix_list", "Mixes", vec![item]),
    ])
}

fn mix_detail_page_borrowing_the_first_track_cover(
    id: &str,
    track_cover: &str,
) -> talune_protocol::payloads::CatalogPage {
    let mut track = talune_protocol::payloads::CatalogItem::new("track", "1", "Faixa");
    track.image_id = Some(track_cover.to_string());
    let mut page = mix_page(id, track_cover);
    page.sections = vec![talune_protocol::payloads::CatalogSection::new(
        "tracks",
        "tracks",
        "Faixas",
        vec![track],
    )];
    page
}

#[test]
fn opening_the_mix_detail_after_the_list_keeps_the_list_cover_in_the_recents() {
    for id in [
        "016415b1665217ceed218a8b0799db",
        "002EF4CA065843A952CC93AE430C40",
        "55b2c563-a238-4ebf-9a45-284fd5fbfa53",
    ] {
        let path = temp_library_path("recents-mix-detail-fallback");
        let covers = Arc::new(CollectionCovers::default());
        covers.remember(&mix_list_page(id, "mix/capa"));
        covers.remember(&mix_detail_page_borrowing_the_first_track_cover(
            id, "alb/1",
        ));
        let harness = dispatcher_with_covers(path.clone(), covers);
        harness
            .player
            .set_queue(vec![1], 0, Some(playlist_source(id)));

        harness.dispatcher.observe_player_event(&started_event(1));

        assert_eq!(
            first_recent_image(&harness).as_deref(),
            Some("mix/capa"),
            "{id}"
        );
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn album_origin_keeps_the_track_cover_even_when_a_playlist_with_the_same_id_is_known() {
    let path = temp_library_path("recents-album-cover");
    let covers = Arc::new(CollectionCovers::default());
    covers.remember(&mix_page("10", "mix/capa"));
    let harness = dispatcher_with_covers(path.clone(), covers);
    harness.player.set_queue(vec![1], 0, Some(album_source()));

    harness.dispatcher.observe_player_event(&started_event(1));

    assert_eq!(first_recent_image(&harness).as_deref(), Some("alb/1"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn recents_keep_a_live_cover_ticket_and_hide_a_dead_one() {
    let live = talune_api::image_ticket::ticket_for(
        "https://images.tidal.com/0/fixture/capa.jpg?token=SYNTHETIC-TOKEN",
    )
    .expect("ticket");
    let dead = format!("t:{}", "0".repeat(32));
    for (tag, image_id, expected) in [
        ("recents-live-ticket", live.as_str(), Some(live.as_str())),
        ("recents-dead-ticket", dead.as_str(), None),
    ] {
        let path = temp_library_path(tag);
        let harness = dispatcher_with_library(path.clone());
        let library = talune_library::Library::open(&path).unwrap();
        library
            .touch_recent_origin(&talune_library::PlayOrigin {
                kind: "playlist".to_string(),
                title: "Daily Mix 1".to_string(),
                item_type: Some("playlist".to_string()),
                item_id: Some("mix-1".to_string()),
                image_id: Some(image_id.to_string()),
                ..Default::default()
            })
            .unwrap();
        drop(library);

        assert_eq!(first_recent_image(&harness).as_deref(), expected, "{tag}");
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn recents_validate_limits_and_require_a_library() {
    let path = temp_library_path("recents-invalid");
    let harness = dispatcher_with_library(path.clone());
    for params in [json!({"day_limit": 0}), json!({"entry_limit": 101})] {
        let error = harness
            .dispatch(methods::LIBRARY_RECENTS, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    for params in [
        json!({"kind": "", "item_id": "1"}),
        json!({"kind": "album"}),
    ] {
        let error = harness
            .dispatch(methods::LIBRARY_RECENTS_REMOVE, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    let _ = std::fs::remove_file(path);

    let harness = Harness::stopped();
    for method in [methods::LIBRARY_RECENTS, methods::LIBRARY_RECENTS_REMOVE] {
        let error = harness.dispatch(method, &json!({})).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
    }
}

#[test]
fn library_query_filters_downloaded_in_the_local_database() {
    let path = temp_library_path("downloaded");
    let dir =
        std::env::temp_dir().join(format!("talune-dispatch-downloads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("2.flac"), b"x").unwrap();
    let harness = dispatcher_with_library(path.clone());
    {
        let mut library = talune_library::Library::open(&path).unwrap();
        for id in ["1", "2"] {
            library.mark_saved("track", id, true).unwrap();
        }
        library.index_downloads(&dir).unwrap();
    }
    let all = harness
        .dispatch(methods::LIBRARY_QUERY, &json!({"kind": "tracks"}))
        .unwrap();
    assert_eq!(all["total"], 2);
    let downloaded = harness
        .dispatch(
            methods::LIBRARY_QUERY,
            &json!({"kind": "tracks", "downloaded": true}),
        )
        .unwrap();
    assert_eq!(downloaded["total"], 1);
    assert_eq!(downloaded["items"][0]["id"], "2");
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn boot_restores_the_persisted_queue_paused_with_position_and_source() {
    let path = temp_library_path("boot-restore");
    {
        let library = talune_library::Library::open(&path).unwrap();
        library
            .save_queue(&talune_library::QueueState {
                tracks: vec![7, 8],
                index: 1,
                position_ms: 41_200,
                duration_ms: 200_000,
                repeat: "All".to_string(),
                source: Some(album_source()),
                ..Default::default()
            })
            .unwrap();
    }
    let harness = dispatcher_with_library(path.clone());

    let status = harness.dispatch(methods::STATUS, &Value::Null).unwrap();
    assert_eq!(status["status"], "Paused");
    assert_eq!(status["track_id"], 8);
    assert_eq!(status["index"], 1);
    assert_eq!(status["position_ms"], 41_200);
    assert_eq!(status["duration_ms"], 200_000);
    assert_eq!(status["repeat"], "All");
    assert_eq!(status["source"]["kind"], "album");
    assert_eq!(status["source"]["item_type"], "album");
    assert_eq!(status["source"]["item_id"], "10");
    assert!(status["error"].is_null());

    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    assert_eq!(queue["tracks"], json!([7, 8]));
    assert_eq!(queue["index"], 1);
    assert_eq!(queue["source"]["item_id"], "10");
    let _ = std::fs::remove_file(path);
}

#[test]
fn queue_set_is_persisted_and_restored_by_a_new_dispatcher() {
    let path = temp_library_path("queue-restore");
    {
        let harness = dispatcher_with_library(path.clone());
        harness
            .dispatch(
                methods::QUEUE_SET,
                &json!({"tracks": [3, 4], "index": 1, "source": album_source()}),
            )
            .unwrap();
    }
    {
        let library = talune_library::Library::open(&path).unwrap();
        let state = library.load_queue().unwrap().expect("fila persistida");
        assert_eq!(state.tracks, vec![3, 4]);
        assert_eq!(state.index, 1);
        assert_eq!(
            state.source.as_ref().unwrap().item_id.as_deref(),
            Some("10")
        );
    }

    let reloaded = dispatcher_with_library(path.clone());
    let snapshot = reloaded.player.snapshot();
    assert_eq!(snapshot.status, "Paused");
    assert_eq!(snapshot.track_id, Some(4));
    assert_eq!(snapshot.index, 1);
    assert_eq!(snapshot.source.unwrap().kind, "album");
    let _ = std::fs::remove_file(path);
}

fn json_server(bodies: Vec<String>) -> String {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        for body in bodies {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = read_request(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    base
}

#[test]
fn history_lists_eligible_plays_newest_first_and_publishes_history_changed() {
    let path = temp_library_path("history");
    let harness = dispatcher_with_library(path.clone());
    harness
        .player
        .set_queue(vec![1, 2], 0, Some(album_source()));
    let mut events = harness.dispatcher.subscribe_events();

    harness.dispatcher.observe_player_event(&started_event(1));
    let touched = events.try_recv().expect("recentsChanged no started");
    assert_eq!(
        touched.method,
        talune_protocol::events::LIBRARY_RECENTS_CHANGED
    );
    assert!(events.try_recv().is_err());
    harness
        .dispatcher
        .observe_player_event(&ended_event(1, 45.0, false));
    let recents = events.try_recv().expect("recentsChanged");
    assert_eq!(
        recents.method,
        talune_protocol::events::LIBRARY_RECENTS_CHANGED
    );
    let history = events.try_recv().expect("historyChanged");
    assert_eq!(
        history.method,
        talune_protocol::events::LIBRARY_HISTORY_CHANGED
    );
    assert_eq!(history.params, json!({}));

    harness.dispatcher.observe_player_event(&started_event(2));
    let touched = events.try_recv().expect("recentsChanged no started");
    assert_eq!(
        touched.method,
        talune_protocol::events::LIBRARY_RECENTS_CHANGED
    );
    harness
        .dispatcher
        .observe_player_event(&ended_event(2, 5.0, false));
    assert!(events.try_recv().is_err());

    harness.dispatcher.observe_player_event(&started_event(3));
    harness
        .dispatcher
        .observe_player_event(&ended_event(3, 200.0, true));

    let page = harness
        .dispatch(methods::LIBRARY_HISTORY, &json!({"limit": 1}))
        .unwrap();
    let items = page["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["track_id"], 3);
    let cursor = page["next_cursor"]
        .as_str()
        .expect("next_cursor")
        .to_string();

    let rest = harness
        .dispatch(
            methods::LIBRARY_HISTORY,
            &json!({"limit": 10, "cursor": cursor}),
        )
        .unwrap();
    let items = rest["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["track_id"], 1);
    assert_eq!(items[0]["title"], "Faixa");
    assert_eq!(items[0]["artist"], "Artista");
    assert_eq!(items[0]["album"], "Álbum");
    assert_eq!(items[0]["album_id"], "10");
    assert_eq!(items[0]["image_id"], "alb/1");
    assert_eq!(items[0]["duration_ms"], 200_000);
    assert!(items[0]["play_id"].as_u64().is_some());
    assert!(items[0]["played_at"].as_u64().is_some());
    assert!(rest.get("next_cursor").is_none());
    let _ = std::fs::remove_file(path);
}

#[test]
fn history_on_an_empty_library_has_no_items() {
    let path = temp_library_path("history-empty");
    let harness = dispatcher_with_library(path.clone());
    let page = harness
        .dispatch(methods::LIBRARY_HISTORY, &Value::Null)
        .unwrap();
    assert_eq!(page, json!({"items": []}));
    let albums = harness
        .dispatch(methods::LIBRARY_RECENT_ALBUMS, &json!({}))
        .unwrap();
    assert_eq!(albums, json!({"items": [], "total": 0}));
    let _ = std::fs::remove_file(path);
}

#[test]
fn history_and_recent_albums_validate_params_and_require_a_library() {
    let path = temp_library_path("history-invalid");
    let harness = dispatcher_with_library(path.clone());
    for params in [
        json!({"limit": 0}),
        json!({"limit": 101}),
        json!({"cursor": ""}),
        json!({"cursor": "x"}),
        json!({"cursor": 7}),
    ] {
        let error = harness
            .dispatch(methods::LIBRARY_HISTORY, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    for params in [
        json!({"limit": 0}),
        json!({"limit": 101}),
        json!({"offset": -1}),
    ] {
        let error = harness
            .dispatch(methods::LIBRARY_RECENT_ALBUMS, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    let _ = std::fs::remove_file(path);

    let harness = Harness::stopped();
    for method in [methods::LIBRARY_HISTORY, methods::LIBRARY_RECENT_ALBUMS] {
        let error = harness.dispatch(method, &json!({})).unwrap_err();
        assert_eq!(error.code, error_codes::UNSUPPORTED_METHOD, "{method}");
    }
}

#[test]
fn recent_albums_after_sync_join_saved_albums_and_liked_tracks() {
    let path = temp_library_path("recent-albums");
    let tracks = json!({
        "totalNumberOfItems": 3,
        "items": [
            {"created": "2026-11-05T10:00:00Z", "item": {
                "id": 33, "title": "Faixa Três", "duration": 180,
                "trackNumber": 3, "volumeNumber": 1,
                "artist": {"id": 102, "name": "Artista Beta"},
                "album": {"id": 2002, "title": "Álbum Dois", "cover": "cover-2002"}}},
            {"created": "2026-11-03T10:00:00Z", "item": {
                "id": 31, "title": "Faixa Um", "duration": 198,
                "trackNumber": 1, "volumeNumber": 1,
                "artist": {"id": 102, "name": "Artista Beta"},
                "album": {"id": 2002, "title": "Álbum Dois", "cover": "cover-2002"}}},
            {"created": "2026-11-07T10:00:00Z", "item": {
                "id": 11, "title": "Faixa Onze", "duration": 200,
                "trackNumber": 4, "volumeNumber": 1,
                "artist": {"id": 101, "name": "Artista Alfa"},
                "album": {"id": 2001, "title": "Álbum Um", "cover": "cover-2001"}}}
        ]
    });
    let albums = json!({
        "totalNumberOfItems": 1,
        "items": [
            {"created": "2026-11-01T10:00:00Z", "item": {
                "id": 2001, "title": "Álbum Um", "numberOfTracks": 12,
                "releaseDate": "2024-05-10", "cover": "cover-2001",
                "artist": {"id": 101, "name": "Artista Alfa"}}}
        ]
    });
    let base = json_server(vec![
        tracks.to_string(),
        albums.to_string(),
        "{}".to_string(),
        "{}".to_string(),
    ]);
    let harness = dispatcher_with_session(&base, path.clone());
    harness.dispatch(methods::LIBRARY_SYNC, &json!({})).unwrap();

    let page = harness
        .dispatch(methods::LIBRARY_RECENT_ALBUMS, &json!({}))
        .unwrap();
    assert_eq!(page["total"], 2);
    let items = page["items"].as_array().expect("items");

    let saved = &items[0];
    assert_eq!(saved["album"]["id"], "2001");
    assert_eq!(saved["album"]["type"], "album");
    assert_eq!(saved["album"]["title"], "Álbum Um");
    assert_eq!(saved["album"]["image_id"], "cover/2001");
    assert_eq!(saved["album_saved"], true);
    assert!(saved.get("tracks").is_none());

    let liked_only = &items[1];
    assert_eq!(liked_only["album"]["id"], "2002");
    assert_eq!(liked_only["album"]["title"], "Álbum Dois");
    assert_eq!(liked_only["album"]["subtitle"], "Artista Beta");
    assert_eq!(liked_only["album"]["image_id"], "cover/2002");
    assert_eq!(liked_only["album"]["saved"], false);
    assert_eq!(liked_only["album_saved"], false);
    assert!(saved["added_at"].as_u64() > liked_only["added_at"].as_u64());
    let ids: Vec<&str> = liked_only["tracks"]
        .as_array()
        .expect("tracks")
        .iter()
        .map(|track| track["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["31", "33"]);
    assert_eq!(liked_only["tracks"][0]["track_number"], 1);
    assert_eq!(liked_only["tracks"][0]["album_id"], "2002");

    let second = harness
        .dispatch(
            methods::LIBRARY_RECENT_ALBUMS,
            &json!({"limit": 1, "offset": 1}),
        )
        .unwrap();
    assert_eq!(second["total"], 2);
    assert_eq!(second["items"][0]["album"]["id"], "2002");
    let _ = std::fs::remove_file(path);
}

#[test]
fn status_marks_the_current_track_saved_from_the_library_mirror() {
    let path = temp_library_path("status-saved");
    {
        let library = talune_library::Library::open(&path).unwrap();
        library.mark_saved("track", "8", true).unwrap();
    }
    let harness = dispatcher_with_library(path.clone());
    harness
        .dispatch(methods::PLAY, &json!({"tracks": [7, 8], "index": 1}))
        .unwrap();
    let status = harness.dispatch(methods::STATUS, &Value::Null).unwrap();
    assert_eq!(status["track_id"], 8);
    assert_eq!(status.get("saved"), Some(&json!(true)));
    let _ = std::fs::remove_file(path);
}

#[test]
fn status_omits_saved_without_a_library_or_without_a_mark() {
    let bare = Harness::stopped();
    bare.dispatch(methods::PLAY, &json!({"tracks": [7]}))
        .unwrap();
    let status = bare.dispatch(methods::STATUS, &Value::Null).unwrap();
    assert!(status.get("saved").is_none());

    let path = temp_library_path("status-unsaved");
    let harness = dispatcher_with_library(path.clone());
    harness
        .dispatch(methods::PLAY, &json!({"tracks": [7]}))
        .unwrap();
    let status = harness.dispatch(methods::STATUS, &Value::Null).unwrap();
    assert!(status.get("saved").is_none());
    let _ = std::fs::remove_file(path);
}

#[test]
fn wire_event_marks_track_started_saved_from_the_library_mirror() {
    let path = temp_library_path("event-saved");
    {
        let library = talune_library::Library::open(&path).unwrap();
        library.mark_saved("track", "1", true).unwrap();
    }
    let harness = dispatcher_with_library(path.clone());
    let event = harness.dispatcher.wire_event(&started_event(1)).unwrap();
    assert_eq!(event.method, events::TRACK_STARTED);
    assert_eq!(event.params.get("saved"), Some(&json!(true)));

    let bare = Harness::stopped();
    let event = bare.dispatcher.wire_event(&started_event(1)).unwrap();
    assert_eq!(event.method, events::TRACK_STARTED);
    assert!(event.params.get("saved").is_none());
    let _ = std::fs::remove_file(path);
}

fn seed_scope_library(path: &std::path::Path) {
    let _ = talune_library::Library::open(path).unwrap();
    let conn = rusqlite::Connection::open(path).unwrap();
    for (kind, id, title, album, artist) in [
        ("track", "1", "Faixa Um", None, Some("9")),
        ("track", "2", "Faixa Dois", None, Some("9")),
        ("track", "3", "Faixa Três", None, Some("9")),
        ("track", "4", "Faixa Quatro", None, Some("9")),
        ("track", "5", "Faixa Cinco", None, Some("9")),
        ("track", "6", "Faixa Seis", None, Some("9")),
        ("artist", "9", "Artista", None, None),
        ("album", "7", "Álbum", None, None),
        ("playlist", "p-1", "Playlist", None, None),
    ]
    .iter()
    .map(
        |(kind, id, title, album, artist): &(&str, &str, &str, Option<&str>, Option<&str>)| {
            (*kind, *id, *title, *album, *artist)
        },
    ) {
        conn.execute(
            "INSERT INTO favorites (entity_type, entity_id, title, album_id, artist_id, created_ms, synced_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, 1)",
            rusqlite::params![kind, id, title, album, artist],
        )
        .unwrap();
    }
}

fn queue_snapshot(value: &Value) -> talune_protocol::payloads::QueueSnapshot {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
fn queue_shuffle_with_tracks_scope_shuffles_the_whole_collection() {
    let path = temp_library_path("scope-tracks");
    seed_scope_library(&path);
    let harness = dispatcher_with_library(path.clone());
    let first: Value = harness
        .dispatch(
            methods::QUEUE_SHUFFLE,
            &json!({"seed": 42, "scope": {"kind": "tracks"}}),
        )
        .unwrap();
    assert_eq!(first.get("seed"), Some(&json!(42)));
    assert_eq!(first.get("shuffled"), Some(&json!(true)));
    let mut sorted: Vec<i64> =
        serde_json::from_value(first.get("tracks").cloned().unwrap()).unwrap();
    sorted.sort_unstable();
    assert_eq!(sorted, vec![1, 2, 3, 4, 5, 6]);
    harness.poll(|| {
        queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap()).scope
            == Some(serde_json::from_value(json!({"kind": "tracks"})).unwrap())
    });
    let snapshot = queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap());
    assert_eq!(snapshot.seed, Some(42));
    assert_eq!(snapshot.shuffled, Some(true));
    assert_eq!(snapshot.index, 0);

    harness
        .dispatch(
            methods::QUEUE_SET,
            &json!({"tracks": [1, 2, 3, 4, 5, 6], "index": 0}),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            == Some(&json!([1, 2, 3, 4, 5, 6]))
    });
    let second: Value = harness
        .dispatch(
            methods::QUEUE_SHUFFLE,
            &json!({"seed": 42, "scope": {"kind": "tracks"}}),
        )
        .unwrap();
    assert_eq!(first, second);
    let _ = std::fs::remove_file(path);
}

#[test]
fn play_with_tracks_scope_mounts_the_collection() {
    let path = temp_library_path("scope-play");
    seed_scope_library(&path);
    let harness = dispatcher_with_library(path.clone());
    harness
        .dispatch(
            methods::PLAY,
            &json!({"tracks": [], "scope": {"kind": "tracks"}}),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            .and_then(|tracks| tracks.as_array())
            .is_some_and(|tracks| tracks.len() == 6)
    });
    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    let snapshot = queue_snapshot(&queue);
    assert_eq!(snapshot.index, 0);
    assert_eq!(
        snapshot.scope.as_ref().map(|scope| scope.kind.as_str()),
        Some("tracks")
    );
    let source = snapshot.source.expect("source");
    assert_eq!(source.kind, "library");
    let _ = std::fs::remove_file(path);
}

#[test]
fn queue_shuffle_rejects_an_invalid_scope() {
    let path = temp_library_path("scope-invalid");
    seed_scope_library(&path);
    let harness = dispatcher_with_library(path.clone());
    for params in [
        json!({"scope": {"kind": "mixes"}}),
        json!({"scope": {"kind": "tracks", "container": 9}}),
        json!({"scope": {"kind": "artists", "container": 404}}),
    ] {
        let error = harness
            .dispatch(methods::QUEUE_SHUFFLE, &params)
            .unwrap_err();
        assert!(
            error.code == error_codes::INVALID_REQUEST || error.code == error_codes::NOT_FOUND,
            "{}",
            error.code
        );
    }
    let playlists = harness
        .dispatch(
            methods::QUEUE_SHUFFLE,
            &json!({"scope": {"kind": "playlists"}}),
        )
        .unwrap_err();
    assert_eq!(playlists.code, error_codes::UNAUTHORIZED);
    let _ = std::fs::remove_file(path);
}

#[test]
fn scoped_shuffle_survives_a_restart_with_the_same_scope() {
    let path = temp_library_path("scope-restart");
    seed_scope_library(&path);
    let scope = {
        let harness = dispatcher_with_library(path.clone());
        harness
            .dispatch(
                methods::QUEUE_SHUFFLE,
                &json!({"seed": 11, "scope": {"kind": "tracks"}}),
            )
            .unwrap();
        harness.poll(|| {
            harness
                .dispatch(methods::QUEUE_GET, &Value::Null)
                .unwrap()
                .get("scope")
                .is_some()
        });
        queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap())
            .scope
            .expect("scope")
    };
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let harness = dispatcher_with_library(path.clone());
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("tracks")
            .and_then(|tracks| tracks.as_array())
            .is_some_and(|tracks| tracks.len() == 6)
    });
    let queue = harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap();
    let snapshot = queue_snapshot(&queue);
    assert_eq!(snapshot.seed, Some(11));
    assert_eq!(snapshot.shuffled, Some(true));
    assert_eq!(snapshot.scope, Some(scope));
    let _ = std::fs::remove_file(path);
}

#[test]
fn unshuffle_after_a_scoped_shuffle_keeps_the_current_track() {
    let path = temp_library_path("scope-unshuffle");
    seed_scope_library(&path);
    let harness = dispatcher_with_library(path.clone());
    harness
        .dispatch(
            methods::PLAY,
            &json!({"tracks": [], "scope": {"kind": "tracks"}}),
        )
        .unwrap();
    harness.poll(|| {
        harness
            .dispatch(methods::QUEUE_GET, &Value::Null)
            .unwrap()
            .get("scope")
            .is_some()
    });
    let before = queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap());
    let current = before.tracks[before.index];
    let result: talune_protocol::payloads::QueueUnshuffleResult = serde_json::from_value(
        harness
            .dispatch(methods::QUEUE_UNSHUFFLE, &Value::Null)
            .unwrap(),
    )
    .unwrap();
    let mut sorted = result.tracks.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(result.tracks[result.index], current);
    harness.poll(|| {
        queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap()).scope
            == before.scope
    });
    let after = queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap());
    assert_eq!(after.scope, before.scope);
    assert_eq!(after.shuffled, Some(false));
    let _ = std::fs::remove_file(path);
}

fn unique_library_path(tag: &str) -> std::path::PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "library-3c-{}-{}-{}.sqlite",
        std::process::id(),
        id,
        tag
    ))
}

fn recent_sibling_of(library: &std::path::Path) -> std::path::PathBuf {
    let name = library.file_name().unwrap().to_str().unwrap();
    let uid = name
        .strip_prefix("library-")
        .unwrap()
        .strip_suffix(".sqlite")
        .unwrap();
    library
        .parent()
        .unwrap()
        .join(format!("recent-plays-{uid}.json"))
}

fn seed_favorite(
    path: &std::path::Path,
    id: &str,
    title: &str,
    artist: &str,
    ms: i64,
    explicit: i64,
    isrc: Option<&str>,
) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute(
        "INSERT INTO favorites
           (entity_type, entity_id, title, subtitle, artist_id, created_ms,
            duration_ms, explicit, isrc, synced_at)
         VALUES ('track', ?1, ?2, ?3, '9', 1, ?4, ?5, ?6, 1)",
        rusqlite::params![id, title, artist, ms, explicit, isrc],
    )
    .unwrap();
}

#[test]
fn skip_occurrence_without_playback_is_a_noop_ok() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch("queue.skip_occurrence", &Value::Null)
            .unwrap(),
        json!({})
    );
}

#[test]
fn restore_round_trips_the_cleared_queue() {
    let harness = Harness::stopped();
    harness
        .dispatch(methods::QUEUE_SET, &json!({"tracks": [7, 8], "index": 1}))
        .unwrap();
    harness
        .dispatch(methods::QUEUE_SET, &json!({"tracks": [], "index": 0}))
        .unwrap();
    harness.poll(|| {
        queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap())
            .tracks
            .is_empty()
    });
    assert_eq!(
        harness.dispatch("queue.restore", &json!({})).unwrap(),
        json!({})
    );
    harness.poll(|| {
        queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap()).tracks
            == vec![7, 8]
    });
    let back = queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap());
    assert_eq!(back.tracks, vec![7, 8]);
    assert_eq!(back.index, 1);

    let error = harness.dispatch("queue.restore", &json!({})).unwrap_err();
    assert_eq!(error.code, error_codes::QUEUE_EMPTY);
}

#[test]
fn restore_without_a_stash_is_queue_empty() {
    let harness = Harness::stopped();
    let error = harness.dispatch("queue.restore", &json!({})).unwrap_err();
    assert_eq!(error.code, error_codes::QUEUE_EMPTY);
}

#[test]
fn a_new_queue_discards_the_stash() {
    let harness = Harness::stopped();
    harness
        .dispatch(methods::QUEUE_SET, &json!({"tracks": [1, 2], "index": 0}))
        .unwrap();
    harness
        .dispatch(methods::QUEUE_SET, &json!({"tracks": [], "index": 0}))
        .unwrap();
    harness.poll(|| {
        queue_snapshot(&harness.dispatch(methods::QUEUE_GET, &Value::Null).unwrap())
            .tracks
            .is_empty()
    });
    harness
        .dispatch(methods::QUEUE_SET, &json!({"tracks": [3], "index": 0}))
        .unwrap();
    let error = harness.dispatch("queue.restore", &json!({})).unwrap_err();
    assert_eq!(error.code, error_codes::QUEUE_EMPTY);
}

#[test]
fn block_and_unblock_validate_and_persist() {
    let path = unique_library_path("block");
    let harness = dispatcher_with_library(path.clone());
    assert_eq!(
        harness
            .dispatch("queue.block_artist", &json!({"artist_id": "42"}))
            .unwrap(),
        json!({})
    );
    let library = talune_library::Library::open(&path).unwrap();
    assert_eq!(library.load_blocked_artists().unwrap(), vec!["42"]);
    assert_eq!(
        harness
            .dispatch("queue.unblock_artist", &json!({"artist_id": "42"}))
            .unwrap(),
        json!({})
    );
    let library = talune_library::Library::open(&path).unwrap();
    assert!(library.load_blocked_artists().unwrap().is_empty());

    for method in ["queue.block_artist", "queue.unblock_artist"] {
        for params in [json!({}), json!({"artist_id": ""}), json!({"artist_id": 1})] {
            let error = harness.dispatch(method, &params).unwrap_err();
            assert_eq!(
                error.code,
                error_codes::INVALID_REQUEST,
                "{method} {params}"
            );
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn block_without_a_library_is_session_only_ok() {
    let harness = Harness::stopped();
    assert_eq!(
        harness
            .dispatch("queue.block_artist", &json!({"artist_id": "42"}))
            .unwrap(),
        json!({})
    );
    assert_eq!(
        harness
            .dispatch("queue.unblock_artist", &json!({"artist_id": "42"}))
            .unwrap(),
        json!({})
    );
}

#[test]
fn content_settings_round_trip_through_settings() {
    let path = unique_library_path("content");
    let harness = dispatcher_with_library(path.clone());
    let value: talune_protocol::payloads::SettingsValue = serde_json::from_value(
        harness
            .dispatch(
                methods::SETTINGS_SET,
                &json!({"key": "content.allow_explicit", "value": false}),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value.value, json!(false));
    let value: talune_protocol::payloads::SettingsValue = serde_json::from_value(
        harness
            .dispatch(
                methods::SETTINGS_GET,
                &json!({"key": "content.allow_explicit"}),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value.value, json!(false));

    harness
        .dispatch(
            methods::SETTINGS_SET,
            &json!({"key": "content.blocked_artists", "value": ["7", "9"]}),
        )
        .unwrap();
    let value: talune_protocol::payloads::SettingsValue = serde_json::from_value(
        harness
            .dispatch(
                methods::SETTINGS_GET,
                &json!({"key": "content.blocked_artists"}),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value.value, json!(["7", "9"]));

    for params in [
        json!({"key": "content.allow_explicit", "value": "no"}),
        json!({"key": "content.blocked_artists", "value": "7"}),
        json!({"key": "content.blocked_artists", "value": [""]}),
    ] {
        let error = harness
            .dispatch(methods::SETTINGS_SET, &params)
            .unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_REQUEST, "{params}");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn shuffle_dedupes_recordings_with_library_metadata() {
    let path = unique_library_path("dedupe");
    let harness = dispatcher_with_library(path.clone());
    seed_favorite(&path, "1", "Song", "Band", 200_000, 0, Some("X1"));
    seed_favorite(&path, "2", "Song", "Band", 200_000, 0, Some("X1"));
    seed_favorite(&path, "3", "Other", "Band", 200_000, 0, Some("X2"));
    harness
        .dispatch(
            methods::QUEUE_SET,
            &json!({"tracks": [1, 2, 3], "index": 0}),
        )
        .unwrap();
    let result: talune_protocol::payloads::QueueShuffleResult = serde_json::from_value(
        harness
            .dispatch(methods::QUEUE_SHUFFLE, &json!({"seed": 9}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result.tracks.len(), 2);
    assert!(result.tracks.contains(&3));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(recent_sibling_of(&path));
}

#[test]
fn track_started_is_recorded_as_a_recent_play() {
    let path = unique_library_path("recent");
    let harness = dispatcher_with_library(path.clone());
    harness.dispatcher.observe_player_event(&started_event(42));
    harness.dispatcher.observe_player_event(&started_event(43));
    let recent = recent_sibling_of(&path);
    let text = std::fs::read_to_string(&recent).unwrap();
    let stored: serde_json::Value = serde_json::from_str(&text).unwrap();
    let ids: Vec<i64> = stored["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["track_id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![42, 43]);
    assert_eq!(
        stored["entries"][0]["title"].as_str(),
        Some("Faixa"),
        "metadado do evento é guardado para o fallback"
    );
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(recent);
}
