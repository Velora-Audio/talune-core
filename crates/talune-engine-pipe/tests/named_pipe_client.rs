#![cfg(windows)]

use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use talune_engine_pipe::{
    channel, write_message, Client, ClientEvent, ClientHandle, Connector, FrameReader, Sink, Timing,
};
use talune_protocol::{error_codes, Event, Hello, Message, Peer, ProtocolError, Request, Response};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const SESSION: &str = "talune-test-session";
static NEXT_PIPE: AtomicUsize = AtomicUsize::new(0);

fn pipe_name() -> String {
    let index = NEXT_PIPE.fetch_add(1, Ordering::SeqCst);
    let pid = std::process::id();
    format!(r"\\.\pipe\talune-test-{pid}-{index}")
}

fn timing() -> Timing {
    Timing {
        hello: Duration::from_secs(1),
        request: Duration::from_millis(150),
        ping_every: Duration::from_secs(30),
        ping_within: Duration::from_secs(5),
        tick: Duration::from_millis(20),
        backoff_initial: Duration::from_millis(20),
        backoff_max: Duration::from_millis(100),
        shutdown_grace: Duration::from_secs(2),
        resync_retries: 3,
    }
}

fn capabilities() -> Vec<String> {
    [
        "session.v1",
        "session.snapshot.v1",
        "session.resync.v1",
        "session.subscribe.v1",
        "session.shutdown.v1",
    ]
    .iter()
    .map(|value| (*value).to_owned())
    .collect()
}

fn server_hello() -> Message {
    Message::Hello(Hello::server(
        Peer {
            name: "talune-test-server".to_owned(),
            version: "0.1.0".to_owned(),
            pid: None,
        },
        capabilities(),
    ))
}

fn open_result(seq: u64) -> Value {
    json!({
        "session_id": SESSION,
        "seq": seq,
        "state": {
            "status": {"status": "Stopped", "position_ms": 0},
            "queue": {"tracks": [], "index": 0},
        },
        "capabilities": capabilities(),
    })
}

fn subscribe_result(request: &Request) -> Value {
    let families = request
        .params
        .get("families")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    json!({
        "session_id": SESSION,
        "accepted": families,
        "dropped": [],
    })
}

async fn greet<R, W>(reader: &mut FrameReader<BufReader<R>>, writer: &mut W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    write_message(writer, &server_hello())
        .await
        .expect("server hello");
    loop {
        if let Message::Hello(_) = read_message(reader).await.expect("client hello") {
            return;
        }
    }
}

async fn read_message<R>(reader: &mut FrameReader<BufReader<R>>) -> io::Result<Message>
where
    R: AsyncRead + Unpin,
{
    match reader.next_message().await? {
        Some(message) => Ok(message),
        None => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "pipe closed")),
    }
}

async fn read_request<R>(reader: &mut FrameReader<BufReader<R>>) -> io::Result<Request>
where
    R: AsyncRead + Unpin,
{
    loop {
        if let Message::Request(request) = read_message(reader).await? {
            return Ok(request);
        }
    }
}

async fn open_session<R, W>(
    reader: &mut FrameReader<BufReader<R>>,
    writer: &mut W,
    seq: u64,
) -> io::Result<Request>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let open = read_request(reader).await?;
    write_message(
        writer,
        &Message::Response(Response::ok(open.id, open_result(seq))),
    )
    .await?;
    Ok(open)
}

async fn subscribe_session<R, W>(
    reader: &mut FrameReader<BufReader<R>>,
    writer: &mut W,
) -> io::Result<Request>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let subscribe = read_request(reader).await?;
    write_message(
        writer,
        &Message::Response(Response::ok(subscribe.id, subscribe_result(&subscribe))),
    )
    .await?;
    Ok(subscribe)
}

fn start_server<H, F>(name: String, handler: H) -> JoinHandle<()>
where
    H: Fn(usize, NamedPipeServer) -> F + Clone + Send + 'static,
    F: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut first = true;
        let mut index = 0;
        loop {
            let mut options = ServerOptions::new();
            options.max_instances(4);
            if first {
                options.first_pipe_instance(true);
            }
            let server = match options.create(&name) {
                Ok(server) => server,
                Err(_) => return,
            };
            first = false;
            if server.connect().await.is_err() {
                return;
            }
            let handler = handler.clone();
            let connection = index;
            index += 1;
            tokio::spawn(handler(connection, server));
        }
    })
}

#[derive(Clone)]
struct TestConnector {
    name: String,
}

impl Connector for TestConnector {
    type Stream = NamedPipeClient;

    async fn connect(&self) -> io::Result<NamedPipeClient> {
        ClientOptions::new().open(&self.name)
    }
}

struct Harness {
    handle: Option<ClientHandle>,
    events: UnboundedReceiver<ClientEvent>,
    task: JoinHandle<()>,
}

