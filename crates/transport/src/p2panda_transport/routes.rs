// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Bounded accept routes and observed dequeue on [`P2pandaTransport`].

use std::time::Duration;
use tokio::time::Instant;

use super::{BoundedAcceptHandle, P2pandaStream, P2pandaTransport};
use crate::{AcceptedSession, Alpn, TransportError};

impl P2pandaTransport {
    /// Register a bounded opt-in protocol on the existing endpoint. This does not
    /// change other routes. Capacity is reserved before first-stream waiting and
    /// retained until dequeue; full routes close new connections immediately.
    pub async fn register_bounded_alpn(
        &self,
        alpn: Alpn,
        capacity: usize,
        first_stream_timeout: Duration,
    ) -> Result<BoundedAcceptHandle, TransportError> {
        let (handler, handle) =
            self.queues
                .bounded(&alpn, capacity, first_stream_timeout, self.peer_id)?;
        if let Err(error) = self.endpoint.accept(alpn.as_bytes(), handler).await {
            self.queues.remove(&alpn);
            return Err(TransportError::Backend(format!(
                "bounded ALPN registration: {error}"
            )));
        }
        Ok(handle)
    }

    /// Dequeue a stream together with its carrier-observed arrival time. The
    /// service uses this time for one deadline covering queue wait and all I/O.
    pub async fn accept_observed(
        &self,
        alpn: Alpn,
    ) -> Result<(AcceptedSession<P2pandaStream>, Instant), TransportError> {
        self.queues.recv(alpn).await
    }

    /// Stop accepting a custom protocol and release queued streams. Its registered
    /// handler observes the closed channel and refuses further connections.
    pub fn stop_accepting(&self, alpn: &Alpn) {
        self.queues.remove(alpn);
    }
}
