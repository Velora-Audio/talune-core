use talune_protocol::payloads::PlaybackState;
use talune_protocol::{events, playback_states, Event, Message};

const OLD_STATE: &str =
    include_str!("../../../../talune-protocol/fixtures/event-playback-state.json");
const BUFFERING_STATE: &str =
    include_str!("../../../../talune-protocol/fixtures/event-playback-state-buffering.json");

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
        source: None,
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
        source: None,
    };
    assert_eq!(
        encode(&state),
        r#"{"type":"event","method":"playback.state","params":{"buffering":true,"status":"Playing"}}"#
    );
}
