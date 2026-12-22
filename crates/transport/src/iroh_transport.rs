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

pub struct IrohTransport {
    endpoint: iroh::Endpoint,
    peer_id: PeerID,
    network_id: NetworkId,
    lookup: MemoryLookup,
    lan: Option<lan::Lan>,
    queues: AcceptQueues,
    protocols: Protocols,
    open: OpenConnections,
    outcomes: Outcomes,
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

pub const CARRIER_NAME: &str = "iroh";

impl IrohTransport {
    #[cfg(any(test, feature = "test-identity"))]
    pub fn builder(master: &Ed25519Keypair) -> IrohTransportBuilder<'static> {
        let mut seed = master.to_seed();
        let builder = Self::builder_from_seed_ref(&seed);
        seed.zeroize();
        builder
    }

    pub fn builder_for(key: &impl CarrierKeypair) -> IrohTransportBuilder<'static> {
        let mut seed = key.keypair().to_seed();
        let builder = Self::builder_from_seed_ref(&seed);
        seed.zeroize();
        builder
    }

    pub fn builder_from_seed_ref(signing_seed: &[u8; 32]) -> IrohTransportBuilder<'static> {
        IrohTransportBuilder::new(hold(signing_seed))
    }

    pub fn network_id(&self) -> NetworkId {
        self.network_id
    }

    pub fn endpoint(&self) -> &iroh::Endpoint {
        &self.endpoint
    }

    pub fn address_signer(&self) -> AddressSigner {
        AddressSigner::new(&self.signing)
    }

    pub async fn endpoint_addr(&self) -> Result<EndpointAddr, TransportError> {
        Ok(crate::iroh_carrier::endpoint_addr(&self.endpoint).await)
    }

    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.endpoint.bound_sockets()
    }

    pub async fn close(&self) -> Result<(), TransportError> {
        self.endpoint.close().await;
        Ok(())
    }

    pub async fn add_peer(&self, addr: EndpointAddr) -> Result<(), TransportError> {
        if let Some(lan) = self.lan {
            lan.validate(&addr)?;
        }
        self.lookup.add_endpoint_info(addr);
        Ok(())
    }

    pub async fn ticket(&self) -> Result<String, TransportError> {
        let addr = self.endpoint_addr().await?;
        Ok(EndpointTicket::from(addr).to_string())
    }

    pub async fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let (peer, addr) = crate::iroh_carrier::parse_ticket(ticket)?;
        self.add_peer(addr).await?;
        Ok(peer)
    }

    pub async fn peer_ticket(&self, peer: PeerID) -> Result<Option<String>, TransportError> {
        crate::iroh_carrier::peer_ticket(&self.endpoint, peer).await
    }

    pub async fn peer_paths(&self, peer: PeerID) -> Result<Vec<PeerPath>, TransportError> {
        crate::iroh_carrier::peer_paths(&self.endpoint, peer).await
    }

    pub fn open_connections(&self, peer: PeerID) -> usize {
        self.open.count(&peer.to_bytes())
    }

    pub fn outcomes(&self) -> broadcast::Receiver<Arc<ConnectionOutcome>> {
        self.outcomes.subscribe()
    }

    pub async fn connect_raw(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> Result<Connection, TransportError> {
        self.dial(peer, salted_alpn(alpn, &self.network_id)).await
    }

    pub async fn connect_exact(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> Result<Connection, TransportError> {
        self.dial(peer, alpn.to_vec()).await
    }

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

    pub fn accept_protocol(&self, alpn: &[u8], handler: impl ProtocolHandler) {
        self.protocols.insert(
            &self.endpoint,
            salted_alpn(alpn, &self.network_id),
            Arc::new(handler),
        );
    }

    pub fn accept_protocol_exact(&self, alpn: &[u8], handler: impl ProtocolHandler) -> u64 {
        self.protocols
            .insert(&self.endpoint, alpn.to_vec(), Arc::new(handler))
    }

    pub fn stop_protocol(&self, alpn: &[u8]) -> bool {
        self.protocols
            .remove(&self.endpoint, &salted_alpn(alpn, &self.network_id))
    }

    pub fn stop_protocol_exact(&self, alpn: &[u8]) -> bool {
        self.protocols.remove(&self.endpoint, alpn)
    }

    pub fn stop_registration(&self, alpn: &[u8], registration: u64) -> bool {
        self.protocols
            .remove_registration(&self.endpoint, alpn, registration)
    }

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

    pub async fn accept_observed(
        &self,
        alpn: Alpn,
    ) -> Result<(AcceptedSession<IrohStream>, Instant), TransportError> {
        self.queues.recv(alpn).await
    }

    pub fn stop_accepting(&self, alpn: &Alpn) {
        self.queues.remove(alpn);
    }
}

impl IrohTransport {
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
mod relay_only_tests;
#[cfg(test)]
mod tests;
