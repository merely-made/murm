// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One connection per peer on the stream carriers: a carrier stream, one
//! [Noise](crate::noise) handshake, then [yamux](https://crates.io/crates/yamux)
//! (layer_map, phase Mux).
//!
//! A connection is set up through the shared gate
//! ([`crate::security::SetupGate`]): the dialler reserves on its dial gate and
//! the listener on its accept gate before any byte is read, the handshake
//! runs under the gate's budgets, and the dialler declares [`MUX_PROTOCOL`]
//! in Murm's protocol frame, which the listener requires. The lease is
//! released as soon as the declaration checks, so setup budgets count
//! connections, never streams.
//!
//! On the connection each stream's first bytes name its protocol, in the same
//! 2-byte-length frame a Noise session's declaration uses, and the accepting
//! side routes the stream to that protocol's queue. A stream on a protocol
//! the owner does not serve is reset. Every stream carries its connection's
//! [`NoiseHandshakeFacts`](crate::noise::NoiseHandshakeFacts), so its peer is
//! the one the connection's handshake proved ([`MuxStream::handshake`]), and
//! a stream is natively secured ([`NativeSecured`](crate::security::NativeSecured)):
//! the gate admits it on that handshake, with a binding of its own.
//!
//! yamux's settings follow the carrier's rate class ([`RateClass`]); a
//! connection ends with its carrier, on a GoAway, with its owner, or once it
//! has carried no stream for [`IDLE_TIMEOUT`] (twice that on the accepting
//! side). See the plan's *Mine, to be judged* notes for why.

mod connection;
mod ids;
mod native;
mod pool;
mod stream;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, mpsc};
use tokio::time::timeout;

use crate::noise::read_len_prefixed;
use crate::{AcceptedSession, Alpn, IngressContext, RateClass, TransportError};

pub use native::{MUX_STREAM_PROFILE, MUX_STREAM_PROFILE_VERSION};
pub use stream::MuxStream;

pub(crate) use connection::Refusal;
pub(crate) use pool::{Mux, Turns};
use stream::Counted;

/// What a connection declares after its Noise handshake: libp2p's protocol
/// name for yamux, in Murm's protocol frame.
pub const MUX_PROTOCOL: &str = "/yamux/1.0.0";
/// How long a dialled connection may carry no stream before the dialler
/// closes it. The accepting side waits twice as long, so the side that
/// usually opens streams is the one that closes.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// Connection setups each gate holds at once, before more are refused.
pub const MAX_PENDING_CONNECTIONS: usize = 16;
/// The longest protocol name a stream may declare.
pub(crate) const MAX_PROTOCOL_BYTES: usize = 512;
/// Inbound streams held for a protocol before more are refused.
const QUEUE: usize = 16;
/// yamux's initial stream window, per its spec.
const WINDOW: usize = 256 * 1024;
/// Streams on one connection over a `Constrained` or `Narrowband` link.
const CONSTRAINED_STREAMS: usize = 32;
/// yamux's own default stream limit, kept on other links.
const DEFAULT_STREAMS: usize = 512;

/// yamux's settings for a link of `rate`, and how many streams Murm opens on
/// one connection before refusing the next itself.
///
/// On a slow link the connection's total window is exactly the initial
/// window times the stream limit, so no stream's window auto-tunes past
/// 256 KiB, and frames are split at 4 KiB. Other links keep yamux's
/// defaults. Murm stops at three quarters of the limit: yamux 0.14 tears the
/// connection down when an open passes it, and still counts a dropped stream
/// until its reset is sent.
pub(crate) fn settings(rate: Option<RateClass>) -> (yamux::Config, usize) {
    let mut config = yamux::Config::default();
    let streams = match rate {
        Some(RateClass::Constrained | RateClass::Narrowband) => {
            // The stream limit first: the window setter checks it.
            config
                .set_max_num_streams(CONSTRAINED_STREAMS)
                .set_max_connection_receive_window(Some(CONSTRAINED_STREAMS * WINDOW))
                .set_split_send_size(4 * 1024);
            CONSTRAINED_STREAMS
        },
        Some(RateClass::Broadband) | None => DEFAULT_STREAMS,
    };
    (config, streams * 3 / 4)
}

/// Where a connection's inbound streams go: a queue per protocol served, and
/// the carrier's facts each accepted stream reports.
pub(crate) struct Inbound {
    routes: HashMap<Alpn, mpsc::Sender<AcceptedSession<MuxStream>>>,
    context: IngressContext,
}

/// The receiving ends of an owner's protocol queues.
pub(crate) struct Queues(HashMap<Alpn, Arc<Mutex<mpsc::Receiver<AcceptedSession<MuxStream>>>>>);

/// A queue for each of `alpns`, with `context` as every accepted stream's
/// ingress.
pub(crate) fn queues(alpns: Vec<Alpn>, context: IngressContext) -> (Inbound, Queues) {
    let mut routes = HashMap::new();
    let mut receivers = HashMap::new();
    for alpn in alpns {
        let (send, receive) = mpsc::channel(QUEUE);
        routes.insert(alpn.clone(), send);
        receivers.insert(alpn, Arc::new(Mutex::new(receive)));
    }
    (Inbound { routes, context }, Queues(receivers))
}

impl Queues {
    /// The next stream on `alpn`, from any connection.
    pub(crate) async fn accept(
        &self,
        alpn: &Alpn,
    ) -> Result<AcceptedSession<MuxStream>, TransportError> {
        let queue = self
            .0
            .get(alpn)
            .cloned()
            .ok_or(TransportError::AlpnNotRegistered)?;
        let mut receive = queue.lock().await;
        receive.recv().await.ok_or(TransportError::Closed)
    }
}

/// Read an inbound stream's protocol within `deadline` and queue it. A stream
/// that names no protocol in time, or one not served, or one whose queue is
/// full, is dropped, which resets it.
async fn route(inbound: Arc<Inbound>, mut counted: Counted, deadline: Duration) {
    let Ok(Ok(name)) = timeout(
        deadline,
        read_len_prefixed(&mut counted.stream, MAX_PROTOCOL_BYTES),
    )
    .await
    else {
        return;
    };
    let protocol = Alpn::from_bytes(name);
    let Some(queue) = inbound.routes.get(&protocol) else {
        return;
    };
    // Proven by the connection's handshake, never by the stream's bytes.
    let peer = counted.shared().facts.peer();
    let _ = queue.try_send(AcceptedSession::new(
        MuxStream::new(counted, protocol.clone()),
        protocol,
        Some(peer),
        inbound.context,
    ));
}

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("mux: {context}: {error}"))
}
