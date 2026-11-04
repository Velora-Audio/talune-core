use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{json, Value};
use talune_protocol::fake::FakeDaemon;
use talune_protocol::{
    capabilities, error_codes, events, methods, Event, Hello, Message, Peer, ProtocolError,
    Request, Response,
};
use tokio::io::{duplex, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::Notify;
use tokio::time::{sleep_until, Instant};

use crate::connector::Connector;
use crate::session;
use crate::wire::{write_message, FrameReader};

const DUPLEX_BYTES: usize = 64 * 1024;
const SESSION_ID: &str = "talune-fake-session";
#[cfg_attr(not(feature = "fake"), allow(dead_code))]
const DEFAULT_LOGIN_SECS: u64 = 12;

#[cfg_attr(not(feature = "fake"), allow(dead_code))]
#[derive(Clone, Debug)]
pub enum Outcome {
    Complete,
    Fail(String),
}

#[derive(Clone, Debug)]
pub struct AutoLogin {
    pub after: Duration,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Default)]
pub struct FakeConfig {
    pub auto_login: Option<AutoLogin>,
}

impl FakeConfig {
    #[cfg(feature = "fake")]
    pub fn from_env() -> Self {
        let after = std::env::var("TALUNE_FAKE_LOGIN_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(DEFAULT_LOGIN_SECS);
        let outcome = match std::env::var("TALUNE_FAKE_LOGIN_OUTCOME").ok().as_deref() {
            None | Some("ok") | Some("") => Outcome::Complete,
            Some(reason) => Outcome::Fail(reason.to_owned()),
        };
        Self {
            auto_login: Some(AutoLogin {
                after: Duration::from_secs(after),
                outcome,
            }),
        }
    }
}

struct Shared {
    daemon: Mutex<FakeDaemon>,
    config: FakeConfig,
    capabilities: Mutex<Vec<String>>,
    session_enabled: AtomicBool,
    next_seq: AtomicU64,
    muted: Mutex<HashSet<String>>,
    seen: Mutex<Vec<String>>,
    outbox: Mutex<VecDeque<Message>>,
    wake: Notify,
    kill: Notify,
    generation: AtomicU64,
    drop_next_event: AtomicBool,
    duplicate_next_event: AtomicBool,
    close_after: AtomicBool,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn server_hello(&self) -> Message {
        let capabilities = self.server_capabilities();
        Message::Hello(Hello::server(
            Peer {
                name: "talune-fake".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                pid: None,
            },
            capabilities,
        ))
    }

    fn server_capabilities(&self) -> Vec<String> {
        let mut values = locked(&self.capabilities).clone();
        if self.session_enabled.load(Ordering::SeqCst) {
            values.extend(
                session::CLIENT_CAPABILITIES
                    .iter()
                    .map(|capability| (*capability).to_owned()),
            );
        }
        values
    }

    fn bump_seq(&self) -> u64 {
        self.next_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn observe_seq(&self, seq: u64) {
        let _ = self
            .next_seq
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                (current < seq).then_some(seq)
            });
    }

    fn current_seq(&self) -> u64 {
        self.next_seq.load(Ordering::SeqCst)
    }

    fn snapshot(&self) -> Value {
        let mut daemon = locked(&self.daemon);
        let status = daemon.handle(Message::Request(Request::new(
            0,
            methods::STATUS,
            json!({}),
        )));
        let queue = daemon.handle(Message::Request(Request::new(
            0,
            methods::QUEUE_GET,
            json!({}),
        )));
        json!({
            "status": first_result(status),
            "queue": first_result(queue),
        })
    }
}

fn first_result(replies: Vec<Message>) -> Value {
    replies
        .into_iter()
        .find_map(|message| match message {
            Message::Response(response) => response.result,
            Message::Event(_) | Message::Hello(_) | Message::Request(_) => None,
        })
        .unwrap_or(Value::Null)
}

pub struct FakeConnector {
    shared: Arc<Shared>,
}

#[derive(Clone)]
pub struct FakeControl {
    shared: Arc<Shared>,
}

impl FakeConnector {
    pub fn new(config: FakeConfig) -> (Self, FakeControl) {
        let shared = Arc::new(Shared {
            daemon: Mutex::new(FakeDaemon::new()),
            config,
            capabilities: Mutex::new(
                capabilities::ALL
                    .iter()
                    .map(|capability| (*capability).to_owned())
                    .collect(),
            ),
            session_enabled: AtomicBool::new(true),
            next_seq: AtomicU64::new(0),
            muted: Mutex::new(HashSet::new()),
            seen: Mutex::new(Vec::new()),
            outbox: Mutex::new(VecDeque::new()),
            wake: Notify::new(),
            kill: Notify::new(),
            generation: AtomicU64::new(0),
            drop_next_event: AtomicBool::new(false),
            duplicate_next_event: AtomicBool::new(false),
            close_after: AtomicBool::new(false),
        });
        (
            Self {
                shared: shared.clone(),
            },
            FakeControl { shared },
        )
    }
}

