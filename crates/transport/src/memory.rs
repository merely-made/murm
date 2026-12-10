// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! In-process [`Transport`] implementation for tests.
//!
//! [`MemoryTransport`] connects two simulated peers via tokio
//! [`DuplexStream`]s, with per-ALPN channels lazily created. It's the
//! test fixture for protocol-level integration tests in `murm-sync`
//! and elsewhere — exercise full protocol flows between two peers
//! without bringing up real iroh / network I/O.
//!
//! ## Status
//!
//! Test-fixture quality, not production. Optimized for clarity and test
//! ergonomics, not performance or pairwise-scale correctness. Specifically:
//!
//! - Only peers built together can talk: `MemoryTransport::pair(node_a,
//!   node_b)` yields two transports that connect to each other, and
//!   `MemoryTransport::mesh` any number that all do.
//! - Buffer size for each `DuplexStream` is 64 KiB. Large messages may
//!   hit backpressure — fine for tests, not modeled for production.
//! - No simulated network failures, latency, or reordering.
//!
//! ## Quick start
//!
//! ```ignore
//! use transport::{Alpn, PeerID, Transport};
//! use transport::memory::MemoryTransport;
//! use identity::{IdentityProvider, InMemoryProvider};
//!
//! let alice_id = PeerID::from_public_key(
//!     InMemoryProvider::from_seed([1; 32]).master_public_key(),
//! );
//! let bob_id = PeerID::from_public_key(
//!     InMemoryProvider::from_seed([2; 32]).master_public_key(),
//! );
//!
//! let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
//! let alpn = Alpn::new("murm/sync/v1");
//!
//! let connect_fut = alice.connect(bob_id, alpn.clone());
//! let accept_fut = bob.accept(alpn);
//! let (alice_stream, bob_stream) =
//!     tokio::join!(connect_fut, accept_fut);
//! // both streams are open and connected
//! ```

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use tokio::io::{DuplexStream, duplex};
use tokio::sync::{Mutex as TokioMutex, mpsc};

use crate::{AcceptedSession, Alpn, IngressContext, PeerID, Transport, TransportError};

/// Default duplex buffer size (64 KiB).
const DUPLEX_BUF: usize = 64 * 1024;

/// One mpsc channel per (transport, ALPN). Both ends of the pair can hold
/// `Sender` clones; the `Receiver` is wrapped in [`TokioMutex`] so a single
/// active `accept()` call has exclusive access.
struct PerAlpnChannel {
    tx: mpsc::UnboundedSender<Arrival>,
    rx: Arc<TokioMutex<mpsc::UnboundedReceiver<Arrival>>>,
}

/// A stream and the node that opened it.
type Arrival = (PeerID, DuplexStream);

/// The name a published address carries for this carrier.
pub const CARRIER_NAME: &str = "memory";
const ADDRESS_PREFIX: &str = "memory:";

impl Clone for PerAlpnChannel {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            rx: Arc::clone(&self.rx),
        }
    }
}

type ChannelMap = Arc<Mutex<HashMap<Alpn, PerAlpnChannel>>>;

fn get_or_create_channel(map: &ChannelMap, alpn: &Alpn) -> PerAlpnChannel {
    let mut guard = map.lock().unwrap();
    guard
        .entry(alpn.clone())
        .or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            PerAlpnChannel {
                tx,
                rx: Arc::new(TokioMutex::new(rx)),
            }
        })
        .clone()
}

/// Test-fixture in-process [`Transport`] connecting peers built together.
///
/// Construct with [`MemoryTransport::pair`] or [`MemoryTransport::mesh`].
pub struct MemoryTransport {
    peer_id: PeerID,
    /// Streams *arriving at this transport* (used by `accept`).
    incoming: ChannelMap,
    /// Each other node's `incoming` map (used by `connect`).
    routes: HashMap<PeerID, ChannelMap>,
    /// The peers whose published address this transport took.
    learned: Mutex<HashSet<PeerID>>,
}

impl MemoryTransport {
    /// Create two paired transports that can connect to each other.
    ///
    /// `node_a` and `node_b` should differ — connecting from `a` to `a`'s
    /// own `peer_id` is rejected with [`TransportError::ConnectionRefused`].
    pub fn pair(node_a: PeerID, node_b: PeerID) -> (MemoryTransport, MemoryTransport) {
        let a_incoming: ChannelMap = Arc::new(Mutex::new(HashMap::new()));
        let b_incoming: ChannelMap = Arc::new(Mutex::new(HashMap::new()));
        let a = Self::node(node_a, &a_incoming, [(node_b, Arc::clone(&b_incoming))]);
        let b = Self::node(node_b, &b_incoming, [(node_a, Arc::clone(&a_incoming))]);
        (a, b)
    }