impl Harness {
    fn start(name: String) -> Self {
        let (sender, events) = unbounded_channel();
        let sink: Sink = Box::new(move |event| {
            let _ = sender.send(event);
        });
        let (handle, commands) = channel();
        let task = tokio::spawn(
            Client::new(TestConnector { name })
                .with_timing(timing())
                .run(commands, sink),
        );
        Self {
            handle: Some(handle),
            events,
            task,
        }
    }

    fn handle(&self) -> &ClientHandle {
        self.handle.as_ref().expect("client handle")
    }

    fn close_commands(&mut self) {
        self.handle = None;
    }

    async fn collect_until(
        &mut self,
        predicate: impl Fn(&ClientEvent) -> bool,
    ) -> Vec<ClientEvent> {
        let mut seen = Vec::new();
        loop {
            let event = timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            let done = predicate(&event);
            seen.push(event);
            if done {
                return seen;
            }
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn handshake_delivers_the_snapshot_before_events() {
    let name = pipe_name();
    let _server = start_server(name.clone(), |_, server| async move {
        let (read_half, mut writer) = tokio::io::split(server);
        let mut reader = FrameReader::new(BufReader::new(read_half));
        greet(&mut reader, &mut writer).await;
        open_session(&mut reader, &mut writer, 4)
            .await
            .expect("open");
        subscribe_session(&mut reader, &mut writer)
            .await
            .expect("subscribe");
        write_message(
            &mut writer,
            &Message::Event(Event::with_seq(
                5,
                "playback.state",
                json!({"status": "Playing"}),
            )),
        )
        .await
        .expect("first event");
        write_message(
            &mut writer,
            &Message::Event(Event::with_seq(6, "position", json!({"position_ms": 12}))),
        )
        .await
        .expect("second event");
        sleep(Duration::from_secs(1)).await;
    });

    let mut harness = Harness::start(name);
    let seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Event { seq: Some(6), .. }))
        .await;

    let snapshot = seen
        .iter()
        .position(|event| matches!(event, ClientEvent::Snapshot(_)))
        .expect("snapshot");
    let first_event = seen
        .iter()
        .position(|event| matches!(event, ClientEvent::Event { .. }))
        .expect("event");
    assert!(snapshot < first_event);
    assert!(seen.iter().any(|event| matches!(
        event,
        ClientEvent::Online {
            mode: talune_engine_pipe::SessionMode::Session,
            snapshot_seq: Some(4),
            ..
        }
    )));
    assert!(seen.iter().any(|event| matches!(
        event,
        ClientEvent::Snapshot(snapshot) if snapshot.seq == 4
    )));
}

#[tokio::test]
async fn an_open_timeout_reconnects_instead_of_going_legacy() {
    let name = pipe_name();
    let _server = start_server(name.clone(), |connection, server| async move {
        let (read_half, mut writer) = tokio::io::split(server);
        let mut reader = FrameReader::new(BufReader::new(read_half));
        greet(&mut reader, &mut writer).await;
        if connection == 0 {
            let open = read_request(&mut reader).await.expect("open");
            sleep(Duration::from_millis(400)).await;
            let _ = write_message(
                &mut writer,
                &Message::Response(Response::ok(open.id, open_result(0))),
            )
            .await;
            sleep(Duration::from_secs(30)).await;
            return;
        }
        open_session(&mut reader, &mut writer, 0)
            .await
            .expect("open");
        subscribe_session(&mut reader, &mut writer)
            .await
            .expect("subscribe");
        write_message(
            &mut writer,
            &Message::Event(Event::with_seq(
                1,
                "playback.state",
                json!({"status": "Playing"}),
            )),
        )
        .await
        .expect("event");
        sleep(Duration::from_secs(1)).await;
    });

    let mut harness = Harness::start(name);
    let seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Snapshot(_)))
        .await;

    assert!(seen.iter().any(|event| matches!(
        event,
        ClientEvent::Degraded {
            reason: talune_engine_pipe::DegradeReason::OpenTimeout
        }
    )));
    assert!(!seen.iter().any(|event| matches!(
        event,
        ClientEvent::Online {
            mode: talune_engine_pipe::SessionMode::Legacy,
            ..
        }
    )));
    assert!(seen.iter().any(|event| matches!(
        event,
        ClientEvent::Online {
            mode: talune_engine_pipe::SessionMode::Session,
            ..
        }
    )));
}

