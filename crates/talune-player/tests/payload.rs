use talune_protocol::payloads::{PlaybackState, Quality, TrackStarted};
use talune_protocol::{events, methods, playback_states, quality_tiers, Event, Message};

const OLD_STATE: &str =
    include_str!("../../../../talune-protocol/fixtures/event-playback-state.json");
const BUFFERING_STATE: &str =
    include_str!("../../../../talune-protocol/fixtures/event-playback-state-buffering.json");
const QUALITY_SET_REQUEST: &str =
    include_str!("../../../../talune-protocol/fixtures/requests/quality.set.json");
const QUALITY_SET_ALIAS_REQUEST: &str =
    include_str!("../../../../talune-protocol/fixtures/requests/quality.set.alias.json");
const TRACK_STARTED_QUALITY: &str =
    include_str!("../../../../talune-protocol/fixtures/events/track.started.quality.json");

fn parse_state(fixture: &str) -> PlaybackState {
    let Message::Event(event) = Message::parse(fixture).unwrap() else {
        panic!("fixture não é evento");
    };
    event.payload().unwrap()
}

fn encode(state: &PlaybackState) -> String {
    Message::Event(Event::with_payload(events::PLAYBACK_STATE, state).unwrap())
        .to_line()
        .unwrap()
}

#[test]
fn playback_state_from_v1_2_parses_without_buffering() {
    let state = parse_state(OLD_STATE);
    assert_eq!(state.status, playback_states::PLAYING);
    assert_eq!(state.buffering, None);
}

#[test]
fn playback_state_with_buffering_parses() {
    let state = parse_state(BUFFERING_STATE);
    assert_eq!(state.buffering, Some(true));
}

#[test]
fn playback_state_omits_buffering_when_unset() {
    let state = PlaybackState {
        status: playback_states::PLAYING.to_string(),
        buffering: None,
        position_ms: None,
        duration_ms: None,
        repeat: None,
        source: None,
        volume: None,
        muted: None,
    };
    assert_eq!(
        encode(&state),
        r#"{"type":"event","method":"playback.state","params":{"status":"Playing"}}"#
    );
}

#[test]
fn playback_state_serializes_buffering_when_set() {
    let state = PlaybackState {
        status: playback_states::PLAYING.to_string(),
        buffering: Some(true),
        position_ms: None,
        duration_ms: None,
        repeat: None,
        source: None,
        volume: None,
        muted: None,
    };
    assert_eq!(
        encode(&state),
        r#"{"type":"event","method":"playback.state","params":{"buffering":true,"status":"Playing"}}"#
    );
}

#[test]
fn quality_set_request_parses_on_v1_12() {
    let Message::Request(request) = Message::parse(QUALITY_SET_REQUEST).unwrap() else {
        panic!("fixture não é request");
    };
    assert_eq!(request.method, methods::QUALITY_SET);
    assert_eq!(request.params["quality"], "HI_RES_LOSSLESS");
}

#[test]
fn quality_set_hi_res_alias_parses_on_v1_12() {
    let Message::Request(request) = Message::parse(QUALITY_SET_ALIAS_REQUEST).unwrap() else {
        panic!("fixture não é request");
    };
    assert_eq!(request.method, methods::QUALITY_SET);
    assert_eq!(request.params["quality"], "HI_RES");
    assert_eq!(
        Quality::parse(request.params["quality"].as_str().unwrap()),
        Some(Quality::HiResLossless)
    );
}

#[test]
fn track_started_from_v1_12_carries_quality_fields() {
    let Message::Event(event) = Message::parse(TRACK_STARTED_QUALITY).unwrap() else {
        panic!("fixture não é evento");
    };
    let started: TrackStarted = event.payload().unwrap();
    assert_eq!(started.quality_tier.as_deref(), Some(quality_tiers::HI_RES));
    assert_eq!(started.quality_label.as_deref(), Some("24-BIT 96KHZ"));
}
