// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! [`IrohOverlay`] and its builder: the mount itself.

use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointAddr;
use muniment::{JsonCodec, MemoryBackend};
use murm_overlay::address_book::AddressBookStoreHandle;
use murm_overlay::addrs::NodeInfo;
use murm_overlay::discovery::DiscoveryConfig;
use murm_overlay::gossip::GossipHandle;
use murm_overlay::iroh_endpoint::{
    DEFAULT_OBSERVED_ADDRESS_CAPACITY, DEFAULT_OBSERVED_ADDRESS_TTL,
};
use murm_overlay::iroh_mdns::MdnsDiscoveryMode;
use murm_overlay::{AddressBook, CarrierHandle, Discovery, Gossip, MdnsDiscovery};
use p2panda_core::Topic;
use transport::{
    AcceptedSession, Alpn, IngressContext, IrohStream, IrohTransport, OutboundSession, PeerID,
    Transport, TransportError,
};

use super::carrier::IrohCarrier;
use crate::MunimentAddressBook;

/// The address book's store: in memory, over muniment.
pub(super) type AddressStore = MunimentAddressBook<MemoryBackend, JsonCodec>;

pub(super) fn backend(what: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("{what}: {error}"))
}

/// What to start on the carrier. Nothing is on unless asked for.
#[derive(Clone, Debug)]
pub struct IrohOverlayBuilder {
    mdns: Option<MdnsDiscoveryMode>,
    discovery: Option<DiscoveryConfig>,
    gossip: bool,
    observed_address_capacity: usize,
    observed_address_ttl: Duration,
}

impl Default for IrohOverlayBuilder {
    fn default() -> Self {
        Self {
            mdns: None,
            discovery: None,
            gossip: false,
            observed_address_capacity: DEFAULT_OBSERVED_ADDRESS_CAPACITY,
            observed_address_ttl: DEFAULT_OBSERVED_ADDRESS_TTL,
        }
    }
}

impl IrohOverlayBuilder {
    /// mDNS, so peers on the same local network fill the address book.
    pub fn mdns(mut self, mode: MdnsDiscoveryMode) -> Self {
        self.mdns = Some(mode);
        self
    }

    /// Random-walk discovery with the default [`DiscoveryConfig`].
    pub fn discovery(self) -> Self {
        self.discovery_config(DiscoveryConfig::default())
    }

    /// Random-walk discovery with this config.
    pub fn discovery_config(mut self, config: DiscoveryConfig) -> Self {
        self.discovery = Some(config);
        self
    }

    /// The gossip overlay, for [`IrohOverlay::subscribe`] and log sync.
    pub fn gossip(mut self) -> Self {
        self.gossip = true;
        self
    }

    /// Inbound addresses kept as dial hints for the overlay's own dials;
    /// zero turns them off.
    pub fn observed_address_capacity(mut self, capacity: usize) -> Self {
        self.observed_address_capacity = capacity;
        self
    }

    /// How long an observed inbound address stays a dial hint.
    pub fn observed_address_ttl(mut self, ttl: Duration) -> Self {
        self.observed_address_ttl = ttl;
        self
    }

    /// Mount on `carrier`: address book and its lookup first, then mDNS,
    /// discovery and gossip (decision 9).
    pub async fn mount(self, carrier: Arc<IrohTransport>) -> Result<IrohOverlay, TransportError> {
        let address_store = AddressStore::new(MemoryBackend::new());
        let address_book = AddressBook::builder()
            .store(AddressBookStoreHandle::new(address_store.clone()))
            .spawn()
            .await
            .map_err(|e| backend("address book", e))?;
        let iroh_carrier = IrohCarrier(Arc::clone(&carrier));
        let signer = iroh_carrier.signer();
        let handle = CarrierHandle::builder(Arc::new(iroh_carrier), address_book.clone(), signer)
            .observed_address_capacity(self.observed_address_capacity)
            .observed_address_ttl(self.observed_address_ttl)
            .spawn()
            .map_err(|e| backend("mount", e))?;
        let mdns = match self.mdns {
            Some(mode) => Some(
                MdnsDiscovery::builder(address_book.clone(), handle.clone())
                    .mode(mode)
                    .spawn()
                    .await
                    .map_err(|e| backend("mdns", e))?,
            ),
            None => None,
        };
        let discovery = match self.discovery {
            Some(config) => Some(
                Discovery::builder(address_book.clone(), handle.clone())
                    .config(config)
                    .spawn()
                    .await
                    .map_err(|e| backend("discovery", e))?,
            ),
            None => None,
        };
        let gossip = match self.gossip {
            true => Some(
                Gossip::builder(address_book.clone(), handle.clone())
                    .spawn()
                    .await
                    .map_err(|e| backend("gossip", e))?,
            ),
            false => None,
        };
        Ok(IrohOverlay {
            gossip,
            _discovery: discovery,
            _mdns: mdns,
            handle,
            address_book,
            address_store,
            carrier,
        })
    }
}

