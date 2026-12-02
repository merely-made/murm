// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Per-ALPN accept queues, unbounded or bounded, shared by both iroh carriers.

use std::collections::HashMap;
use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore, mpsc};
use tokio::time::Instant;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};

use super::{P2pandaStream, QueuedStream, StreamQueueHandler};
use crate::{AcceptedSession, Alpn, IngressContext, PeerID, TransportError};

pub(crate) enum AcceptReceiver {
    Unbounded(mpsc::UnboundedReceiver<QueuedStream>),
    Bounded(mpsc::Receiver<QueuedStream>),
}

impl AcceptReceiver {
    pub(crate) async fn recv(&mut self) -> Option<QueuedStream> {
        match self {
            Self::Unbounded(rx) => rx.recv().await,
            Self::Bounded(rx) => rx.recv().await,
        }
    }
}

/// Observed pending/queued capacity for one opt-in ALPN. Pending includes peers
/// which have not opened their first stream; both phases share the same permits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundedAcceptStats {
    /// Configured pending plus queued session ceiling.
    pub limit: usize,
    /// Current pending or queued sessions, excluding dequeued service work.
    pub pending: usize,
    /// Highest observed pending count.
    pub peak_pending: usize,
    /// Connections refused because all queue reservations were held.
    pub refused: usize,
}

#[derive(Debug)]
struct State {
    permits: Arc<Semaphore>,
    peak: AtomicUsize,
    refused: AtomicUsize,
    limit: usize,
}

/// A read-only observation handle. Closing a route remains a transport-owner action.
#[derive(Clone, Debug)]
pub struct BoundedAcceptHandle {
    state: Arc<State>,
}

impl BoundedAcceptHandle {
    /// Read a momentary queue observation.
    pub fn stats(&self) -> BoundedAcceptStats {
        BoundedAcceptStats {
            limit: self.state.limit,
            pending: self.state.limit - self.state.permits.available_permits(),
            peak_pending: self.state.peak.load(Ordering::Relaxed),
            refused: self.state.refused.load(Ordering::Relaxed),
        }
    }
}

/// The handler a bounded route registers on the endpoint.
#[derive(Clone, Debug)]
pub(crate) struct BoundedHandler {
    tx: mpsc::Sender<QueuedStream>,
    state: Arc<State>,
    first_stream_timeout: Duration,
    local_peer: PeerID,
    service_protocol: Alpn,
}

impl ProtocolHandler for BoundedHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if self.tx.is_closed() {
            connection.close(0u32.into(), b"service stopped");
            return Ok(());
        }
        let Ok(permit) = self.state.permits.clone().try_acquire_owned() else {
            self.state.refused.fetch_add(1, Ordering::Relaxed);
            connection.close(0u32.into(), b"service queue full");
            return Ok(());
        };
        self.state.peak.fetch_max(
            self.state.limit - self.state.permits.available_permits(),
            Ordering::Relaxed,
        );
        let arrived_at = Instant::now();
        let peer = PeerID::from_bytes(connection.remote_id().as_bytes()).ok();
        let pair = tokio::select! {
            _ = self.tx.closed() => { connection.close(0u32.into(), b"service stopped"); return Ok(()); }
            pair = tokio::time::timeout(self.first_stream_timeout, connection.accept_bi()) => pair,
        };
        let (send, recv) = match pair {
            Ok(Ok(pair)) => pair,
            _ => {
                connection.close(0u32.into(), b"first stream deadline");
                return Ok(());
            },
        };
        let queued = QueuedStream {
            peer,
            arrived_at,
            _queue_permit: Some(permit),
            stream: P2pandaStream::new(
                send,
                recv,
                connection,
                self.local_peer,
                self.service_protocol.clone(),
            ),
        };
        if let Err(error) = self.tx.try_send(queued) {
            error
                .into_inner()
                .stream
                ._connection
                .close(0u32.into(), b"service stopped");
        }
        Ok(())
    }
}

/// The accept queues of one transport, keyed by service ALPN.
#[derive(Clone, Default)]
pub(crate) struct AcceptQueues {
    queues: Arc<StdMutex<HashMap<Alpn, Arc<Mutex<AcceptReceiver>>>>>,
}

impl AcceptQueues {
    /// Open an unbounded queue for `alpn` and return its handler.
    pub(crate) fn unbounded(&self, alpn: &Alpn, local_peer: PeerID) -> StreamQueueHandler {
        let (tx, rx) = mpsc::unbounded_channel();
        self.queues.lock().unwrap().insert(
            alpn.clone(),
            Arc::new(Mutex::new(AcceptReceiver::Unbounded(rx))),
        );
        StreamQueueHandler {
            tx,
            local_peer,
            service_protocol: alpn.clone(),
        }
    }

    /// Open a bounded queue for `alpn`, refusing a profile out of range or an
    /// ALPN already queued. The caller registers the handler, and removes the
    /// queue if that fails.
    pub(crate) fn bounded(
        &self,
        alpn: &Alpn,
        capacity: usize,
        first_stream_timeout: Duration,
        local_peer: PeerID,
    ) -> Result<(BoundedHandler, BoundedAcceptHandle), TransportError> {
        if capacity == 0
            || capacity > 64
            || first_stream_timeout.is_zero()
            || first_stream_timeout > Duration::from_secs(60)
        {
            return Err(TransportError::Backend(
                "invalid bounded accept profile".into(),
            ));
        }
        let state = Arc::new(State {
            permits: Arc::new(Semaphore::new(capacity)),
            limit: capacity,
            peak: AtomicUsize::new(0),
            refused: AtomicUsize::new(0),
        });
        let (tx, rx) = mpsc::channel(capacity);
        {
            let mut queues = self.queues.lock().unwrap();
            if queues.contains_key(alpn) {
                return Err(TransportError::Backend("ALPN already registered".into()));
            }
            queues.insert(
                alpn.clone(),
                Arc::new(Mutex::new(AcceptReceiver::Bounded(rx))),
            );
        }
        let handler = BoundedHandler {
            tx,
            state: state.clone(),
            first_stream_timeout,
            local_peer,
            service_protocol: alpn.clone(),
        };
        Ok((handler, BoundedAcceptHandle { state }))
    }

    /// Drop `alpn`'s queue, releasing queued streams.
    pub(crate) fn remove(&self, alpn: &Alpn) {
        self.queues.lock().unwrap().remove(alpn);
    }

    /// The next stream queued for `alpn`, with its carrier-observed arrival.
    pub(crate) async fn recv(
        &self,
        alpn: Alpn,
    ) -> Result<(AcceptedSession<P2pandaStream>, Instant), TransportError> {
        let rx = self
            .queues
            .lock()
            .unwrap()
            .get(&alpn)
            .cloned()
            .ok_or(TransportError::AlpnNotRegistered)?;
        let queued = rx.lock().await.recv().await.ok_or(TransportError::Closed)?;
        let arrived_at = queued.arrived_at;
        let session =
            AcceptedSession::new(queued.stream, alpn, queued.peer, IngressContext::p2panda());
        Ok((session, arrived_at))
    }
}
