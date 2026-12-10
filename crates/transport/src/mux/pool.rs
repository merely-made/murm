// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! An owner's connections: their setup through the shared gate, one live
//! connection per peer for new streams, and the tasks that drive them.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, Weak};
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::task::AbortHandle;

use super::connection::{Driver, Handle, Settings};
use super::stream::Shared;
use super::{
    IDLE_TIMEOUT, Inbound, MAX_PENDING_CONNECTIONS, MAX_PROTOCOL_BYTES, MUX_PROTOCOL, MuxStream,
    Refusal, backend, settings,
};
use crate::noise::{NoiseHandshakeFacts, write_len_prefixed};
use crate::security::{
    PreparedStream, ServiceSecurityPolicy, SessionSecurityFacts, SetupError, SetupGate,
    SetupLimits, SetupStats,
};
use crate::{Alpn, PeerID, RateClass, TransportError};

/// The gates connections are set up through, and the times they keep.
struct Setup {
    accept: SetupGate,
    dial: SetupGate,
    limits: SetupLimits,
    idle: Duration,
}

/// One owner's multiplexed connections, dialled and accepted.
pub(crate) struct Mux {
    identity: Arc<Ed25519Keypair>,
    local: PeerID,
    rate: Option<RateClass>,
    inbound: Arc<Inbound>,
    setup: StdMutex<Setup>,
    /// The connection new streams to each peer go on.
    live: StdMutex<HashMap<PeerID, Handle>>,
    /// Every running connection task, so dropping the owner ends them.
    drivers: StdMutex<HashMap<u64, AbortHandle>>,
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    // Every critical section here is a map insert, lookup or removal.
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A setup refusal as the carrier reports it. Diagnostics name no identity.
fn refused(error: SetupError) -> TransportError {
    match error {
        SetupError::PeerOrProtocolMismatch => backend(
            "handshake",
            "the dialled peer answered as another peer, or not with yamux",
        ),
        other => backend("setup", other),
    }
}

impl Mux {
    /// An owner proving `identity`, routing inbound streams through
    /// `inbound`, on a link of `rate`, with connection setups under `limits`.
    pub(crate) fn new(
        identity: Arc<Ed25519Keypair>,
        inbound: Inbound,
        rate: Option<RateClass>,
        limits: SetupLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            local: PeerID::from_public_key(identity.public_key()),
            identity,
            rate,
            inbound: Arc::new(inbound),
            setup: StdMutex::new(Setup {
                accept: SetupGate::new(MAX_PENDING_CONNECTIONS),
                dial: SetupGate::new(MAX_PENDING_CONNECTIONS),
                limits,
                idle: IDLE_TIMEOUT,
            }),
            live: StdMutex::new(HashMap::new()),
            drivers: StdMutex::new(HashMap::new()),
        })
    }

    /// The identity this owner proves.
    pub(crate) fn local_peer_id(&self) -> PeerID {
        self.local
    }

    /// Fresh gates of `max_pending` setups each, under `limits`.
    pub(crate) fn set_setup(&self, max_pending: usize, limits: SetupLimits) {
        let mut setup = lock(&self.setup);
        setup.accept = SetupGate::new(max_pending);
        setup.dial = SetupGate::new(max_pending);
        setup.limits = limits;
    }

    /// The dialling side's idle time, for connections started after this.
    #[cfg(test)]
    pub(crate) fn set_idle(&self, idle: Duration) {
        lock(&self.setup).idle = idle;
    }

    /// Counters of the accept gate: one setup per accepted connection.
    pub(crate) fn accept_stats(&self) -> SetupStats {
        lock(&self.setup).accept.stats()
    }

    /// Counters of the dial gate: one setup per dialled connection.
    pub(crate) fn dial_stats(&self) -> SetupStats {
        lock(&self.setup).dial.stats()
    }

    fn policy(&self, accept: bool, expected: Option<PeerID>) -> (SetupGate, ServiceSecurityPolicy) {
        let setup = lock(&self.setup);
        let gate = if accept { &setup.accept } else { &setup.dial };
        (
            gate.clone(),
            ServiceSecurityPolicy::noise(Alpn::new(MUX_PROTOCOL), expected, setup.limits.clone()),
        )
    }

    /// A stream on `peer`'s live connection, if it has one that takes it.
    /// A connection that has ended is forgotten, and `None` says to dial.
    ///
    /// # Errors
    ///
    /// The protocol name is too long, or the live connection holds as many
    /// streams as Murm opens on one.
    pub(crate) async fn reuse(
        &self,
        peer: PeerID,
        alpn: &Alpn,
    ) -> Result<Option<MuxStream>, TransportError> {
        if alpn.len() > MAX_PROTOCOL_BYTES {
            return Err(backend("connect", "the protocol name is over 512 bytes"));
        }
        let Some(handle) = lock(&self.live).get(&peer).cloned() else {
            return Ok(None);
        };
        match open(&handle, alpn).await {
            Ok(stream) => Ok(Some(stream)),
            Err(Refusal::Full) => Err(full()),
            Err(Refusal::Closed) => {
                self.forget(&handle.shared);
                Ok(None)
            },
        }
    }

    /// Open a stream for `alpn` on `handle`'s connection, just dialled.
    ///
    /// # Errors
    ///
    /// The connection is full or ended as the stream opened.
    pub(crate) async fn stream(
        &self,
        handle: &Handle,
        alpn: &Alpn,
    ) -> Result<MuxStream, TransportError> {
        open(handle, alpn).await.map_err(|refusal| match refusal {
            Refusal::Full => full(),
            Refusal::Closed => backend("connect", "the connection ended as the stream opened"),
        })
    }

    /// Set up a connection over the carrier stream `establish` yields, as the
    /// dialler, and return the connection new streams to its peer go on.
    /// `expected` is the peer the dial must reach, when known.
    ///
    /// # Errors
    ///
    /// The dial gate refuses, the carrier fails, or the handshake does not
    /// prove `expected` declaring yamux.
    pub(crate) async fn dial<S, F>(
        self: &Arc<Self>,
        establish: F,
        expected: Option<PeerID>,
    ) -> Result<Handle, TransportError>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
        F: Future<Output = Result<S, TransportError>>,
    {
        let (gate, policy) = self.policy(false, expected);
        let guard = gate.reserve(&policy).map_err(refused)?;
        let carrier = guard.run(establish).await.map_err(refused)??;
        let (secured, facts, guard) = guard
            .noise_initiator(&self.identity, carrier)
            .await
            .map_err(refused)?;
        let SessionSecurityFacts::Noise(facts) = facts else {
            guard.refused();
            return Err(backend("setup", "the gate reported another profile"));
        };
        guard.admitted().map_err(refused)?;
        let handle = self.start(secured, facts.handshake().clone(), yamux::Mode::Client);
        Ok(self.offer(handle))
    }

    /// Set up an accepted carrier stream as a connection, in a task of its
    /// own. A carrier stream that finds the accept gate full is dropped
    /// unread. False once the owner is gone.
    pub(crate) fn admit<S>(owner: &Weak<Self>, carrier: S) -> bool
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let Some(this) = owner.upgrade() else {
            return false;
        };
        let (gate, policy) = this.policy(true, None);
        let Ok(guard) = gate.reserve(&policy) else {
            return true;
        };
        let identity = Arc::clone(&this.identity);
        let owner = Weak::clone(owner);
        drop(this);
        tokio::spawn(async move {
            let Ok((secured, facts, guard)) = guard.noise_responder(&identity, carrier).await
            else {
                return;
            };
            let SessionSecurityFacts::Noise(facts) = facts else {
                guard.refused();
                return;
            };
            if guard.admitted().is_err() {
                return;
            }
            if let Some(this) = owner.upgrade() {
                let handle = this.start(secured, facts.handshake().clone(), yamux::Mode::Server);
                this.offer(handle);
            }
        });
        true
    }

    /// Start a secured connection's task.
    fn start<S>(
        self: &Arc<Self>,
        secured: PreparedStream<S>,
        facts: NoiseHandshakeFacts,
        mode: yamux::Mode,
    ) -> Handle
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let (idle, deadline) = {
            let setup = lock(&self.setup);
            (setup.idle, setup.limits.timeout)
        };
        let (config, cap) = settings(self.rate);
        let shared = Arc::new(Shared::new(facts));
        let (driver, handle) = Driver::new(
            secured,
            Arc::clone(&shared),
            Arc::clone(&self.inbound),
            Settings {
                mode,
                config,
                cap,
                idle: match mode {
                    yamux::Mode::Client => idle,
                    yamux::Mode::Server => idle * 2,
                },
                deadline,
            },
        );
        let owner = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            driver.run().await;
            if let Some(owner) = owner.upgrade() {
                owner.forget(&shared);
                lock(&owner.drivers).remove(&shared.id);
            }
        });
        // The task marks the connection closed before it removes its entry,
        // so under this lock an ended task is never entered.
        let mut drivers = lock(&self.drivers);
        if !handle.shared.is_closed() {
            drivers.insert(handle.shared.id, task.abort_handle());
        }
        handle
    }

    /// Enter a new connection, returning the one new streams to its peer go
    /// on. Of two live connections to one peer, both sides keep the one the
    /// smaller `PeerID` dialled.
    fn offer(&self, handle: Handle) -> Handle {
        let peer = handle.peer();
        let mut live = lock(&self.live);
        if let Some(current) = live.get(&peer)
            && !current.shared.is_closed()
            && !self.prefers(&handle.shared, &current.shared)
        {
            return current.clone();
        }
        live.insert(peer, handle.clone());
        handle
    }

    fn prefers(&self, new: &Shared, current: &Shared) -> bool {
        let peer = new.facts.peer();
        let smaller = if self.local.to_bytes() < peer.to_bytes() {
            self.local
        } else {
            peer
        };
        new.facts.initiator() == smaller && current.facts.initiator() != smaller
    }

    /// Stop putting new streams on a connection.
    fn forget(&self, shared: &Shared) {
        let mut live = lock(&self.live);
        let peer = shared.facts.peer();
        if live
            .get(&peer)
            .is_some_and(|handle| handle.shared.id == shared.id)
        {
            live.remove(&peer);
        }
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        for (_, task) in lock(&self.drivers).drain() {
            task.abort();
        }
    }
}

fn full() -> TransportError {
    backend(
        "connect",
        "the connection holds as many streams as it takes",
    )
}

/// Open a stream and write its protocol frame.
async fn open(handle: &Handle, alpn: &Alpn) -> Result<MuxStream, Refusal> {
    let mut counted = handle.open().await?;
    write_len_prefixed(&mut counted.stream, alpn.as_bytes())
        .await
        .map_err(|_| Refusal::Closed)?;
    Ok(MuxStream::new(counted, alpn.clone()))
}

/// Dials that wait their turn by key, so concurrent dials to one peer make
/// one connection. Keys are kept once used.
pub(crate) struct Turns<K>(StdMutex<HashMap<K, Arc<Mutex<()>>>>);

impl<K: Eq + Hash> Turns<K> {
    pub(crate) fn new() -> Self {
        Self(StdMutex::new(HashMap::new()))
    }

    /// Wait for `key`'s turn; it ends when the guard drops.
    pub(crate) async fn take(&self, key: K) -> OwnedMutexGuard<()> {
        let turn = Arc::clone(lock(&self.0).entry(key).or_default());
        turn.lock_owned().await
    }
}
