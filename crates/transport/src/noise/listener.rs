// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Noise over TCP with yamux: the standalone deployment, for links with no
//! carrier under them (the `noise+tcp://` route).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::mux::{Mux, MuxStream, Queues, Turns, queues};
use crate::security::{SetupLimits, SetupStats};
use crate::{AcceptedSession, Alpn, IngressContext, PeerID, TransportError};

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("noise: {context}: {error}"))
}

/// A TCP listener that speaks Noise, with one connection per peer and yamux
/// streams on it (`crate::mux`).
///
/// Deliberately **not** a [`Transport`](crate::Transport). A `Transport` dials
/// by [`PeerID`] because it owns discovery, and this owns none: it dials by
/// address, and an address has to come from somewhere else. Implementing the
/// trait would have meant a `connect` that always fails, which is a tell that
/// the trait is the wrong fit -- and it would have positioned Noise as a rival
/// byte plane to iroh, which it is not. Over iroh, use
/// [`secure_initiator`](super::secure_initiator) /
/// [`secure_responder`](super::secure_responder) on a stream the carrier
/// opened.
///
/// A task owns the TCP accept: each connection is set up through the accept
/// gate and its streams are routed to the queue of the protocol they name.
/// Streams from connections this listener dialled are routed the same way.
pub struct NoiseListener {
    local: PeerID,
    local_addr: SocketAddr,
    queues: Queues,
    mux: Arc<Mux>,
    turns: Turns<SocketAddr>,
    /// The peer that answered at each address dialled.
    answered: StdMutex<HashMap<SocketAddr, PeerID>>,
    acceptor: JoinHandle<()>,
}

impl NoiseListener {
    /// Bind on `addr`, proving `identity`, and serve `alpns`. A stream on any
    /// other protocol is reset.
    ///
    /// # Errors
    /// [`TransportError::Backend`] when `addr` cannot be bound.
    pub async fn bind(
        identity: Ed25519Keypair,
        addr: SocketAddr,
        alpns: Vec<Alpn>,
    ) -> Result<Self, TransportError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| backend("bind", e))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| backend("local addr", e))?;
        let identity = Arc::new(identity);
        let (inbound, queues) = queues(alpns, IngressContext::noise());
        // TCP reports no rate class, so yamux keeps its defaults.
        let mux = Mux::new(identity, inbound, None, SetupLimits::default());
        let acceptor = tokio::spawn(accept_loop(listener, Arc::downgrade(&mux)));
        Ok(Self {
            local: mux.local_peer_id(),
            local_addr,
            queues,
            mux,
            turns: Turns::new(),
            answered: StdMutex::new(HashMap::new()),
            acceptor,
        })
    }

    /// Set up connections through fresh gates of `max_pending` setups each,
    /// accepted and dialled, under `limits`. Connections already set up keep
    /// running.
    #[must_use]
    pub fn with_setup(self, max_pending: usize, limits: SetupLimits) -> Self {
        self.mux.set_setup(max_pending, limits);
        self
    }

    /// The identity this listener proves to peers.
    pub fn local_peer_id(&self) -> PeerID {
        self.local
    }

    /// The address actually bound, which matters when binding port 0.
    ///
    /// # Errors
    /// Never, since the address is read once at bind; kept for callers that
    /// handle the error.
    pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
        Ok(self.local_addr)
    }

    /// Setup counters for accepted connections, one setup each.
    pub fn accept_setup_stats(&self) -> SetupStats {
        self.mux.accept_stats()
    }

    /// Setup counters for dialled connections, one setup each.
    pub fn dial_setup_stats(&self) -> SetupStats {
        self.mux.dial_stats()
    }

    /// Open a stream for `alpn` to the peer at `addr`, on the connection to
    /// it if one is live, dialling one if not. Returns the peer the
    /// connection's handshake proved.
    ///
    /// # Errors
    /// [`TransportError::Backend`] when the TCP connection or its setup
    /// fails, or the connection holds as many streams as it takes.
    ///
    /// # Panics
    /// Never: the address map's lock is only held for an insert or a lookup.
    pub async fn connect_addr(
        &self,
        addr: SocketAddr,
        alpn: &Alpn,
    ) -> Result<(MuxStream, PeerID), TransportError> {
        if let Some(stream) = self.reuse(addr, alpn).await? {
            return Ok(stream);
        }
        let _turn = self.turns.take(addr).await;
        if let Some(stream) = self.reuse(addr, alpn).await? {
            return Ok(stream);
        }
        let tcp = async move {
            TcpStream::connect(addr)
                .await
                .map_err(|e| backend("tcp connect", e))
        };
        let handle = self.mux.dial(tcp, None).await?;
        let peer = handle.peer();
        self.answered
            .lock()
            .expect("the address map is never poisoned")
            .insert(addr, peer);
        Ok((self.mux.stream(&handle, alpn).await?, peer))
    }

    async fn reuse(
        &self,
        addr: SocketAddr,
        alpn: &Alpn,
    ) -> Result<Option<(MuxStream, PeerID)>, TransportError> {
        let known = self
            .answered
            .lock()
            .expect("the address map is never poisoned")
            .get(&addr)
            .copied();
        let Some(peer) = known else {
            return Ok(None);
        };
        Ok(self
            .mux
            .reuse(peer, alpn)
            .await?
            .map(|stream| (stream, peer)))
    }

    #[cfg(test)]
    pub(crate) fn mux(&self) -> &Mux {
        &self.mux
    }

    /// The next stream on `alpn`, from any connection.
    ///
    /// # Errors
    /// [`TransportError::AlpnNotRegistered`] when `alpn` was not given to
    /// [`Self::bind`]; [`TransportError::Closed`] when the listener stopped.
    pub async fn accept_alpn(
        &self,
        alpn: &Alpn,
    ) -> Result<AcceptedSession<MuxStream>, TransportError> {
        self.queues.accept(alpn).await
    }
}

impl Drop for NoiseListener {
    fn drop(&mut self) {
        self.acceptor.abort();
    }
}

async fn accept_loop(listener: TcpListener, mux: Weak<Mux>) {
    loop {
        match listener.accept().await {
            Ok((tcp, _from)) => {
                if !Mux::admit(&mux, tcp) {
                    return;
                }
            },
            // Out of descriptors, or a connection reset before it was taken:
            // wait a little rather than spin.
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}