#[tokio::test]
async fn a_subscribe_timeout_reconnects_and_subscribes_again() {
    let name = pipe_name();
    let first_subscribes = Arc::new(AtomicUsize::new(0));
    let counter = first_subscribes.clone();
    let _server = start_server(name.clone(), move |connection, server| {
        let counter = counter.clone();
        async move {
            let (read_half, mut writer) = tokio::io::split(server);
            let mut reader = FrameReader::new(BufReader::new(read_half));
            greet(&mut reader, &mut writer).await;
            if connection == 0 {
                let open = read_request(&mut reader).await.expect("open");
                write_message(
                    &mut writer,
                    &Message::Response(Response::ok(open.id, open_result(0))),
                )
                .await
                .expect("open response");
                loop {
                    let Ok(request) = read_request(&mut reader).await else {
                        return;
                    };
                    match request.method.as_str() {
                        "session.subscribe" => {
                            counter.fetch_add(1, Ordering::SeqCst);
                        }
                        "session.close" => return,
                        "ping" => {
                            let _ = write_message(
                                &mut writer,
                                &Message::Response(Response::ok(request.id, json!({"pong": true}))),
                            )
                            .await;
                        }
                        _ => {}
                    }
                }
            }
            open_session(&mut reader, &mut writer, 0)
                .await
                .expect("open");
            subscribe_session(&mut reader, &mut writer)
                .await
                .expect("subscribe");
            write_message(
                &mut writer,
                &Message::Event(Event::with_seq(
                    1,
                    "playback.state",
                    json!({"status": "Playing"}),
                )),
            )
            .await
            .expect("event");
            sleep(Duration::from_secs(1)).await;
        }
    });

    let mut harness = Harness::start(name);
    let seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Subscription { .. }))
        .await;

    assert!(first_subscribes.load(Ordering::SeqCst) >= 2);
    assert!(seen.iter().any(|event| matches!(
        event,
        ClientEvent::Degraded {
            reason: talune_engine_pipe::DegradeReason::SubscribeTimeout
        }
    )));
    assert!(seen.iter().any(|event| matches!(event, ClientEvent::Lost)));
}

#[tokio::test]
async fn a_client_close_drains_pending_events() {
    let name = pipe_name();
    let _server = start_server(name.clone(), |_, server| async move {
        let (read_half, mut writer) = tokio::io::split(server);
        let mut reader = FrameReader::new(BufReader::new(read_half));
        greet(&mut reader, &mut writer).await;
        open_session(&mut reader, &mut writer, 0)
            .await
            .expect("open");
        subscribe_session(&mut reader, &mut writer)
            .await
            .expect("subscribe");
        loop {
            let Ok(request) = read_request(&mut reader).await else {
                return;
            };
            match request.method.as_str() {
                "session.close" => {
                    for seq in 1..=50 {
                        write_message(
                            &mut writer,
                            &Message::Event(Event::with_seq(
                                seq,
                                "position",
                                json!({"position_ms": seq}),
                            )),
                        )
                        .await
                        .expect("pending event");
                    }
                    write_message(
                        &mut writer,
                        &Message::Response(Response::ok(
                            request.id,
                            json!({"session_id": SESSION}),
                        )),
                    )
                    .await
                    .expect("close response");
                    let _ = writer.shutdown().await;
                    return;
                }
                "ping" => {
                    let _ = write_message(
                        &mut writer,
                        &Message::Response(Response::ok(request.id, json!({"pong": true}))),
                    )
                    .await;
                }
                _ => {}
            }
        }
    });

    let mut harness = Harness::start(name);
    harness
        .collect_until(|event| matches!(event, ClientEvent::Snapshot(_)))
        .await;
    harness.handle().shutdown("client_stopping");
    harness.close_commands();
    let seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Stopped))
        .await;

    let delivered = seen
        .iter()
        .filter(|event| matches!(event, ClientEvent::Event { .. }))
        .count();
    assert_eq!(delivered, 50);
    assert!(!seen.iter().any(|event| matches!(event, ClientEvent::Lost)));
}

