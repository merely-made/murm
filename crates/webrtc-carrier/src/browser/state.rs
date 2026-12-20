use web_sys::{RtcDataChannelState, RtcPeerConnectionState};

use super::error::BrowserError;

pub(crate) fn connection_state_error(state: RtcPeerConnectionState) -> Option<BrowserError> {
    match state {
        RtcPeerConnectionState::Failed => Some(BrowserError::ConnectionFailed),
        RtcPeerConnectionState::Disconnected => Some(BrowserError::ConnectionDisconnected),
        RtcPeerConnectionState::Closed => Some(BrowserError::ConnectionClosed),
        _ => None,
    }
}

pub(crate) fn channel_not_open_error(state: RtcDataChannelState) -> Option<BrowserError> {
    match state {
        RtcDataChannelState::Open => None,
        other => Some(BrowserError::NotOpen(format!("{other:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn failed_and_disconnected_map_to_distinct_errors() {
        assert_eq!(
            connection_state_error(RtcPeerConnectionState::Failed),
            Some(BrowserError::ConnectionFailed)
        );
        assert_eq!(
            connection_state_error(RtcPeerConnectionState::Disconnected),
            Some(BrowserError::ConnectionDisconnected)
        );
        assert_ne!(
            connection_state_error(RtcPeerConnectionState::Failed),
            connection_state_error(RtcPeerConnectionState::Disconnected)
        );
    }

    #[wasm_bindgen_test]
    fn closed_is_distinct_from_both() {
        let closed = connection_state_error(RtcPeerConnectionState::Closed);
        assert_eq!(closed, Some(BrowserError::ConnectionClosed));
        assert_ne!(
            closed,
            connection_state_error(RtcPeerConnectionState::Failed)
        );
        assert_ne!(
            closed,
            connection_state_error(RtcPeerConnectionState::Disconnected)
        );
    }

    #[wasm_bindgen_test]
    fn live_states_are_not_errors() {
        assert_eq!(connection_state_error(RtcPeerConnectionState::New), None);
        assert_eq!(
            connection_state_error(RtcPeerConnectionState::Connecting),
            None
        );
        assert_eq!(
            connection_state_error(RtcPeerConnectionState::Connected),
            None
        );
    }

    #[wasm_bindgen_test]
    fn only_open_permits_a_send() {
        assert_eq!(channel_not_open_error(RtcDataChannelState::Open), None);
        assert!(channel_not_open_error(RtcDataChannelState::Connecting).is_some());
        assert!(channel_not_open_error(RtcDataChannelState::Closing).is_some());
        assert!(channel_not_open_error(RtcDataChannelState::Closed).is_some());
    }
}