/// The overlay mounted on one [`IrohTransport`].
///
/// A [`Transport`] itself, handing every stream to its carrier, so a host
/// that held the old combined transport holds this in its place. Dropping it
/// stops the overlay and leaves the carrier and its endpoint up.
pub struct IrohOverlay {
    // Field order is drop order: the services, the mount, then the carrier.
    pub(super) gossip: Option<Gossip>,
    _discovery: Option<Discovery>,
    _mdns: Option<MdnsDiscovery>,
    handle: CarrierHandle,
    pub(super) address_book: AddressBook,
    pub(super) address_store: AddressStore,
    pub(super) carrier: Arc<IrohTransport>,
}

impl std::fmt::Debug for IrohOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IrohOverlay")
            .field("peer", &self.carrier.local_peer_id())
            .field("gossip", &self.gossip.is_some())
            .finish_non_exhaustive()
    }
}

impl IrohOverlay {
    /// Choose what to start; [`IrohOverlayBuilder::mount`] starts it.
    pub fn builder() -> IrohOverlayBuilder {
        IrohOverlayBuilder::default()
    }

    /// The carrier this overlay is mounted on: blobs, tickets, paths,
    /// bounded routes and outside protocols live there.
    pub fn carrier(&self) -> &Arc<IrohTransport> {
        &self.carrier
    }

    /// Store a peer's addresses in the carrier's store and the overlay's
    /// address book, so a dial by [`PeerID`] resolves either way.
    pub async fn add_peer(&self, addr: EndpointAddr) -> Result<(), TransportError> {
        self.carrier.add_peer(addr.clone()).await?;
        self.address_book
            .insert_node_info(NodeInfo::from(addr))
            .await
            .map(|_| ())
            .map_err(|e| backend("insert_node_info", e))
    }

    /// Parse a peer's ticket, [`add_peer`](Self::add_peer) its addresses, and
    /// return its [`PeerID`].
    pub async fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let (peer, addr) = transport::parse_ticket(ticket)?;
        self.add_peer(addr).await?;
        Ok(peer)
    }

    /// This node's address as a shareable ticket.
    pub async fn ticket(&self) -> Result<String, TransportError> {
        self.carrier.ticket().await
    }

    /// This node's dialable address.
    pub async fn endpoint_addr(&self) -> Result<EndpointAddr, TransportError> {
        self.carrier.endpoint_addr().await
    }

    /// Join `topic`'s gossip overlay. Needs [`IrohOverlayBuilder::gossip`].
    /// Gossip bootstraps from address-book peers tagged with the topic, so
    /// tag before subscribing.
    pub async fn subscribe(&self, topic: [u8; 32]) -> Result<GossipHandle, TransportError> {
        let gossip = self
            .gossip
            .as_ref()
            .ok_or_else(|| TransportError::Backend("gossip not enabled".to_string()))?;
        gossip
            .stream(Topic::from(topic))
            .await
            .map_err(|e| backend("gossip subscribe", e))
    }

    /// The handles a `LogSync` session needs ([`JoinedSpace::join`]), or
    /// `None` without gossip, which log sync rides for peer sampling.
    ///
    /// [`JoinedSpace::join`]: crate::JoinedSpace::join
    pub fn sync_parts(&self) -> Option<(CarrierHandle, Gossip)> {
        self.gossip
            .as_ref()
            .map(|gossip| (self.handle.clone(), gossip.clone()))
    }

    /// The mount, for registering another overlay-level protocol.
    pub fn handle(&self) -> &CarrierHandle {
        &self.handle
    }

    /// Gracefully close the carrier's endpoint, for an owner done with both.
    pub async fn close(&self) -> Result<(), TransportError> {
        self.carrier.close().await
    }
}

impl Transport for IrohOverlay {
    fn carrier_context(&self) -> IngressContext {
        IngressContext::iroh()
    }

    type Stream = IrohStream;

    fn local_peer_id(&self) -> PeerID {
        self.carrier.local_peer_id()
    }

    /// Resolves as the overlay's own dials do: the address book, then an
    /// address `peer` was recently seen connecting from; then dials the
    /// salted ALPN through the carrier.
    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<IrohStream, TransportError> {
        let node = murm_overlay::NodeId::from_bytes(&peer.to_bytes())
            .map_err(|e| backend("peer key", e))?;
        let conn = self
            .handle
            .connect(node, alpn.as_bytes())
            .await
            .map_err(|e| backend("connect", e))?;
        self.carrier.open_stream(conn, alpn).await
    }

    async fn accept(&self, alpn: Alpn) -> Result<AcceptedSession<IrohStream>, TransportError> {
        self.carrier.accept(alpn).await
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<OutboundSession<IrohStream>, TransportError> {
        let stream = self.connect(peer, alpn.clone()).await?;
        Ok(OutboundSession::new(
            stream,
            alpn,
            Some(self.local_peer_id()),
            None,
            IngressContext::iroh(),
        ))
    }
}