impl Default for FakeConnector {
    fn default() -> Self {
        Self::new(FakeConfig::default()).0
    }
}

impl Connector for FakeConnector {
    type Stream = DuplexStream;

    async fn connect(&self) -> std::io::Result<DuplexStream> {
        let (client, server) = duplex(DUPLEX_BYTES);
        tokio::spawn(serve(server, self.shared.clone()));
        Ok(client)
    }
}

impl FakeControl {
    pub fn complete_login(&self) {
        let messages = locked(&self.shared.daemon).complete_login();
        self.push(messages);
    }

    pub fn fail_login(&self, reason: &str) {
        let messages = locked(&self.shared.daemon).fail_login(reason);
        self.push(messages);
    }

    pub fn disconnect(&self) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.kill.notify_waiters();
    }

    pub fn shutdown(&self, reason: &str) {
        locked(&self.shared.outbox).push_back(Message::Event(Event::new(
            session::events::SHUTDOWN,
            json!({
                "session_id": SESSION_ID,
                "reason": reason,
                "retryable": false,
            }),
        )));
        self.shared.close_after.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }

    pub fn emit(&self, method: &str, params: Value) {
        locked(&self.shared.outbox).push_back(Message::Event(Event::new(method, params)));
        self.shared.wake.notify_one();
    }

    pub fn skip_events(&self, count: u64) {
        self.shared.next_seq.fetch_add(count, Ordering::SeqCst);
    }

    pub fn mute(&self, method: &str) {
        locked(&self.shared.muted).insert(method.to_owned());
    }

    pub fn set_capabilities(&self, values: &[&str]) {
        *locked(&self.shared.capabilities) =
            values.iter().map(|value| (*value).to_owned()).collect();
    }

    pub fn set_session(&self, enabled: bool) {
        self.shared.session_enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn drop_next_event(&self) {
        self.shared.drop_next_event.store(true, Ordering::SeqCst);
    }

    pub fn duplicate_next_event(&self) {
        self.shared
            .duplicate_next_event
            .store(true, Ordering::SeqCst);
    }

    pub fn requests_seen(&self) -> Vec<String> {
        locked(&self.shared.seen).clone()
    }

    pub fn session_id(&self) -> &'static str {
        SESSION_ID
    }

    fn push(&self, messages: Vec<Message>) {
        locked(&self.shared.outbox).extend(messages);
        self.shared.wake.notify_one();
    }
}

