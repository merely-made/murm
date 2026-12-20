use wasm_bindgen::{JsCast, JsValue};

use crate::{BackpressureError, FrameError};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrowserError {
    #[error("the data channel closed")]
    ChannelClosed,

    #[error("the data channel reported an error")]
    ChannelError,

    #[error("the peer connection reached the `failed` state")]
    ConnectionFailed,

    #[error("the peer connection reached the `disconnected` state")]
    ConnectionDisconnected,

    #[error("the peer connection closed")]
    ConnectionClosed,

    #[error("cannot send: data channel is not open (state: {0})")]
    NotOpen(String),

    #[error("received a non-ArrayBuffer message")]
    UnexpectedMessageType,

    #[error(transparent)]
    Frame(#[from] FrameError),

    #[error(transparent)]
    Backpressure(#[from] BackpressureError),

    #[error("browser WebRTC call failed: {0}")]
    Js(String),
}

impl From<JsValue> for BrowserError {
    fn from(value: JsValue) -> Self {
        Self::Js(js_value_to_string(&value))
    }
}

fn js_value_to_string(value: &JsValue) -> String {
    if let Some(text) = value.as_string() {
        return text;
    }
    if let Some(error) = value.dyn_ref::<js_sys::Error>() {
        return String::from(error.message());
    }
    format!("{value:?}")
}
