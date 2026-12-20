use std::net::SocketAddr;
use std::time::Duration;

use thiserror::Error;

use crate::error::{FingerprintError, FrameError};

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum NativeError {
    #[error("binding the carrier socket to {addr} failed: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },

    #[error("the carrier socket failed: {0}")]
    Socket(#[source] std::io::Error),

    #[error("no usable local ICE candidate: {0}")]
    NoCandidate(String),

    #[error("signaling: {0}")]
    Signaling(String),

    #[error("webrtc engine: {0}")]
    Engine(String),

    #[error("the data channel is closed")]
    Closed,

    #[error("the carrier task was cancelled")]
    Cancelled,

    #[error("write refused: {queued} bytes queued, high water is {high_water}")]
    WouldBlock {
        queued: usize,
        high_water: usize,
    },

    #[error("writing to the data channel failed: {0}")]
    Write(String),

    #[error("frame: {0}")]
    Frame(#[from] FrameError),

    #[error("fingerprint: {0}")]
    Fingerprint(#[from] FingerprintError),

    #[error("no `{label}` data channel opened within {timeout:?}")]
    OpenTimeout {
        label: String,
        timeout: Duration,
    },

    #[error(
        "the peer's `{label}` channel is not ordered and reliable (ordered={ordered}, reliability={reliability})"
    )]
    UnreliableChannel {
        label: String,
        ordered: bool,
        reliability: String,
    },

    #[error("the receive buffer reached {len} bytes without a complete frame (ceiling {max})")]
    ReceiveOverflow {
        len: usize,
        max: usize,
    },

    #[error("the carrier task ended: {0}")]
    Driver(String),

    #[error("the carrier driver thread could not be started: {0}")]
    DriverThread(#[source] std::io::Error),

    #[error("the carrier task did not finish: {0}")]
    Join(String),
}