async fn serve(stream: DuplexStream, shared: Arc<Shared>) {
    let mine = shared.generation.load(Ordering::SeqCst);
    let (read_half, mut writer) = tokio::io::split(stream);
    let mut reader = FrameReader::new(BufReader::new(read_half));
    locked(&shared.outbox).clear();
    shared.next_seq.store(0, Ordering::SeqCst);
    shared.close_after.store(false, Ordering::SeqCst);
    if write_message(&mut writer, &shared.server_hello())
        .await
        .is_err()
    {
        return;
    }
    let mut greeted = false;
    let mut scheduled: Option<Instant> = None;
    loop {
        if shared.generation.load(Ordering::SeqCst) != mine {
            return;
        }
        let timer = async {
            match scheduled {
                Some(deadline) => sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let outgoing: Vec<Message> = tokio::select! {
            incoming = reader.next_message() => {
                let Ok(Some(message)) = incoming else { return };
                if !greeted {
                    if !matches!(message, Message::Hello(_)) {
                        return;
                    }
                    greeted = true;
                    continue;
                }
                match message {
                    Message::Request(request) => handle_request(&shared, request),
                    _ => Vec::new(),
                }
            }
            _ = shared.wake.notified() => locked(&shared.outbox).drain(..).collect(),
            _ = shared.kill.notified() => {
                if shared.generation.load(Ordering::SeqCst) != mine {
                    return;
                }
                continue;
            }
            _ = timer => {
                scheduled = None;
                let Some(auto) = &shared.config.auto_login else { continue };
                let mut daemon = locked(&shared.daemon);
                match &auto.outcome {
                    Outcome::Complete => daemon.complete_login(),
                    Outcome::Fail(reason) => daemon.fail_login(reason),
                }
            }
        };
        for message in outgoing {
            let message = prepare_outgoing(&shared, message);
            if write_message(&mut writer, &message).await.is_err() {
                return;
            }
        }
        if shared.close_after.swap(false, Ordering::SeqCst) {
            let _ = writer.shutdown().await;
            return;
        }
    }
}

fn prepare_outgoing(shared: &Shared, message: Message) -> Message {
    let Message::Event(mut event) = message else {
        return message;
    };
    match event.seq {
        Some(seq) => shared.observe_seq(seq),
        None => event.seq = Some(shared.bump_seq()),
    }
    Message::Event(event)
}

fn handle_request(shared: &Shared, request: Request) -> Vec<Message> {
    let method = request.method.clone();
    locked(&shared.seen).push(method.clone());
    if locked(&shared.muted).contains(&method) {
        return Vec::new();
    }
    if method.starts_with("session.") {
        return handle_session(shared, request);
    }
    let replies = locked(&shared.daemon).handle(Message::Request(request));
    let mut output = Vec::new();
    for reply in replies {
        let Message::Event(mut event) = reply else {
            output.push(reply);
            continue;
        };
        match event.seq {
            Some(seq) => shared.observe_seq(seq),
            None => event.seq = Some(shared.bump_seq()),
        }
        if shared.drop_next_event.swap(false, Ordering::SeqCst) {
            continue;
        }
        output.push(Message::Event(event.clone()));
        if shared.duplicate_next_event.swap(false, Ordering::SeqCst) {
            output.push(Message::Event(event));
        }
    }
    output
}

fn handle_session(shared: &Shared, request: Request) -> Vec<Message> {
    if !shared.session_enabled.load(Ordering::SeqCst) {
        return vec![Message::Response(error_response(
            request.id,
            error_codes::UNSUPPORTED_METHOD,
        ))];
    }
    let id = request.id;
    match request.method.as_str() {
        session::methods::OPEN => {
            let seq = shared.current_seq();
            let state = shared.snapshot();
            vec![Message::Response(Response::ok(
                id,
                json!({
                    "session_id": SESSION_ID,
                    "seq": seq,
                    "state": state,
                    "capabilities": session::CLIENT_CAPABILITIES,
                }),
            ))]
        }
        session::methods::SUBSCRIBE => {
            if !matches_session(&request.params) {
                return vec![Message::Response(error_response(
                    id,
                    error_codes::INVALID_REQUEST,
                ))];
            }
            let families = request
                .params
                .get("families")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            vec![Message::Response(Response::ok(
                id,
                json!({
                    "session_id": SESSION_ID,
                    "accepted": families,
                    "dropped": [],
                }),
            ))]
        }
        session::methods::RESYNC => {
            if !matches_session(&request.params) {
                return vec![Message::Response(error_response(
                    id,
                    error_codes::INVALID_REQUEST,
                ))];
            }
            let seq = shared.current_seq();
            let state = shared.snapshot();
            vec![Message::Response(Response::ok(
                id,
                json!({
                    "session_id": SESSION_ID,
                    "seq": seq,
                    "state": state,
                    "reason": "resync",
                }),
            ))]
        }
        session::methods::CLOSE => {
            if !matches_session(&request.params) {
                return vec![Message::Response(error_response(
                    id,
                    error_codes::INVALID_REQUEST,
                ))];
            }
            shared.close_after.store(true, Ordering::SeqCst);
            vec![Message::Response(Response::ok(
                id,
                json!({"session_id": SESSION_ID}),
            ))]
        }
        _ => vec![Message::Response(error_response(
            id,
            error_codes::UNSUPPORTED_METHOD,
        ))],
    }
}

fn matches_session(params: &Value) -> bool {
    params.get("session_id").and_then(Value::as_str) == Some(SESSION_ID)
}

fn error_response(id: u64, code: &str) -> Response {
    Response::error(id, ProtocolError::new(code, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_daemon_answers_catalog_home_with_a_page() {
        let mut daemon = FakeDaemon::new();
        let replies = daemon.handle(Message::Request(Request::new(
            1,
            methods::CATALOG_HOME,
            json!({"limit": 20}),
        )));
        let Some(Message::Response(response)) = replies.first() else {
            panic!("esperava response");
        };
        let page: talune_protocol::payloads::CatalogPage =
            serde_json::from_value(response.result.clone().expect("resultado")).expect("página");
        assert!(page.sections.len() >= 3);
        assert!(page.images.is_some());
    }

    #[test]
    fn snapshot_carries_status_and_queue() {
        let (_connector, control) = FakeConnector::new(FakeConfig::default());
        let snapshot = control.shared.snapshot();
        assert!(snapshot.get("status").is_some());
        assert!(snapshot.get("queue").is_some());
    }

    #[test]
    fn event_families_match_the_session_subscription() {
        assert_eq!(session::family_of(events::AUTH_CHANGED), "auth");
        assert_eq!(session::family_of(events::POSITION), "position");
    }
}
