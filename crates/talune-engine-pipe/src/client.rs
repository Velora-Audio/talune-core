use std::collections::{HashMap, VecDeque};
use std::io;
use std::time::Duration;

use serde_json::{json, Value};
use talune_protocol::{methods, Event, Message, Peer, ProtocolVersion, Request, Response};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::{interval_at, sleep_until, timeout, timeout_at, Instant};

use crate::connector::Connector;
use crate::session::{self, Negotiated, SessionId, Snapshot, SubscribeOutcome, Subscription};
use crate::wire::{write_message, FrameReader};

const SUBSCRIBE_ATTEMPTS: usize = 3;

pub type Sink = Box<dyn Fn(ClientEvent) + Send + Sync>;

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub hello: Duration,
    pub request: Duration,
    pub ping_every: Duration,
    pub ping_within: Duration,
    pub tick: Duration,
    pub backoff_initial: Duration,
    pub backoff_max: Duration,
    pub shutdown_grace: Duration,
    pub resync_retries: usize,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            hello: Duration::from_secs(5),
            request: Duration::from_secs(10),
            ping_every: Duration::from_secs(10),
            ping_within: Duration::from_secs(5),
            tick: Duration::from_secs(1),
            backoff_initial: Duration::from_millis(250),
            backoff_max: Duration::from_secs(5),
            shutdown_grace: Duration::from_secs(5),
            resync_retries: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMode {
    Session,
    Legacy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RejectReason {
    Offline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DegradeReason {
    ServerWithoutSession,
    OpenRejected(String),
    OpenTimeout,
    SubscribeRejected(String),
    SubscribeTimeout,
    SnapshotInvalid,
    ResyncUnsupported,
    ResyncFailed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    Connecting,
    Online {
        protocol_minor: u16,
        capabilities: Vec<String>,
        session_id: Option<SessionId>,
        mode: SessionMode,
        snapshot_seq: Option<u64>,
    },
    Degraded {
        reason: DegradeReason,
    },
    Offline {
        retry_in: Duration,
    },
    Outdated,
    Lost,
    Stopped,
    Snapshot(Snapshot),
    Event {
        seq: Option<u64>,
        method: String,
        params: Value,
    },
    Gap {
        expected: u64,
        received: u64,
    },
    Response {
        request: Request,
        response: Response,
    },
    RequestTimeout {
        request: Request,
    },
    RequestRejected {
        request: Request,
        reason: RejectReason,
    },
    Subscription {
        result: SubscribeOutcome,
    },
    ShuttingDown {
        session_id: Option<SessionId>,
        reason: String,
        retryable: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClientCommand {
    Request { method: String, params: Value },
    Resync,
    Shutdown { reason: String },
}

#[derive(Clone)]
pub struct ClientHandle {
    commands: UnboundedSender<ClientCommand>,
}

impl ClientHandle {
    pub fn request(&self, method: impl Into<String>, params: Value) {
        let _ = self.commands.send(ClientCommand::Request {
            method: method.into(),
            params,
        });
    }

    pub fn resync(&self) {
        let _ = self.commands.send(ClientCommand::Resync);
    }

    pub fn shutdown(&self, reason: impl Into<String>) {
        let _ = self.commands.send(ClientCommand::Shutdown {
            reason: reason.into(),
        });
    }

    pub fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }
}

pub fn channel() -> (ClientHandle, UnboundedReceiver<ClientCommand>) {
    let (sender, receiver) = unbounded_channel();
    (ClientHandle { commands: sender }, receiver)
}

pub struct Client<C> {
    connector: C,
    timing: Timing,
    subscription: Subscription,
    peer: Peer,
}

impl<C: Connector> Client<C> {
    pub fn new(connector: C) -> Self {
        Self {
            connector,
            timing: Timing::default(),
            subscription: Subscription::all(),
            peer: Peer {
                name: "talune-engine-pipe".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                pid: Some(std::process::id()),
            },
        }
    }

    pub fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }

    pub fn with_subscription(mut self, subscription: Subscription) -> Self {
        self.subscription = subscription;
        self
    }

    pub fn with_peer(mut self, peer: Peer) -> Self {
        self.peer = peer;
        self
    }

    pub async fn run(self, mut commands: UnboundedReceiver<ClientCommand>, sink: Sink) {
        let mut backoff = self.timing.backoff_initial;
        loop {
            if self.reject_queued(&mut commands, &sink) {
                emit(&sink, ClientEvent::Stopped);
                return;
            }
            emit(&sink, ClientEvent::Connecting);
            match self.attempt(&mut commands, &sink).await {
                Ended::Clean => {
                    emit(&sink, ClientEvent::Stopped);
                    return;
                }
                Ended::Outdated => emit(&sink, ClientEvent::Outdated),
                Ended::Offline { was_online } => {
                    if was_online {
                        backoff = self.timing.backoff_initial;
                        emit(&sink, ClientEvent::Lost);
                    }
                    emit(&sink, ClientEvent::Offline { retry_in: backoff });
                }
            }
            if self.wait_rejecting(&mut commands, &sink, backoff).await {
                emit(&sink, ClientEvent::Stopped);
                return;
            }
            backoff = (backoff * 2).min(self.timing.backoff_max);
        }
    }

    fn reject_queued(&self, commands: &mut UnboundedReceiver<ClientCommand>, sink: &Sink) -> bool {
        while let Ok(command) = commands.try_recv() {
            if self.reject(command, sink) {
                return true;
            }
        }
        false
    }

    async fn wait_rejecting(
        &self,
        commands: &mut UnboundedReceiver<ClientCommand>,
        sink: &Sink,
        wait: Duration,
    ) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            tokio::select! {
                _ = sleep_until(deadline) => return false,
                command = commands.recv() => match command {
                    None => return true,
                    Some(command) => if self.reject(command, sink) {
                        return true;
                    },
                },
            }
        }
    }

    fn reject(&self, command: ClientCommand, sink: &Sink) -> bool {
        match command {
            ClientCommand::Request { method, params } => {
                emit(
                    sink,
                    ClientEvent::RequestRejected {
                        request: Request::new(0, method, params),
                        reason: RejectReason::Offline,
                    },
                );
                false
            }
            ClientCommand::Resync => false,
            ClientCommand::Shutdown { .. } => true,
        }
    }

    async fn attempt(&self, commands: &mut UnboundedReceiver<ClientCommand>, sink: &Sink) -> Ended {
        let Ok(stream) = self.connector.connect().await else {
            return Ended::Offline { was_online: false };
        };
        let (read_half, mut writer) = tokio::io::split(stream);
        let mut reader = FrameReader::new(BufReader::new(read_half));
        let server = match timeout(self.timing.hello, reader.next_message()).await {
            Ok(Ok(Some(Message::Hello(hello)))) => hello,
            Ok(Ok(Some(Message::Response(response))))
                if response.id == 0 && response.error.is_some() =>
            {
                return Ended::Outdated;
            }
            _ => return Ended::Offline { was_online: false },
        };
        if !ProtocolVersion::CURRENT.is_compatible_with(server.protocol) {
            return Ended::Outdated;
        }
        let hello = session::client_hello(self.peer.clone());
        if write_message(&mut writer, &Message::Hello(hello))
            .await
            .is_err()
        {
            return Ended::Offline { was_online: false };
        }
        let negotiated = Negotiated::between(&server.capabilities, &client_capabilities());
        let mut link = Link::new(
            writer,
            negotiated,
            server.protocol.minor,
            self.subscription.clone(),
            self.timing,
        );
        if !link.negotiated.has_session() {
            emit(
                sink,
                ClientEvent::Degraded {
                    reason: DegradeReason::ServerWithoutSession,
                },
            );
            self.emit_online(&mut link, &server.capabilities, sink);
            return self.online(reader, link, commands, sink).await;
        }
        let parameters = session::open_params(&self.peer, &link.negotiated);
        let response = match self
            .request(
                &mut reader,
                &mut link,
                session::methods::OPEN,
                parameters,
                self.timing.request,
            )
            .await
        {
            Ok(response) => response,
            Err(RequestFailure::Timeout) => {
                emit(
                    sink,
                    ClientEvent::Degraded {
                        reason: DegradeReason::OpenTimeout,
                    },
                );
                return Ended::Offline { was_online: false };
            }
            Err(RequestFailure::Transport) => return Ended::Offline { was_online: false },
        };
        if let Some(error) = response.error {
            emit(
                sink,
                ClientEvent::Degraded {
                    reason: DegradeReason::OpenRejected(error.code),
                },
            );
            self.emit_online(&mut link, &server.capabilities, sink);
            return self.online(reader, link, commands, sink).await;
        }
        let opened = match session::parse_opened(response.result.unwrap_or(Value::Null)) {
            Ok(opened) => opened,
            Err(_) => {
                emit(
                    sink,
                    ClientEvent::Degraded {
                        reason: DegradeReason::SnapshotInvalid,
                    },
                );
                self.emit_online(&mut link, &server.capabilities, sink);
                return self.online(reader, link, commands, sink).await;
            }
        };
        link.session = Some(opened.snapshot.session_id.clone());
        link.last_seq = Some(opened.snapshot.seq);
        self.emit_online(&mut link, &server.capabilities, sink);
        let snapshot = opened.snapshot.clone();
        self.emit_snapshot(sink, snapshot);
        if link.negotiated.has_subscribe() {
            let Some(session_id) = link.session.clone() else {
                return Ended::Offline { was_online: false };
            };
            let mut attempts = 0;
            loop {
                let parameters = session::subscribe_params(&session_id, &self.subscription);
                match self
                    .request(
                        &mut reader,
                        &mut link,
                        session::methods::SUBSCRIBE,
                        parameters,
                        self.timing.request,
                    )
                    .await
                {
                    Ok(response) if response.error.is_none() => {
                        match session::parse_subscribed(
                            &response.result.unwrap_or(Value::Null),
                            &session_id,
                        ) {
                            Ok(result) => {
                                emit(sink, ClientEvent::Subscription { result });
                                break;
                            }
                            Err(_) => {
                                emit(
                                    sink,
                                    ClientEvent::Degraded {
                                        reason: DegradeReason::SubscribeRejected(
                                            "invalid_response".into(),
                                        ),
                                    },
                                );
                                self.close_link(&mut link).await;
                                return Ended::Offline { was_online: true };
                            }
                        }
                    }
                    Ok(response) => {
                        emit(
                            sink,
                            ClientEvent::Degraded {
                                reason: DegradeReason::SubscribeRejected(
                                    response
                                        .error
                                        .map(|error| error.code)
                                        .unwrap_or_else(|| "invalid_response".into()),
                                ),
                            },
                        );
                        self.close_link(&mut link).await;
                        return Ended::Offline { was_online: true };
                    }
                    Err(RequestFailure::Timeout) => {
                        attempts += 1;
                        if attempts >= SUBSCRIBE_ATTEMPTS {
                            emit(
                                sink,
                                ClientEvent::Degraded {
                                    reason: DegradeReason::SubscribeTimeout,
                                },
                            );
                            self.close_link(&mut link).await;
                            return Ended::Offline { was_online: true };
                        }
                    }
                    Err(RequestFailure::Transport) => {
                        return Ended::Offline { was_online: true };
                    }
                }
            }
        }
        self.online(reader, link, commands, sink).await
    }

    async fn close_link<W>(&self, link: &mut Link<W>)
    where
        W: AsyncWrite + Unpin,
    {
        let Some(session_id) = link.session.clone() else {
            return;
        };
        let parameters = session::close_params(&session_id, "client_reconnecting");
        let _ = link
            .send_internal(Internal::Close, session::methods::CLOSE, parameters)
            .await;
    }

    fn emit_online<W>(&self, link: &mut Link<W>, capabilities: &[String], sink: &Sink) {
        emit(
            sink,
            ClientEvent::Online {
                protocol_minor: link.protocol_minor,
                capabilities: capabilities.to_vec(),
                session_id: link.session.clone(),
                mode: if link.session.is_some() {
                    SessionMode::Session
                } else {
                    SessionMode::Legacy
                },
                snapshot_seq: link.last_seq,
            },
        );
    }

    fn emit_snapshot(&self, sink: &Sink, snapshot: Snapshot) {
        emit(sink, ClientEvent::Snapshot(snapshot));
    }

    async fn request<R, W>(
        &self,
        reader: &mut FrameReader<BufReader<R>>,
        link: &mut Link<W>,
        method: &str,
        params: Value,
        within: Duration,
    ) -> Result<Response, RequestFailure>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let id = link.next_id();
        if write_message(
            &mut link.writer,
            &Message::Request(Request::new(id, method, params)),
        )
        .await
        .is_err()
        {
            return Err(RequestFailure::Transport);
        }
        let deadline = Instant::now() + within;
        loop {
            let frame = timeout_at(deadline, reader.next_message())
                .await
                .map_err(|_| RequestFailure::Timeout)?;
            match frame {
                Ok(Some(Message::Response(response))) if response.id == id => {
                    return Ok(response);
                }
                Ok(Some(Message::Event(event))) => link.deferred.push_back(event),
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return Err(RequestFailure::Transport),
            }
        }
    }

    async fn online<R, W>(
        &self,
        mut reader: FrameReader<BufReader<R>>,
        mut link: Link<W>,
        commands: &mut UnboundedReceiver<ClientCommand>,
        sink: &Sink,
    ) -> Ended
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        while let Some(event) = link.deferred.pop_front() {
            if self.on_event(&mut link, event, sink).await.is_err() {
                return self.transport_ended(&link);
            }
        }
        let mut ticker = interval_at(Instant::now() + self.timing.tick, self.timing.tick);
        let mut commands_open = true;
        loop {
            tokio::select! {
                frame = reader.next_message() => match frame {
                    Ok(Some(Message::Response(response))) => {
                        if self.on_response(&mut link, response, sink) {
                            return Ended::Clean;
                        }
                    }
                    Ok(Some(Message::Event(event))) => {
                        if self.on_event(&mut link, event, sink).await.is_err() {
                            return self.transport_ended(&link);
                        }
                    }
                    Ok(Some(Message::Hello(_))) | Ok(Some(Message::Request(_))) => {}
                    Ok(None) | Err(_) => return self.transport_ended(&link),
                },
                command = commands.recv(), if commands_open => match command {
                    None => {
                        commands_open = false;
                        if !link.closing {
                            return Ended::Clean;
                        }
                    }
                    Some(command) => match self.dispatch(&mut link, command, sink).await {
                        Ok(true) => return Ended::Clean,
                        Ok(false) => {}
                        Err(_) => return self.transport_ended(&link),
                    },
                },
                _ = ticker.tick() => match self.housekeeping(&mut link, sink).await {
                    Ok(true) => return Ended::Clean,
                    Ok(false) => {}
                    Err(_) => return self.transport_ended(&link),
                },
            }
        }
    }

    fn transport_ended<W>(&self, link: &Link<W>) -> Ended {
        if link.closing || link.shutdown_announced {
            Ended::Clean
        } else {
            Ended::Offline { was_online: true }
        }
    }

    async fn on_event<W>(&self, link: &mut Link<W>, event: Event, sink: &Sink) -> io::Result<()>
    where
        W: AsyncWrite + Unpin,
    {
        if event.method == session::events::SHUTDOWN {
            let Ok(shutdown) = session::parse_shutdown(&event) else {
                return Ok(());
            };
            if shutdown
                .session_id
                .as_ref()
                .is_some_and(|session_id| link.session.as_ref() != Some(session_id))
            {
                return Ok(());
            }
            emit(
                sink,
                ClientEvent::ShuttingDown {
                    session_id: shutdown.session_id,
                    reason: shutdown.reason,
                    retryable: shutdown.retryable,
                },
            );
            link.shutdown_announced = true;
            link.shutdown_deadline = Some(Instant::now() + self.timing.shutdown_grace);
            return Ok(());
        }
        if link.shutdown_announced {
            return Ok(());
        }
        if link.awaiting_resync {
            return Ok(());
        }
        let seq = event.seq;
        if let (Some(last), Some(current)) = (link.last_seq, seq) {
            if current <= last {
                return Ok(());
            }
            if current > last + 1 {
                emit(
                    sink,
                    ClientEvent::Gap {
                        expected: last + 1,
                        received: current,
                    },
                );
                if link.session.is_some() && link.negotiated.has_resync() {
                    link.awaiting_resync = true;
                    link.resync_attempts = 0;
                    link.resync_received = Some(current);
                    link.resync_due = Some(Instant::now());
                    self.send_resync(link).await?;
                    return Ok(());
                }
                if link.session.is_some() && !link.resync_unavailable {
                    link.resync_unavailable = true;
                    emit(
                        sink,
                        ClientEvent::Degraded {
                            reason: DegradeReason::ResyncUnsupported,
                        },
                    );
                }
                link.last_seq = Some(current);
                return Ok(());
            }
        }
        if let Some(seq) = seq {
            link.last_seq = Some(seq);
        }
        if !link.subscription.allows(&event.method) {
            return Ok(());
        }
        emit(
            sink,
            ClientEvent::Event {
                seq,
                method: event.method,
                params: event.params,
            },
        );
        Ok(())
    }

    async fn send_resync<W>(&self, link: &mut Link<W>) -> io::Result<()>
    where
        W: AsyncWrite + Unpin,
    {
        let Some(session_id) = link.session.clone() else {
            return Ok(());
        };
        let parameters = session::resync_params(&session_id, link.last_seq, link.resync_received);
        link.send_internal(Internal::Resync, session::methods::RESYNC, parameters)
            .await?;
        link.resync_attempts += 1;
        link.resync_due = Some(Instant::now() + self.timing.request);
        Ok(())
    }

    fn fail_resync<W>(&self, link: &mut Link<W>, sink: &Sink) {
        if link.resync_attempts < self.timing.resync_retries {
            link.resync_due = Some(Instant::now());
            return;
        }
        link.awaiting_resync = false;
        link.resync_due = None;
        link.resync_unavailable = true;
        link.last_seq = None;
        emit(
            sink,
            ClientEvent::Degraded {
                reason: DegradeReason::ResyncFailed,
            },
        );
    }

    fn on_response<W>(&self, link: &mut Link<W>, response: Response, sink: &Sink) -> bool
    where
        W: AsyncWrite + Unpin,
    {
        if let Some(pending) = link.pending.remove(&response.id) {
            emit(
                sink,
                ClientEvent::Response {
                    request: pending.request,
                    response,
                },
            );
            return false;
        }
        let Some(internal) = link.internal.remove(&response.id) else {
            return false;
        };
        match internal {
            Internal::Ping => link.ping = None,
            Internal::Close => return true,
            Internal::Resync => {
                if response.error.is_some() {
                    self.fail_resync(link, sink);
                    return false;
                }
                let parsed = session::parse_resynced(response.result.unwrap_or(Value::Null));
                match parsed {
                    Ok(snapshot) if link.session.as_ref() == Some(&snapshot.session_id) => {
                        link.last_seq = Some(snapshot.seq);
                        link.awaiting_resync = false;
                        link.resync_due = None;
                        link.resync_attempts = 0;
                        link.resync_received = None;
                        self.emit_snapshot(sink, snapshot);
                    }
                    Ok(_) | Err(_) => self.fail_resync(link, sink),
                }
            }
        }
        false
    }

    async fn housekeeping<W>(&self, link: &mut Link<W>, sink: &Sink) -> io::Result<bool>
    where
        W: AsyncWrite + Unpin,
    {
        let now = Instant::now();
        let expired: Vec<u64> = link
            .pending
            .iter()
            .filter(|(_, pending)| pending.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(pending) = link.pending.remove(&id) {
                emit(
                    sink,
                    ClientEvent::RequestTimeout {
                        request: pending.request,
                    },
                );
            }
        }
        if link.awaiting_resync && link.resync_due.is_some_and(|deadline| deadline <= now) {
            if link.resync_attempts >= self.timing.resync_retries {
                self.fail_resync(link, sink);
            } else {
                self.send_resync(link).await?;
            }
        }
        if link.closing && link.close_deadline.is_some_and(|deadline| deadline <= now) {
            return Ok(true);
        }
        if link.shutdown_announced
            && link
                .shutdown_deadline
                .is_some_and(|deadline| deadline <= now)
        {
            return Ok(true);
        }
        if link.ping.is_some_and(|(_, deadline)| deadline <= now) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if link.ping.is_none() && now >= link.ping_due {
            let id = link
                .send_internal(Internal::Ping, methods::PING, json!({}))
                .await?;
            link.ping = Some((id, now + self.timing.ping_within));
            link.ping_due = now + self.timing.ping_every;
        }
        Ok(false)
    }

    async fn dispatch<W>(
        &self,
        link: &mut Link<W>,
        command: ClientCommand,
        sink: &Sink,
    ) -> io::Result<bool>
    where
        W: AsyncWrite + Unpin,
    {
        if link.closing {
            return Ok(false);
        }
        match command {
            ClientCommand::Request { method, params } => {
                link.send_external(method, params).await?;
                Ok(false)
            }
            ClientCommand::Resync => {
                if link.session.is_some() {
                    if link.negotiated.has_resync() {
                        link.awaiting_resync = true;
                        link.resync_attempts = 0;
                        link.resync_received = None;
                        link.resync_due = Some(Instant::now());
                        self.send_resync(link).await?;
                    } else if !link.resync_unavailable {
                        link.resync_unavailable = true;
                        emit(
                            sink,
                            ClientEvent::Degraded {
                                reason: DegradeReason::ResyncUnsupported,
                            },
                        );
                    }
                }
                Ok(false)
            }
            ClientCommand::Shutdown { reason } => {
                if let Some(session_id) = link.session.clone() {
                    let parameters = session::close_params(&session_id, &reason);
                    link.send_internal(Internal::Close, session::methods::CLOSE, parameters)
                        .await?;
                    link.closing = true;
                    link.close_deadline = Some(Instant::now() + link.close_grace);
                    return Ok(false);
                }
                Ok(true)
            }
        }
    }
}