    /// Create transports that can each connect to every other, in the order
    /// of `nodes`, which should all differ.
    pub fn mesh(nodes: &[PeerID]) -> Vec<MemoryTransport> {
        let inboxes: Vec<ChannelMap> = nodes.iter().map(|_| ChannelMap::default()).collect();
        let others = |own: usize| {
            let all = nodes.iter().copied().zip(inboxes.iter().cloned());
            all.enumerate()
                .filter(move |(index, _)| *index != own)
                .map(|(_, route)| route)
        };
        let node = |(index, id): (usize, &PeerID)| Self::node(*id, &inboxes[index], others(index));
        nodes.iter().enumerate().map(node).collect()
    }

    fn node(
        peer_id: PeerID,
        incoming: &ChannelMap,
        routes: impl IntoIterator<Item = (PeerID, ChannelMap)>,
    ) -> Self {
        Self {
            peer_id,
            incoming: Arc::clone(incoming),
            routes: routes.into_iter().collect(),
            learned: Mutex::default(),
        }
    }

    /// This node's address, for a peer's [`Transport::learn_address`] under
    /// [`CARRIER_NAME`].
    pub fn address(&self) -> String {
        address_of(self.peer_id)
    }

    /// Whether this transport took a published address for `peer`.
    ///
    /// # Panics
    ///
    /// Never: the set's lock is only held for an insert or a lookup.
    pub fn knows_address(&self, peer: PeerID) -> bool {
        self.learned.lock().unwrap().contains(&peer)
    }
}

fn address_of(peer: PeerID) -> String {
    let hex: String = peer.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("{ADDRESS_PREFIX}{hex}")
}

impl Transport for MemoryTransport {
    fn carrier_context(&self) -> IngressContext {
        IngressContext::memory()
    }

    /// Whether this fixture was built with a route to `peer`.
    fn holds_route(&self, peer: PeerID) -> Option<bool> {
        Some(self.routes.contains_key(&peer))
    }

    type Stream = DuplexStream;

