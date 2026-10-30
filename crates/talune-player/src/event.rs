use talune_protocol::events;
use talune_protocol::payloads::{
    DeviceLost, DeviceRecovered, ErrorEvent, OutputFallback, PlaybackState, Position, QueueChanged,
    TrackEnded, TrackStarted,
};
use talune_protocol::{Event, ProtocolError};

#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    State(PlaybackState),
    TrackStarted(TrackStarted),
    TrackEnded(TrackEnded),
    Position(Position),
    QueueChanged(QueueChanged),
    OutputFallback(OutputFallback),
    DeviceLost(DeviceLost),
    DeviceRecovered(DeviceRecovered),
    Error(ErrorEvent),
}

impl PlayerEvent {
    pub fn method(&self) -> &'static str {
        match self {
            PlayerEvent::State(_) => events::PLAYBACK_STATE,
            PlayerEvent::TrackStarted(_) => events::TRACK_STARTED,
            PlayerEvent::TrackEnded(_) => events::TRACK_ENDED,
            PlayerEvent::Position(_) => events::POSITION,
            PlayerEvent::QueueChanged(_) => events::QUEUE_CHANGED,
            PlayerEvent::OutputFallback(_) => events::OUTPUT_FALLBACK,
            PlayerEvent::DeviceLost(_) => events::DEVICE_LOST,
            PlayerEvent::DeviceRecovered(_) => events::DEVICE_RECOVERED,
            PlayerEvent::Error(_) => events::ERROR,
        }
    }

    pub fn to_event(&self) -> Result<Event, ProtocolError> {
        let method = self.method();
        match self {
            PlayerEvent::State(payload) => Event::with_payload(method, payload),
            PlayerEvent::TrackStarted(payload) => Event::with_payload(method, payload),
            PlayerEvent::TrackEnded(payload) => Event::with_payload(method, payload),
            PlayerEvent::Position(payload) => Event::with_payload(method, payload),
            PlayerEvent::QueueChanged(payload) => Event::with_payload(method, payload),
            PlayerEvent::OutputFallback(payload) => Event::with_payload(method, payload),
            PlayerEvent::DeviceLost(payload) => Event::with_payload(method, payload),
            PlayerEvent::DeviceRecovered(payload) => Event::with_payload(method, payload),
            PlayerEvent::Error(payload) => Event::with_payload(method, payload),
        }
    }
}