fn client_capabilities() -> Vec<String> {
    session::CLIENT_CAPABILITIES
        .iter()
        .map(|capability| (*capability).to_owned())
        .collect()
}

fn emit(sink: &Sink, event: ClientEvent) {
    sink(event);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeConfig, FakeConnector, FakeControl};
    use crate::session::{SnapshotReason, Subscription};
    use std::time::Duration;
    use tokio::time::timeout;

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

    struct Harness {
        handle: ClientHandle,
        events: UnboundedReceiver<ClientEvent>,
        control: FakeControl,
    }

    impl Harness {
        fn start() -> Self {
            Self::with(|_| {})
        }

        fn with(configure: impl FnOnce(&FakeControl)) -> Self {
            let (connector, control) = FakeConnector::new(FakeConfig::default());
            configure(&control);
            let (sender, events) = unbounded_channel();
            let sink: Sink = Box::new(move |event| {
                let _ = sender.send(event);
            });
            let (handle, commands) = channel();
            tokio::spawn(
                Client::new(connector)
                    .with_timing(timing())
                    .run(commands, sink),
            );
            Self {
                handle,
                events,
                control,
            }
        }

        async fn next(&mut self) -> ClientEvent {
            timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed")
        }

        async fn wait_for(&mut self, predicate: impl Fn(&ClientEvent) -> bool) -> Vec<ClientEvent> {
            let mut seen = Vec::new();
            loop {
                let event = self.next().await;
                let done = predicate(&event);
                seen.push(event);
                if done {
                    return seen;
                }
            }
        }
    }

    fn snapshot(events: &[ClientEvent]) -> &crate::session::Snapshot {
        events
            .iter()
            .find_map(|event| match event {
                ClientEvent::Snapshot(snapshot) => Some(snapshot),
                _ => None,
            })
            .expect("snapshot")
    }

    fn has_event(events: &[ClientEvent], method: &str) -> bool {
        events.iter().any(|event| {
            matches!(event, ClientEvent::Event { method: received, .. } if received == method)
        })
    }

    #[tokio::test]
    async fn session_opens_with_a_snapshot_on_connect() {
        let mut harness = Harness::start();
        let events = harness
            .wait_for(|event| matches!(event, ClientEvent::Subscription { .. }))
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::Online {
                mode: SessionMode::Session,
                snapshot_seq: Some(_),
                session_id: Some(_),
                ..
            }
        )));
        let snapshot = snapshot(&events).clone();
        assert_eq!(snapshot.reason, SnapshotReason::Connect);
        assert!(snapshot.state.get("status").is_some());
        assert!(snapshot.state.get("queue").is_some());
        assert!(harness
            .control
            .requests_seen()
            .contains(&session::methods::SUBSCRIBE.to_owned()));
    }

    #[tokio::test]
    async fn a_seq_gap_requests_a_resync_snapshot() {
        let mut harness = Harness::start();
        harness
            .wait_for(|event| matches!(event, ClientEvent::Snapshot(_)))
            .await;
        harness.control.skip_events(1);
        harness
            .control
            .emit("playback.state", json!({"status": "Playing"}));
        let events = harness
            .wait_for(|event| {
                matches!(event, ClientEvent::Snapshot(snapshot) if snapshot.reason == SnapshotReason::Resync)
            })
            .await;
        assert!(events
            .iter()
            .any(|event| matches!(event, ClientEvent::Gap { .. })));
        assert!(!has_event(&events, "playback.state"));
        assert!(harness
            .control
            .requests_seen()
            .contains(&session::methods::RESYNC.to_owned()));
    }

    #[tokio::test]
    async fn an_announced_shutdown_is_clean() {
        let mut harness = Harness::start();
        harness
            .wait_for(|event| matches!(event, ClientEvent::Online { .. }))
            .await;
        harness.control.shutdown("engine_stopping");
        let events = harness
            .wait_for(|event| matches!(event, ClientEvent::Stopped))
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::ShuttingDown {
                reason,
                retryable: false,
                ..
            } if reason == "engine_stopping"
        )));
        assert!(!events
            .iter()
            .any(|event| matches!(event, ClientEvent::Lost | ClientEvent::Offline { .. })));
    }

    #[tokio::test]
    async fn an_unannounced_drop_is_lost() {
        let mut harness = Harness::start();
        harness
            .wait_for(|event| matches!(event, ClientEvent::Online { .. }))
            .await;
        harness.control.disconnect();
        let events = harness
            .wait_for(|event| matches!(event, ClientEvent::Lost))
            .await;
        assert!(!events
            .iter()
            .any(|event| matches!(event, ClientEvent::ShuttingDown { .. })));
    }

    #[tokio::test]
    async fn a_server_without_session_capability_degrades_to_legacy() {
        let mut harness = Harness::with(|control| control.set_session(false));
        let events = harness
            .wait_for(|event| matches!(event, ClientEvent::Online { .. }))
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::Online {
                mode: SessionMode::Legacy,
                session_id: None,
                ..
            }
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::Degraded {
                reason: DegradeReason::ServerWithoutSession
            }
        )));
        assert!(!harness
            .control
            .requests_seen()
            .contains(&session::methods::OPEN.to_owned()));
    }

    #[tokio::test]
    async fn an_unanswered_open_reconnects_instead_of_going_legacy() {
        let mut harness = Harness::with(|control| control.mute(session::methods::OPEN));
        let events = harness
            .wait_for(|event| matches!(event, ClientEvent::Offline { .. }))
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::Degraded {
                reason: DegradeReason::OpenTimeout
            }
        )));
        assert!(!events.iter().any(|event| matches!(
            event,
            ClientEvent::Online {
                mode: SessionMode::Legacy,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn requests_round_trip_with_the_original_request() {
        let mut harness = Harness::start();
        harness
            .wait_for(|event| matches!(event, ClientEvent::Snapshot(_)))
            .await;
        harness.handle.request("status", json!({}));
        let events = harness
            .wait_for(|event| matches!(event, ClientEvent::Response { .. }))
            .await;
        let request = events
            .iter()
            .find_map(|event| match event {
                ClientEvent::Response { request, response } => Some((request, response)),
                _ => None,
            })
            .expect("response");
        assert_eq!(request.0.method, "status");
        assert!(request.1.error.is_none());
        assert!(request.1.result.is_some());
    }

    #[tokio::test]
    async fn subscription_drops_unwanted_families() {
        let (connector, control) = FakeConnector::new(FakeConfig::default());
        let (sender, mut events) = unbounded_channel();
        let sink: Sink = Box::new(move |event| {
            let _ = sender.send(event);
        });
        let (handle, commands) = channel();
        tokio::spawn(
            Client::new(connector)
                .with_timing(timing())
                .with_subscription(Subscription::only(["playback"]))
                .run(commands, sink),
        );
        let _handle = handle;
        let mut seen = Vec::new();
        loop {
            let event = timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            let done = matches!(event, ClientEvent::Snapshot(_));
            seen.push(event);
            if done {
                break;
            }
        }
        control.emit("position", json!({"position_ms": 12}));
        control.emit("playback.state", json!({"status": "Playing"}));
        loop {
            let event = timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("event timeout")
                .expect("event channel closed");
            let done = matches!(
                &event,
                ClientEvent::Event { method, .. } if method == "playback.state"
            );
            seen.push(event);
            if done {
                break;
            }
        }
        assert!(has_event(&seen, "playback.state"));
        assert!(!has_event(&seen, "position"));
    }

    #[tokio::test]
    async fn a_manual_shutdown_stops_the_client() {
        let mut harness = Harness::start();
        harness
            .wait_for(|event| matches!(event, ClientEvent::Online { .. }))
            .await;
        harness.handle.shutdown("client_stopping");
        let events = harness
            .wait_for(|event| matches!(event, ClientEvent::Stopped))
            .await;
        assert!(!events
            .iter()
            .any(|event| matches!(event, ClientEvent::Lost)));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !harness
            .control
            .requests_seen()
            .contains(&session::methods::CLOSE.to_owned())
        {
            assert!(Instant::now() < deadline, "close was not sent");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

enum Ended {
    Clean,
    Offline { was_online: bool },
    Outdated,
}

enum RequestFailure {
    Timeout,
    Transport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Internal {
    Ping,
    Resync,
    Close,
}

struct Pending {
    request: Request,
    deadline: Instant,
}

struct Link<W> {
    writer: W,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    internal: HashMap<u64, Internal>,
    deferred: VecDeque<Event>,
    negotiated: Negotiated,
    protocol_minor: u16,
    subscription: Subscription,
    session: Option<SessionId>,
    last_seq: Option<u64>,
    awaiting_resync: bool,
    resync_attempts: usize,
    resync_received: Option<u64>,
    resync_due: Option<Instant>,
    resync_unavailable: bool,
    ping: Option<(u64, Instant)>,
    ping_due: Instant,
    shutdown_announced: bool,
    shutdown_deadline: Option<Instant>,
    closing: bool,
    close_deadline: Option<Instant>,
    close_grace: Duration,
    request_timeout: Duration,
}

impl<W> Link<W> {
    fn new(
        writer: W,
        negotiated: Negotiated,
        protocol_minor: u16,
        subscription: Subscription,
        timing: Timing,
    ) -> Self {
        Self {
            writer,
            next_id: 1,
            pending: HashMap::new(),
            internal: HashMap::new(),
            deferred: VecDeque::new(),
            negotiated,
            protocol_minor,
            subscription,
            session: None,
            last_seq: None,
            awaiting_resync: false,
            resync_attempts: 0,
            resync_received: None,
            resync_due: None,
            resync_unavailable: false,
            ping: None,
            ping_due: Instant::now() + timing.ping_every,
            shutdown_announced: false,
            shutdown_deadline: None,
            closing: false,
            close_deadline: None,
            close_grace: timing.shutdown_grace,
            request_timeout: timing.request,
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

impl<W: AsyncWrite + Unpin> Link<W> {
    async fn send_external(&mut self, method: String, params: Value) -> io::Result<()> {
        let id = self.next_id();
        let request = Request::new(id, method, params);
        self.pending.insert(
            id,
            Pending {
                request: request.clone(),
                deadline: Instant::now() + self.request_timeout,
            },
        );
        write_message(&mut self.writer, &Message::Request(request)).await
    }

    async fn send_internal(
        &mut self,
        internal: Internal,
        method: &str,
        params: Value,
    ) -> io::Result<u64> {
        let id = self.next_id();
        self.internal.insert(id, internal);
        write_message(
            &mut self.writer,
            &Message::Request(Request::new(id, method, params)),
        )
        .await?;
        Ok(id)
    }
}