    fn local_peer_id(&self) -> PeerID {
        self.peer_id
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<DuplexStream, TransportError> {
        let route = self.routes.get(&peer);
        let route = route.ok_or(TransportError::ConnectionRefused)?;
        let (peer_end, my_end) = duplex(DUPLEX_BUF);
        let channel = get_or_create_channel(route, &alpn);
        channel
            .tx
            .send((self.peer_id, peer_end))
            .map_err(|_| TransportError::Closed)?;
        Ok(my_end)
    }

    /// A `memory` address is `memory:` and the peer's key in hex.
    async fn learn_address(
        &self,
        peer: PeerID,
        carrier: &str,
        endpoint: &str,
    ) -> Result<bool, TransportError> {
        if carrier != CARRIER_NAME {
            return Ok(false);
        }
        if endpoint != address_of(peer) {
            return Err(TransportError::Backend(
                "the address names another peer".into(),
            ));
        }
        self.learned.lock().unwrap().insert(peer);
        Ok(true)
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<crate::OutboundSession<DuplexStream>, TransportError> {
        let stream = self.connect(peer, alpn.clone()).await?;
        Ok(crate::OutboundSession::new(
            stream,
            alpn,
            Some(self.peer_id),
            None,
            IngressContext::memory(),
        ))
    }

    async fn accept(&self, alpn: Alpn) -> Result<AcceptedSession<DuplexStream>, TransportError> {
        let channel = get_or_create_channel(&self.incoming, &alpn);
        let mut rx = channel.rx.lock().await;
        let (from, stream) = rx.recv().await.ok_or(TransportError::Closed)?;
        // The fixture built every node, so the counterparty is known by
        // construction — this is knowledge the fixture genuinely has, not a
        // claim read off the wire.
        Ok(AcceptedSession::new(
            stream,
            alpn,
            Some(from),
            IngressContext::memory(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use identity::{IdentityProvider, InMemoryProvider};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn alice_bob_ids() -> (PeerID, PeerID) {
        let a = PeerID::from_public_key(InMemoryProvider::from_seed([1; 32]).master_public_key());
        let b = PeerID::from_public_key(InMemoryProvider::from_seed([2; 32]).master_public_key());
        (a, b)
    }

    #[tokio::test]
    async fn pair_local_peer_ids_match_construction() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        assert_eq!(alice.local_peer_id(), alice_id);
        assert_eq!(bob.local_peer_id(), bob_id);
    }

    #[tokio::test]
    async fn connect_then_accept_yields_paired_streams() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        let alpn = Alpn::new("mere/test/v1");

        let connect_fut = alice.connect(bob_id, alpn.clone());
        let accept_fut = bob.accept(alpn);

        let (alice_res, bob_res) = tokio::join!(connect_fut, accept_fut);
        let _alice_stream = alice_res.expect("connect failed");
        let _bob_stream = bob_res.expect("accept failed");
    }

    #[tokio::test]
    async fn bytes_round_trip_through_paired_streams() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        let alpn = Alpn::new("mere/test/v1");

        let connect_fut = alice.connect(bob_id, alpn.clone());
        let accept_fut = bob.accept(alpn);
        let (alice_res, bob_res) = tokio::join!(connect_fut, accept_fut);
        let mut alice_stream = alice_res.unwrap();
        let mut bob_stream = bob_res.unwrap().into_stream();

        // Alice writes; bob reads.
        let payload = b"hello over the memory transport";
        alice_stream.write_all(payload).await.unwrap();
        alice_stream.flush().await.unwrap();
        let mut buf = vec![0u8; payload.len()];
        bob_stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(buf, payload);

        // And the reverse.
        let reply = b"got it";
        bob_stream.write_all(reply).await.unwrap();
        bob_stream.flush().await.unwrap();
        let mut buf = vec![0u8; reply.len()];
        alice_stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(buf, reply);
    }

    #[tokio::test]
    async fn connect_to_wrong_peer_is_refused() {
        let (alice_id, bob_id) = alice_bob_ids();
        let charlie_id =
            PeerID::from_public_key(InMemoryProvider::from_seed([3; 32]).master_public_key());
        let (alice, _bob) = MemoryTransport::pair(alice_id, bob_id);

        let result = alice.connect(charlie_id, Alpn::new("mere/test/v1")).await;
        assert!(matches!(result, Err(TransportError::ConnectionRefused)));
    }

    #[tokio::test]
    async fn different_alpns_route_independently() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);

        let sync_alpn = Alpn::new("murm/sync/v1");
        let coop_alpn = Alpn::new("mere/coop/v1");

        // Alice connects on sync; bob accepts on sync.
        let sync_pair = tokio::join!(
            alice.connect(bob_id, sync_alpn.clone()),
            bob.accept(sync_alpn.clone())
        );
        assert!(sync_pair.0.is_ok());
        assert!(sync_pair.1.is_ok());

        // Alice connects on co-op; bob accepts on co-op. Independent
        // channel — doesn't interact with the sync streams above.
        let coop_pair = tokio::join!(
            alice.connect(bob_id, coop_alpn.clone()),
            bob.accept(coop_alpn.clone())
        );
        assert!(coop_pair.0.is_ok());
        assert!(coop_pair.1.is_ok());
    }

    #[tokio::test]
    async fn multiple_concurrent_connects_on_same_alpn_each_get_their_stream() {
        // A protocol handler running an accept loop should be able to
        // service multiple incoming connections on the same ALPN.
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        let alpn = Alpn::new("mere/test/v1");

        // Three concurrent connects from Alice.
        let alpn_clone = alpn.clone();
        let connect_a = alice.connect(bob_id, alpn_clone.clone());
        let connect_b = alice.connect(bob_id, alpn_clone.clone());
        let connect_c = alice.connect(bob_id, alpn_clone);

        // Three sequential accepts on Bob.
        let accept_a = bob.accept(alpn.clone());
        let accept_b = bob.accept(alpn.clone());
        let accept_c = bob.accept(alpn);

        let ((ca, cb, cc), (aa, ab, ac)) = tokio::join!(
            async { tokio::join!(connect_a, connect_b, connect_c) },
            async { tokio::join!(accept_a, accept_b, accept_c) }
        );

        assert!(ca.is_ok() && cb.is_ok() && cc.is_ok());
        assert!(aa.is_ok() && ab.is_ok() && ac.is_ok());
    }
}