#[tokio::test]
async fn a_subscribe_rejection_closes_and_reconnects() {
    let name = pipe_name();
    let subscribes = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let subscribe_count = subscribes.clone();
    let close_count = closes.clone();
    let _server = start_server(name.clone(), move |connection, server| {
        let counter = subscribe_count.clone();
        let closed = close_count.clone();
        async move {
            let (read_half, mut writer) = tokio::io::split(server);
            let mut reader = FrameReader::new(BufReader::new(read_half));
            greet(&mut reader, &mut writer).await;
            if connection == 0 {
                let open = read_request(&mut reader).await.expect("open");
                write_message(
                    &mut writer,
                    &Message::Response(Response::ok(open.id, open_result(0))),
                )
                .await
                .expect("open response");
                let subscribe = read_request(&mut reader).await.expect("subscribe");
                counter.fetch_add(1, Ordering::SeqCst);
                write_message(
                    &mut writer,
                    &Message::Response(Response::error(
                        subscribe.id,
                        ProtocolError::new(
                            error_codes::INVALID_REQUEST,
                            error_codes::INVALID_REQUEST,
                        ),
                    )),
                )
                .await
                .expect("subscribe rejection");
                loop {
                    let Ok(request) = read_request(&mut reader).await else {
                        return;
                    };
                    match request.method.as_str() {
                        "session.close" => {
                            closed.fetch_add(1, Ordering::SeqCst);
                            let _ = write_message(
                                &mut writer,
                                &Message::Response(Response::ok(
                                    request.id,
                                    json!({"session_id": SESSION}),
                                )),
                            )
                            .await;
                            return;
                        }
                        "ping" => {
                            let _ = write_message(
                                &mut writer,
                                &Message::Response(Response::ok(request.id, json!({"pong": true}))),
                            )
                            .await;
                        }
                        _ => {}
                    }
                }
            }
            open_session(&mut reader, &mut writer, 0)
                .await
                .expect("open");
            subscribe_session(&mut reader, &mut writer)
                .await
                .expect("subscribe");
            counter.fetch_add(1, Ordering::SeqCst);
            write_message(
                &mut writer,
                &Message::Event(Event::with_seq(
                    1,
                    "playback.state",
                    json!({"status": "Playing"}),
                )),
            )
            .await
            .expect("event");
            sleep(Duration::from_secs(1)).await;
        }
    });

    let mut harness = Harness::start(name);
    let seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Subscription { .. }))
        .await;

    assert!(subscribes.load(Ordering::SeqCst) >= 2);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(seen.iter().any(|event| matches!(
        event,
        ClientEvent::Degraded {
            reason: talune_engine_pipe::DegradeReason::SubscribeRejected(_)
        }
    )));
    assert!(seen.iter().any(|event| matches!(event, ClientEvent::Lost)));
}

#[tokio::test]
async fn a_client_close_drains_a_large_burst_repeatedly() {
    for _ in 0..3 {
        let name = pipe_name();
        let _server = start_server(name.clone(), |_, server| async move {
            let (read_half, mut writer) = tokio::io::split(server);
            let mut reader = FrameReader::new(BufReader::new(read_half));
            greet(&mut reader, &mut writer).await;
            open_session(&mut reader, &mut writer, 0)
                .await
                .expect("open");
            subscribe_session(&mut reader, &mut writer)
                .await
                .expect("subscribe");
            loop {
                let Ok(request) = read_request(&mut reader).await else {
                    return;
                };
                match request.method.as_str() {
                    "session.close" => {
                        for seq in 1..=200 {
                            write_message(
                                &mut writer,
                                &Message::Event(Event::with_seq(
                                    seq,
                                    "position",
                                    json!({"position_ms": seq}),
                                )),
                            )
                            .await
                            .expect("pending event");
                        }
                        write_message(
                            &mut writer,
                            &Message::Response(Response::ok(
                                request.id,
                                json!({"session_id": SESSION}),
                            )),
                        )
                        .await
                        .expect("close response");
                        let _ = writer.shutdown().await;
                        return;
                    }
                    "ping" => {
                        let _ = write_message(
                            &mut writer,
                            &Message::Response(Response::ok(request.id, json!({"pong": true}))),
                        )
                        .await;
                    }
                    _ => {}
                }
            }
        });

        let mut harness = Harness::start(name);
        harness
            .collect_until(|event| matches!(event, ClientEvent::Snapshot(_)))
            .await;
        harness.handle().shutdown("client_stopping");
        harness.close_commands();
        let seen = harness
            .collect_until(|event| matches!(event, ClientEvent::Stopped))
            .await;

        let delivered = seen
            .iter()
            .filter(|event| matches!(event, ClientEvent::Event { .. }))
            .count();
        assert_eq!(delivered, 200);
        assert!(!seen.iter().any(|event| matches!(event, ClientEvent::Lost)));
    }
}

#[tokio::test]
async fn a_drop_in_the_middle_of_a_frame_is_lost() {
    let name = pipe_name();
    let _server = start_server(name.clone(), |connection, server| async move {
        if connection > 0 {
            return;
        }
        let (read_half, mut writer) = tokio::io::split(server);
        let mut reader = FrameReader::new(BufReader::new(read_half));
        greet(&mut reader, &mut writer).await;
        open_session(&mut reader, &mut writer, 0)
            .await
            .expect("open");
        subscribe_session(&mut reader, &mut writer)
            .await
            .expect("subscribe");
        writer
            .write_all(b"{\"type\":\"event\",\"method\":\"playback.state\"")
            .await
            .expect("partial frame");
        writer.flush().await.expect("flush");
        let _ = writer.shutdown().await;
    });

    let mut harness = Harness::start(name);
    let seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Offline { .. }))
        .await;

    assert!(seen.iter().any(|event| matches!(event, ClientEvent::Lost)));
}
