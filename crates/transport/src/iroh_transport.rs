// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! [`IrohTransport`]: a carrier that binds its own `iroh::Endpoint`.
//!
//! It binds the endpoint p2panda-net's actor used to bind, and runs its own
//! accept loop and protocol table, so it needs no overlay to carry streams
//! and blobs. Nothing on the wire differs from that older shape: Mere ALPNs
//! and blobs are salted with the network id as p2panda-net salted them
//! ([`network`]).
//!
//! It keeps its own address store, fed by [`add_peer`](IrohTransport::add_peer)
//! and tickets, which iroh consults on every dial, and reports every
//! connection on [`outcomes`](IrohTransport::outcomes) for an overlay to keep
//! a richer address book from (decision 8). Gossip, discovery and topics are
//! not here; they belong to the overlay.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use identity::CarrierKeypair;
#[cfg(any(test, feature = "test-identity"))]
use identity::Ed25519Keypair;
use iroh::EndpointAddr;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{ConnectOptions, Connection, QuicTransportConfig};
use iroh::protocol::ProtocolHandler;
use iroh_tickets::endpoint::EndpointTicket;
use tokio::sync::broadcast;
use tokio::time::Instant;
use zeroize::Zeroize;

mod builder;
mod lan;
pub mod network;
mod outcome;
mod protocols;
mod signer;

pub use builder::{
    DEFAULT_BIND_WIPE, DEFAULT_KEEP_ALIVE, DEFAULT_MAX_IDLE_TIMEOUT, DEFAULT_OUTCOME_CAPACITY,
    DEFAULT_SEGMENTATION_OFFLOAD, IrohTransportBuilder,
};
pub use network::{DEFAULT_NETWORK_ID, NetworkId};
pub use outcome::{ConnectionDirection, ConnectionOutcome};
pub use signer::AddressSigner;

use crate::iroh_carrier::bounded_accept::AcceptQueues;
use crate::iroh_carrier::open_connections::OpenConnections;
use crate::iroh_carrier::{BoundedAcceptHandle, IrohStream, hold};
use crate::peer_route::PeerPath;
use crate::{AcceptedSession, Alpn, IngressContext, PeerID, Transport, TransportError};
use network::salted_alpn;
use outcome::Outcomes;
use protocols::{AcceptLoop, Protocols};

/// An iroh carrier that owns its endpoint.
pub struct IrohTransport {
    endpoint: iroh::Endpoint,
    peer_id: PeerID,
    network_id: NetworkId,
    /// The address store iroh resolves dials from.
    lookup: MemoryLookup,
    lan: Option<lan::Lan>,
    queues: AcceptQueues,
    protocols: Protocols,
    /// Connections open per remote, from the handshake hook.
    open: OpenConnections,
    outcomes: Outcomes,
    /// What [`AddressSigner`]s point at; they hold it weakly (decision 2).
    signing: Arc<iroh::Endpoint>,
    _accept_loop: AcceptLoop,
}

impl std::fmt::Debug for IrohTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IrohTransport")
            .field("peer_id", &self.peer_id)
            .finish_non_exhaustive()
    }
}

/// The name a published address carries for this carrier.
pub const CARRIER_NAME: &str = "iroh";

