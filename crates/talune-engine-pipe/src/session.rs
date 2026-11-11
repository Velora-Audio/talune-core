use std::collections::BTreeMap;
use std::fmt;

use serde_json::{json, Value};
use talune_protocol::{Event, Peer, ProtocolVersion};

use crate::error::Error;

pub mod methods {
    pub const OPEN: &str = "session.open";
    pub const SUBSCRIBE: &str = "session.subscribe";
    pub const RESYNC: &str = "session.resync";
    pub const CLOSE: &str = "session.close";
}

pub mod events {
    pub const SHUTDOWN: &str = "session.shutdown";
}

pub const CAPABILITY_SESSION: &str = "session.v1";
pub const CAPABILITY_SNAPSHOT: &str = "session.snapshot.v1";
pub const CAPABILITY_RESYNC: &str = "session.resync.v1";
pub const CAPABILITY_SUBSCRIBE: &str = "session.subscribe.v1";
pub const CAPABILITY_SHUTDOWN: &str = "session.shutdown.v1";

pub const CLIENT_CAPABILITIES: &[&str] = &[
    CAPABILITY_SESSION,
    CAPABILITY_SNAPSHOT,
    CAPABILITY_RESYNC,
    CAPABILITY_SUBSCRIBE,
    CAPABILITY_SHUTDOWN,
];

pub const KNOWN_FAMILIES: &[&str] = &[
    "playback", "track", "position", "queue", "device", "output", "auth", "error", "catalog",
];

