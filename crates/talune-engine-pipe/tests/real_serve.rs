use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use talune_engine_pipe::session::Subscription;
use talune_engine_pipe::{
    channel, session, write_message, Client, ClientEvent, ClientHandle, Connector, FrameReader,
    Sink, Timing,
};
use talune_protocol::{error_codes, Event, Hello, Message, Peer, ProtocolError, Response};
use tokio::io::{duplex, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::task::JoinHandle;
use tokio::time::timeout;

const SESSION: &str = "talune-real-session";
const UNKNOWN_FAMILY: &str = "lado_escuro";

fn timing() -> Timing {
    Timing {
        hello: Duration::from_secs(1),
        request: Duration::from_millis(300),
        ping_every: Duration::from_secs(30),
        ping_within: Duration::from_secs(5),
        tick: Duration::from_millis(20),
        backoff_initial: Duration::from_millis(20),
        backoff_max: Duration::from_millis(100),
        shutdown_grace: Duration::from_secs(2),
        resync_retries: 3,
    }
}

fn server_capabilities() -> Vec<String> {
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

fn supported_family(family: &str) -> bool {
    session::KNOWN_FAMILIES.contains(&family)
}

fn snapshot_result(seq: u64) -> Value {
    json!({
        "session_id": SESSION,
        "seq": seq,
        "state": {
            "status": {"status": "Stopped", "position_ms": 0},
            "queue": {"tracks": [], "index": 0},
        },
        "capabilities": server_capabilities(),
    })
}

fn session_matches(params: &Value) -> bool {
    params.get("session_id").and_then(Value::as_str) == Some(SESSION)
}

fn invalid_request(id: u64) -> Message {
    Message::Response(Response::error(
        id,
        ProtocolError::new(error_codes::INVALID_REQUEST, error_codes::INVALID_REQUEST),
    ))
}

fn unsupported_method(id: u64) -> Message {
    Message::Response(Response::error(
        id,
        ProtocolError::new(
            error_codes::UNSUPPORTED_METHOD,
            error_codes::UNSUPPORTED_METHOD,
        ),
    ))
}

async fn emit<W>(writer: &mut W, seq: &mut u64, method: &str, params: Value)
where
    W: AsyncWrite + Unpin,
{
    *seq += 1;
    write_message(
        writer,
        &Message::Event(Event::with_seq(*seq, method, params)),
    )
    .await
    .expect("evento do servidor real");
}

async fn read_message<R>(reader: &mut FrameReader<BufReader<R>>) -> Option<Message>
where
    R: AsyncRead + Unpin,
{
    reader.next_message().await.expect("leitura do pipe")
}

async fn serve(stream: DuplexStream, seen: Arc<Mutex<Vec<String>>>) {
    let (read_half, mut writer) = tokio::io::split(stream);
    let mut reader = FrameReader::new(BufReader::new(read_half));
    write_message(
        &mut writer,
        &Message::Hello(Hello::server(
            Peer {
                name: "talune-real".to_owned(),
                version: "0.1.0".to_owned(),
                pid: None,
            },
            server_capabilities(),
        )),
    )
    .await
    .expect("hello do servidor real");
    loop {
        let Some(message) = read_message(&mut reader).await else {
            return;
        };
        if !matches!(message, Message::Hello(_)) {
            continue;
        }
        break;
    }
    let mut seq: u64 = 0;
    loop {
        let Some(message) = read_message(&mut reader).await else {
            return;
        };
        let Message::Request(request) = message else {
            continue;
        };
        seen.lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(request.method.clone());
        match request.method.as_str() {
            "session.open" => {
                write_message(
                    &mut writer,
                    &Message::Response(Response::ok(request.id, snapshot_result(seq))),
                )
                .await
                .expect("resposta de open");
            }
            "session.subscribe" => {
                if !session_matches(&request.params) {
                    write_message(&mut writer, &invalid_request(request.id))
                        .await
                        .expect("resposta de subscribe");
                    continue;
                }
                let families = request
                    .params
                    .get("families")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut accepted = Vec::new();
                let mut dropped = Vec::new();
                for family in families.iter().filter_map(Value::as_str) {
                    if supported_family(family) {
                        accepted.push(family.to_owned());
                    } else {
                        dropped.push(family.to_owned());
                    }
                }
                write_message(
                    &mut writer,
                    &Message::Response(Response::ok(
                        request.id,
                        json!({
                            "session_id": SESSION,
                            "accepted": accepted,
                            "dropped": dropped,
                        }),
                    )),
                )
                .await
                .expect("resposta de subscribe");
                for position in [100, 200, 300, 400, 500] {
                    emit(
                        &mut writer,
                        &mut seq,
                        "playback.state",
                        json!({"status": "Playing", "position_ms": position}),
                    )
                    .await;
                }
            }
            "session.resync" => {
                if !session_matches(&request.params) {
                    write_message(&mut writer, &invalid_request(request.id))
                        .await
                        .expect("resposta de resync");
                    continue;
                }
                let mut result = snapshot_result(seq);
                result["reason"] = Value::String("resync".to_owned());
                write_message(
                    &mut writer,
                    &Message::Response(Response::ok(request.id, result)),
                )
                .await
                .expect("resposta de resync");
            }
            "session.close" => {
                if !session_matches(&request.params) {
                    write_message(&mut writer, &invalid_request(request.id))
                        .await
                        .expect("resposta de close");
                    continue;
                }
                for position in [600, 700, 800] {
                    emit(
                        &mut writer,
                        &mut seq,
                        "position",
                        json!({"position_ms": position}),
                    )
                    .await;
                }
                write_message(
                    &mut writer,
                    &Message::Response(Response::ok(request.id, json!({"session_id": SESSION}))),
                )
                .await
                .expect("resposta de close");
                let _ = writer.shutdown().await;
                return;
            }
            "ping" => {
                write_message(
                    &mut writer,
                    &Message::Response(Response::ok(request.id, json!({"pong": true}))),
                )
                .await
                .expect("resposta de ping");
            }
            _ => {
                write_message(&mut writer, &unsupported_method(request.id))
                    .await
                    .expect("resposta de metodo desconhecido");
            }
        }
    }
}

#[derive(Clone, Default)]
struct DuplexConnector {
    seen: Arc<Mutex<Vec<String>>>,
}

impl DuplexConnector {
    fn requests_seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl Connector for DuplexConnector {
    type Stream = DuplexStream;

    async fn connect(&self) -> io::Result<DuplexStream> {
        let (client, server) = duplex(64 * 1024);
        tokio::spawn(serve(server, self.seen.clone()));
        Ok(client)
    }
}

struct Harness {
    handle: Option<ClientHandle>,
    events: UnboundedReceiver<ClientEvent>,
    task: JoinHandle<()>,
    connector: DuplexConnector,
}

impl Harness {
    fn start() -> Self {
        let connector = DuplexConnector::default();
        let (sender, events) = unbounded_channel();
        let sink: Sink = Box::new(move |event| {
            let _ = sender.send(event);
        });
        let (handle, commands) = channel();
        let task = tokio::spawn(
            Client::new(connector.clone())
                .with_timing(timing())
                .with_subscription(Subscription::only(["playback", "position", UNKNOWN_FAMILY]))
                .run(commands, sink),
        );
        Self {
            handle: Some(handle),
            events,
            task,
            connector,
        }
    }

    fn handle(&self) -> &ClientHandle {
        self.handle.as_ref().expect("handle do cliente")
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
                .expect("tempo de evento esgotado")
                .expect("canal de evento fechado");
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

fn event_seqs(events: &[ClientEvent]) -> Vec<u64> {
    events
        .iter()
        .filter_map(|event| match event {
            ClientEvent::Event { seq: Some(seq), .. } => Some(*seq),
            _ => None,
        })
        .collect()
}

fn has_gap(events: &[ClientEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, ClientEvent::Gap { .. }))
}

#[tokio::test]
async fn open_entrega_snapshot_e_subscribe_filtra_familia_desconhecida() {
    let mut harness = Harness::start();
    let seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Subscription { .. }))
        .await;

    let online = seen
        .iter()
        .find_map(|event| match event {
            ClientEvent::Online {
                mode,
                snapshot_seq,
                capabilities,
                session_id,
                ..
            } => Some((mode, snapshot_seq, capabilities, session_id)),
            _ => None,
        })
        .expect("cliente fica online");
    assert!(
        matches!(online.0, talune_engine_pipe::SessionMode::Session),
        "producao abre sessao, nao degrada para legado"
    );
    assert_eq!(
        online.1,
        &Some(0),
        "seq unico da sessao: open antes de qualquer evento retorna 0; fake mistura o contador do FakeDaemon com o da sessao"
    );
    assert!(
        online.2.iter().all(|capability| capability.starts_with("session.")),
        "hello de producao anuncia sessoes suportadas; fake anuncia capabilities::ALL de dominio junto"
    );
    assert!(online.3.is_some(), "open retorna session_id");

    let snapshot = seen
        .iter()
        .find_map(|event| match event {
            ClientEvent::Snapshot(snapshot) => Some(snapshot),
            _ => None,
        })
        .expect("open entrega snapshot");
    assert_eq!(snapshot.seq, 0, "snapshot do open carrega o seq da sessao");
    assert!(
        snapshot.state.get("status").is_some() && snapshot.state.get("queue").is_some(),
        "state do snapshot tem status e queue"
    );

    let outcome = seen
        .iter()
        .find_map(|event| match event {
            ClientEvent::Subscription { result } => Some(result),
            _ => None,
        })
        .expect("subscribe responde");
    assert_eq!(
        outcome.accepted,
        vec!["playback".to_owned(), "position".to_owned()],
        "producao aceita so familia conhecida"
    );
    assert_eq!(
        outcome.dropped,
        vec![UNKNOWN_FAMILY.to_owned()],
        "producao devolve familia desconhecida em dropped; fake aceita tudo com dropped vazio"
    );
}

#[tokio::test]
async fn seq_continuo_do_open_ate_close_com_dreno() {
    let mut harness = Harness::start();
    let mut seen = harness
        .collect_until(|event| matches!(event, ClientEvent::Event { seq: Some(5), .. }))
        .await;
    assert_eq!(
        event_seqs(&seen),
        vec![1, 2, 3, 4, 5],
        "eventos numerados pelo contador unico da sessao continuam o seq do open sem lacuna; fake observa seq do FakeDaemon e pode repetir ou saltar"
    );
    assert!(!has_gap(&seen), "sequencia continua nao emite Gap");

    harness.handle().shutdown("client_stopping");
    harness.close_commands();
    let drained = harness
        .collect_until(|event| matches!(event, ClientEvent::Stopped))
        .await;
    seen.extend(drained);

    assert_eq!(
        event_seqs(&seen),
        vec![1, 2, 3, 4, 5, 6, 7, 8],
        "close drena os eventos pendentes antes de Stopped"
    );
    assert!(!has_gap(&seen), "dreno do close nao cria lacuna");
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, ClientEvent::Lost | ClientEvent::Offline { .. })),
        "close limpo nao emite Lost nem Offline"
    );
    assert!(
        !harness
            .connector
            .requests_seen()
            .contains(&"session.resync".to_owned()),
        "sem lacuna o cliente nao pede resync"
    );
}