impl IrohTransport {
    /// Start a builder from a throwaway keypair, for tests and probes.
    #[cfg(any(test, feature = "test-identity"))]
    pub fn builder(master: &Ed25519Keypair) -> IrohTransportBuilder<'static> {
        let mut seed = master.to_seed();
        let builder = Self::builder_from_seed_ref(&seed);
        seed.zeroize();
        builder
    }

    /// Start a transport from a custodied key: a derived persona key or an
    /// unassociated one. The production constructor (vault lock plan, ruling
    /// 96).
    pub fn builder_for(key: &impl CarrierKeypair) -> IrohTransportBuilder<'static> {
        let mut seed = key.keypair().to_seed();
        let builder = Self::builder_from_seed_ref(&seed);
        seed.zeroize();
        builder
    }

    /// Start a builder from borrowed Ed25519 seed material, copied once into
    /// the builder's held seed (ruling 51).
    pub fn builder_from_seed_ref(signing_seed: &[u8; 32]) -> IrohTransportBuilder<'static> {
        IrohTransportBuilder::new(hold(signing_seed))
    }

    /// The network id Mere ALPNs are salted with.
    pub fn network_id(&self) -> NetworkId {
        self.network_id
    }

    /// The bound iroh endpoint, for an overlay that runs its own protocols on
    /// it. Close it through [`close`](Self::close), not here.
    pub fn endpoint(&self) -> &iroh::Endpoint {
        &self.endpoint
    }

    /// A signer over the key this endpoint already holds, for an overlay's
    /// address records (decision 2). It holds the endpoint weakly and signs
    /// nothing once this transport is gone.
    pub fn address_signer(&self) -> AddressSigner {
        AddressSigner::new(&self.signing)
    }

    /// This node's dialable [`EndpointAddr`], with wildcard binds also
    /// rewritten to loopback for in-process peers.
    pub async fn endpoint_addr(&self) -> Result<EndpointAddr, TransportError> {
        Ok(crate::iroh_carrier::endpoint_addr(&self.endpoint).await)
    }

    /// The sockets the endpoint is bound to, as the system reports them.
    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.endpoint.bound_sockets()
    }

    /// Gracefully stop the endpoint; dropping it instead aborts its
    /// connections.
    pub async fn close(&self) -> Result<(), TransportError> {
        self.endpoint.close().await;
        Ok(())
    }

    /// Add a peer's addresses to this transport's store, so a dial by
    /// [`PeerID`] resolves. Adds to what the store already holds.
    pub async fn add_peer(&self, addr: EndpointAddr) -> Result<(), TransportError> {
        if let Some(lan) = self.lan {
            lan.validate(&addr)?;
        }
        self.lookup.add_endpoint_info(addr);
        Ok(())
    }

    /// This node's dialable address as a shareable ticket string.
    pub async fn ticket(&self) -> Result<String, TransportError> {
        let addr = self.endpoint_addr().await?;
        Ok(EndpointTicket::from(addr).to_string())
    }

    /// Parse a peer's ticket, store its addresses, and return its [`PeerID`].
    pub async fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let (peer, addr) = crate::iroh_carrier::parse_ticket(ticket)?;
        self.add_peer(addr).await?;
        Ok(peer)
    }

    /// The addresses iroh holds for `peer` as a ticket, sorted so one address
    /// set always yields one string; `None` when it holds none.
    pub async fn peer_ticket(&self, peer: PeerID) -> Result<Option<String>, TransportError> {
        crate::iroh_carrier::peer_ticket(&self.endpoint, peer).await
    }

    /// Every address iroh holds for `peer`, each marked active when it
    /// carries traffic now. iroh's path state alone.
    pub async fn peer_paths(&self, peer: PeerID) -> Result<Vec<PeerPath>, TransportError> {
        crate::iroh_carrier::peer_paths(&self.endpoint, peer).await
    }

    /// Connections to `peer` open on this endpoint now, whichever protocol
    /// or side opened them.
    pub fn open_connections(&self, peer: PeerID) -> usize {
        self.open.count(&peer.to_bytes())
    }

    /// Subscribe to connection outcomes from now on.
    pub fn outcomes(&self) -> broadcast::Receiver<Arc<ConnectionOutcome>> {
        self.outcomes.subscribe()
    }

    /// Open a raw iroh `Connection` to `peer` for Mere protocol `alpn`,
    /// salted with the network id. What
    /// [`BlobStore::fetch_from`](crate::BlobStore::fetch_from) dials.
    pub async fn connect_raw(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> Result<Connection, TransportError> {
        self.dial(peer, salted_alpn(alpn, &self.network_id)).await
    }

    /// Open a raw iroh `Connection` to `peer` under the exact ALPN, for a
    /// stock protocol mounted with
    /// [`accept_protocol_exact`](Self::accept_protocol_exact).
    pub async fn connect_exact(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> Result<Connection, TransportError> {
        self.dial(peer, alpn.to_vec()).await
    }

    /// Dial `addr` under exactly `wire_alpn`, with `config` in place of this
    /// carrier's QUIC settings when given. Reports the outcome like every
    /// other dial.
    pub async fn connect_addr(
        &self,
        addr: EndpointAddr,
        wire_alpn: &[u8],
        config: Option<QuicTransportConfig>,
    ) -> Result<Connection, TransportError> {
        if let Some(lan) = self.lan {
            lan.validate(&addr)?;
        }
        let peer = PeerID::from_bytes(addr.id.as_bytes())
            .map_err(|e| TransportError::Backend(format!("peer key: {e}")))?;
        let mut options = ConnectOptions::default();
        if let Some(config) = config {
            options = options.with_transport_config(config);
        }
        let result = match self
            .endpoint
            .connect_with_opts(addr, wire_alpn, options)
            .await
        {
            Ok(connecting) => connecting.await.map_err(|e| format!("{e}")),
            Err(e) => Err(format!("{e}")),
        };
        self.outcomes.outbound(peer, result.is_ok());
        result.map_err(|e| TransportError::Backend(format!("connect: {e}")))
    }

    async fn dial(&self, peer: PeerID, wire_alpn: Vec<u8>) -> Result<Connection, TransportError> {
        let id = iroh::PublicKey::from_bytes(&peer.to_bytes())
            .map_err(|e| TransportError::Backend(format!("peer key: {e}")))?;
        let result = self.endpoint.connect(id, &wire_alpn).await;
        self.outcomes.outbound(peer, result.is_ok());
        result.map_err(|e| TransportError::Backend(format!("connect: {e}")))
    }

    /// Mount an outside iroh protocol under Mere protocol `alpn`, salted with
    /// the network id.
    pub fn accept_protocol(&self, alpn: &[u8], handler: impl ProtocolHandler) {
        self.protocols.insert(
            &self.endpoint,
            salted_alpn(alpn, &self.network_id),
            Arc::new(handler),
        );
    }

    /// Mount a stock iroh protocol under its exact ALPN. Returns the
    /// registration's id, for [`stop_registration`](Self::stop_registration).
    pub fn accept_protocol_exact(&self, alpn: &[u8], handler: impl ProtocolHandler) -> u64 {
        self.protocols
            .insert(&self.endpoint, alpn.to_vec(), Arc::new(handler))
    }

    /// Withdraw a protocol mounted with
    /// [`accept_protocol`](Self::accept_protocol). Returns whether one was.
    pub fn stop_protocol(&self, alpn: &[u8]) -> bool {
        self.protocols
            .remove(&self.endpoint, &salted_alpn(alpn, &self.network_id))
    }

    /// Withdraw a protocol mounted with
    /// [`accept_protocol_exact`](Self::accept_protocol_exact). Returns
    /// whether one was.
    pub fn stop_protocol_exact(&self, alpn: &[u8]) -> bool {
        self.protocols.remove(&self.endpoint, alpn)
    }

    /// [`stop_protocol_exact`](Self::stop_protocol_exact), only while the
    /// handler mounted as `registration` is still the one mounted.
    pub fn stop_registration(&self, alpn: &[u8], registration: u64) -> bool {
        self.protocols
            .remove_registration(&self.endpoint, alpn, registration)
    }

    /// Register a bounded opt-in protocol. Capacity is reserved before
    /// first-stream waiting and retained until dequeue; a full route closes
    /// new connections immediately.
    pub fn register_bounded_alpn(
        &self,
        alpn: Alpn,
        capacity: usize,
        first_stream_timeout: Duration,
    ) -> Result<BoundedAcceptHandle, TransportError> {
        let (handler, handle) =
            self.queues
                .bounded(&alpn, capacity, first_stream_timeout, self.peer_id)?;
        self.accept_protocol(alpn.as_bytes(), handler);
        Ok(handle)
    }

    /// Dequeue a stream together with its carrier-observed arrival time.
    pub async fn accept_observed(
        &self,
        alpn: Alpn,
    ) -> Result<(AcceptedSession<IrohStream>, Instant), TransportError> {
        self.queues.recv(alpn).await
    }

    /// Stop accepting a queued protocol and release its queued streams.
    pub fn stop_accepting(&self, alpn: &Alpn) {
        self.queues.remove(alpn);
    }
}

impl IrohTransport {
    /// Open this carrier's stream for Mere protocol `alpn` on a connection
    /// dialled some other way, e.g. by an overlay that resolved the address.
    pub async fn open_stream(
        &self,
        conn: Connection,
        alpn: Alpn,
    ) -> Result<IrohStream, TransportError> {
        let (send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| TransportError::Backend(format!("open_bi: {e}")))?;
        Ok(IrohStream::new(send, recv, conn, self.peer_id, alpn))
    }
}

impl Transport for IrohTransport {
    fn carrier_context(&self) -> IngressContext {
        IngressContext::iroh()
    }

    type Stream = IrohStream;

    fn local_peer_id(&self) -> PeerID {
        self.peer_id
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<IrohStream, TransportError> {
        let conn = self.connect_raw(peer, alpn.as_bytes()).await?;
        self.open_stream(conn, alpn).await
    }

    async fn accept(&self, alpn: Alpn) -> Result<AcceptedSession<IrohStream>, TransportError> {
        self.accept_observed(alpn).await.map(|(session, _)| session)
    }

    /// An `iroh` address is the peer's endpoint ticket.
    async fn learn_address(
        &self,
        peer: PeerID,
        carrier: &str,
        endpoint: &str,
    ) -> Result<bool, TransportError> {
        if carrier != CARRIER_NAME {
            return Ok(false);
        }
        let (named, addr) = crate::iroh_carrier::parse_ticket(endpoint)?;
        if named != peer {
            return Err(TransportError::Backend(
                "the address names another peer".into(),
            ));
        }
        self.add_peer(addr).await?;
        Ok(true)
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<crate::OutboundSession<IrohStream>, TransportError> {
        let stream = self.connect(peer, alpn.clone()).await?;
        Ok(crate::OutboundSession::new(
            stream,
            alpn,
            Some(self.peer_id),
            None,
            IngressContext::iroh(),
        ))
    }
}

#[cfg(test)]
mod bind_port_tests;
#[cfg(test)]
mod tests;