const MAX_SESSION_ID_BYTES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        let value = value.into();
        if value.is_empty()
            || value.len() > MAX_SESSION_ID_BYTES
            || value.chars().any(char::is_control)
        {
            return Err(Error::InvalidSessionId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capability {
    family: String,
    version: u16,
}

impl Capability {
    pub fn parse(token: &str) -> Self {
        if let Some((family, version)) = token.rsplit_once(".v") {
            if !family.is_empty()
                && !version.is_empty()
                && version.chars().all(|character| character.is_ascii_digit())
            {
                if let Ok(version) = version.parse() {
                    return Self {
                        family: family.to_owned(),
                        version,
                    };
                }
            }
        }
        Self {
            family: token.to_owned(),
            version: 1,
        }
    }

    pub fn family(&self) -> &str {
        &self.family
    }

    pub fn version(&self) -> u16 {
        self.version
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Negotiated {
    values: Vec<String>,
    families: BTreeMap<String, u16>,
}

impl Negotiated {
    pub fn between(server: &[String], client: &[String]) -> Self {
        let advertised: BTreeMap<String, u16> = server
            .iter()
            .map(|token| {
                let capability = Capability::parse(token);
                (capability.family, capability.version)
            })
            .collect();
        let mut values = Vec::new();
        let mut families = BTreeMap::new();
        for token in client {
            let capability = Capability::parse(token);
            if advertised.get(&capability.family) == Some(&capability.version) {
                families.insert(capability.family, capability.version);
                values.push(token.clone());
            }
        }
        Self { values, families }
    }

    pub fn supports(&self, family: &str) -> bool {
        self.families.contains_key(family)
    }

    pub fn version(&self, family: &str) -> Option<u16> {
        self.families.get(family).copied()
    }

    pub fn advertised(&self) -> &[String] {
        &self.values
    }

    pub fn has_session(&self) -> bool {
        self.supports("session")
    }

    pub fn has_resync(&self) -> bool {
        self.supports("session.resync")
    }

    pub fn has_subscribe(&self) -> bool {
        self.supports("session.subscribe")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotReason {
    Connect,
    Resync,
}

impl SnapshotReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Resync => "resync",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub session_id: SessionId,
    pub seq: u64,
    pub state: Value,
    pub reason: SnapshotReason,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub snapshot: Snapshot,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubscribeOutcome {
    pub accepted: Vec<String>,
    pub dropped: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shutdown {
    pub session_id: Option<SessionId>,
    pub reason: String,
    pub retryable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscription {
    families: Option<Vec<String>>,
}

impl Default for Subscription {
    fn default() -> Self {
        Self::all()
    }
}

impl Subscription {
    pub fn all() -> Self {
        Self { families: None }
    }

    pub fn only(families: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            families: Some(families.into_iter().map(Into::into).collect()),
        }
    }

    pub fn families(&self) -> Vec<String> {
        match &self.families {
            Some(families) => families.clone(),
            None => KNOWN_FAMILIES
                .iter()
                .map(|family| (*family).to_owned())
                .collect(),
        }
    }

    pub fn allows(&self, method: &str) -> bool {
        match &self.families {
            None => true,
            Some(families) => {
                let family = family_of(method);
                families.iter().any(|candidate| candidate == family)
            }
        }
    }
}

pub fn family_of(method: &str) -> &str {
    method.split('.').next().unwrap_or(method)
}

pub fn client_hello(peer: Peer) -> talune_protocol::Hello {
    let mut hello = talune_protocol::Hello::client(peer);
    hello.capabilities = CLIENT_CAPABILITIES
        .iter()
        .map(|capability| (*capability).to_owned())
        .collect();
    hello
}

pub fn open_params(peer: &Peer, negotiated: &Negotiated) -> Value {
    json!({
        "client": peer,
        "protocol": ProtocolVersion::CURRENT,
        "capabilities": negotiated.advertised(),
    })
}

pub fn subscribe_params(session_id: &SessionId, subscription: &Subscription) -> Value {
    json!({
        "session_id": session_id.as_str(),
        "families": subscription.families(),
    })
}

pub fn resync_params(
    session_id: &SessionId,
    last_seq: Option<u64>,
    received_seq: Option<u64>,
) -> Value {
    json!({
        "session_id": session_id.as_str(),
        "last_seq": last_seq,
        "received_seq": received_seq,
        "reason": "seq_gap",
    })
}

pub fn close_params(session_id: &SessionId, reason: &str) -> Value {
    json!({
        "session_id": session_id.as_str(),
        "reason": reason,
    })
}

pub fn parse_opened(result: Value) -> Result<Opened, Error> {
    let snapshot = parse_snapshot(&result, SnapshotReason::Connect)?;
    let capabilities = result
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(Opened {
        snapshot,
        capabilities,
    })
}

pub fn parse_resynced(result: Value) -> Result<Snapshot, Error> {
    parse_snapshot(&result, SnapshotReason::Resync)
}

fn parse_snapshot(result: &Value, reason: SnapshotReason) -> Result<Snapshot, Error> {
    let session_id = result
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("snapshot sem session_id".to_owned()))?;
    let session_id = SessionId::new(session_id)?;
    let seq = result.get("seq").and_then(Value::as_u64).unwrap_or(0);
    let state = result
        .get("state")
        .cloned()
        .filter(Value::is_object)
        .ok_or_else(|| Error::Protocol("snapshot sem state".to_owned()))?;
    Ok(Snapshot {
        session_id,
        seq,
        state,
        reason,
    })
}

pub fn parse_subscribed(result: &Value, expected: &SessionId) -> Result<SubscribeOutcome, Error> {
    if let Some(session_id) = result.get("session_id").and_then(Value::as_str) {
        if SessionId::new(session_id)? != *expected {
            return Err(Error::Protocol("session_id divergente".to_owned()));
        }
    }
    Ok(SubscribeOutcome {
        accepted: strings(result.get("accepted")),
        dropped: strings(result.get("dropped")),
    })
}

pub fn parse_shutdown(event: &Event) -> Result<Shutdown, Error> {
    let session_id = event
        .params
        .get("session_id")
        .and_then(Value::as_str)
        .map(SessionId::new)
        .transpose()?;
    let reason = event
        .params
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("shutdown")
        .to_owned();
    let retryable = event
        .params
        .get("retryable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(Shutdown {
        session_id,
        reason,
        retryable,
    })
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use talune_protocol::Event;

    #[test]
    fn client_hello_announces_the_current_wire_version() {
        let hello = client_hello(Peer {
            name: "talune-core".to_owned(),
            version: "test".to_owned(),
            pid: None,
        });
        assert_eq!(hello.protocol.major, talune_protocol::PROTOCOL_MAJOR);
        assert_eq!(hello.protocol.minor, talune_protocol::PROTOCOL_MINOR);
        assert_eq!(hello.protocol.minor, 23);
        assert!(hello
            .capabilities
            .iter()
            .any(|value| value == CAPABILITY_SESSION));

        let negotiated = Negotiated::between(
            &CLIENT_CAPABILITIES
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
            &CLIENT_CAPABILITIES
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
        );
        let params = open_params(
            &Peer {
                name: "talune-core".to_owned(),
                version: "test".to_owned(),
                pid: None,
            },
            &negotiated,
        );
        assert_eq!(params["protocol"]["major"], 1);
        assert_eq!(params["protocol"]["minor"], 23);
    }

    #[test]
    fn parses_versioned_and_plain_capabilities() {
        assert_eq!(Capability::parse("session.v1").family(), "session");
        assert_eq!(Capability::parse("session.v1").version(), 1);
        assert_eq!(
            Capability::parse("session.snapshot.v2").family(),
            "session.snapshot"
        );
        assert_eq!(Capability::parse("session.snapshot.v2").version(), 2);
        assert_eq!(Capability::parse("playback").family(), "playback");
        assert_eq!(Capability::parse("playback").version(), 1);
    }

    #[test]
    fn negotiates_only_the_common_families_and_versions() {
        let server = vec![
            "session.v1".to_owned(),
            "session.resync.v2".to_owned(),
            "session.subscribe.v1".to_owned(),
        ];
        let client: Vec<String> = CLIENT_CAPABILITIES
            .iter()
            .map(|value| (*value).to_owned())
            .collect();
        let negotiated = Negotiated::between(&server, &client);
        assert!(negotiated.has_session());
        assert!(!negotiated.has_resync());
        assert!(negotiated.has_subscribe());
        assert_eq!(negotiated.advertised().len(), 2);
    }

    #[test]
    fn legacy_server_does_not_negotiate_a_session() {
        let server = vec!["playback".to_owned(), "auth".to_owned()];
        let client: Vec<String> = CLIENT_CAPABILITIES
            .iter()
            .map(|value| (*value).to_owned())
            .collect();
        assert!(!Negotiated::between(&server, &client).has_session());
    }

    #[test]
    fn parses_a_snapshot_and_rejects_a_missing_state() {
        let opened = parse_opened(json!({
            "session_id": "s-1",
            "seq": 4,
            "state": {"status": {"status": "Stopped"}, "queue": {"tracks": []}},
            "capabilities": ["session.v1"]
        }))
        .expect("opened");
        assert_eq!(opened.snapshot.seq, 4);
        assert_eq!(opened.snapshot.reason, SnapshotReason::Connect);
        assert_eq!(opened.capabilities, vec!["session.v1"]);
        assert!(parse_opened(json!({"session_id": "s-1", "seq": 0})).is_err());
    }

    #[test]
    fn rejects_an_empty_or_oversized_session_id() {
        assert!(SessionId::new("").is_err());
        assert!(SessionId::new("a".repeat(MAX_SESSION_ID_BYTES + 1)).is_err());
        assert!(SessionId::new("a\nb").is_err());
        assert_eq!(SessionId::new("s-1").expect("id").as_str(), "s-1");
    }

    #[test]
    fn parses_a_shutdown_notice() {
        let shutdown = parse_shutdown(&Event::new(
            events::SHUTDOWN,
            json!({"session_id": "s-1", "reason": "engine_stopping", "retryable": true}),
        ))
        .expect("shutdown");
        assert_eq!(shutdown.session_id.expect("id").as_str(), "s-1");
        assert_eq!(shutdown.reason, "engine_stopping");
        assert!(shutdown.retryable);
    }

    #[test]
    fn subscription_filters_by_event_family() {
        let subscription = Subscription::only(["playback", "queue"]);
        assert!(subscription.allows("playback.state"));
        assert!(subscription.allows("queue.changed"));
        assert!(!subscription.allows("position"));
        assert!(Subscription::all().allows("position"));
        assert_eq!(family_of("position"), "position");
    }

    #[test]
    fn subscribe_response_must_match_the_session() {
        let expected = SessionId::new("s-1").expect("id");
        let outcome = parse_subscribed(
            &json!({"session_id": "s-1", "accepted": ["playback"], "dropped": []}),
            &expected,
        )
        .expect("outcome");
        assert_eq!(outcome.accepted, vec!["playback"]);
        assert!(parse_subscribed(&json!({"session_id": "s-2"}), &expected).is_err());
    }
}
