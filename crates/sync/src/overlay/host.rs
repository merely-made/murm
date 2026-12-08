// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! [`IrohOverlay`] and its builder: the mount itself.

use std::sync::{Arc, Mutex, PoisonError};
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
use crate::space::{GossipPeers, SpaceHost};
use crate::sync_lane::space_sync_alpn;

/// Space sync sessions the carrier queues before the host takes them.
const SPACE_ACCEPT_CAPACITY: usize = 64;
/// How long a space sync connection may wait for its first stream.
const SPACE_FIRST_STREAM: Duration = Duration::from_secs(10);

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
            space: Mutex::new(None),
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
    space: Mutex<Option<SpaceHost>>,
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

    /// The space host on this carrier (murm_under_p2mere B4), started on
    /// first use: it accepts [`space_sync_alpn`] under native iroh security
    /// and dials as the overlay does. Call within the runtime the overlay
    /// runs on.
    ///
    /// # Errors
    /// When the carrier refuses to accept the space sync protocol.
    pub fn space_host(&self) -> Result<SpaceHost, TransportError> {
        let mut space = self.space.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(host) = space.as_ref() {
            return Ok(host.clone());
        }
        match self.carrier.register_bounded_alpn(
            space_sync_alpn(),
            SPACE_ACCEPT_CAPACITY,
            SPACE_FIRST_STREAM,
        ) {
            Ok(_) => {},
            // Bound with the protocol already, or registered by a host this
            // overlay replaced: either way the carrier accepts it.
            Err(TransportError::Backend(reason)) if reason.contains("already registered") => {},
            Err(error) => return Err(error),
        }
        let host = SpaceHost::native(Arc::new(OverlayCarrier {
            handle: self.handle.clone(),
            carrier: Arc::clone(&self.carrier),
        }));
        *space = Some(host.clone());
        Ok(host)
    }

    /// The space host and this overlay's gossip neighbours as its peer
    /// source: what [`JoinedSpace::join`] takes. `None` without gossip.
    ///
    /// Keep the overlay while a space uses these peers. Its address book and
    /// discovery are what gossip finds neighbours through: once it is
    /// dropped, sessions already running go on, but no new peer is found.
    ///
    /// [`JoinedSpace::join`]: crate::JoinedSpace::join
    pub fn space_parts(&self) -> Option<(SpaceHost, GossipPeers)> {
        let gossip = self.gossip.clone()?;
        let host = self.space_host().ok()?;
        Some((host, GossipPeers(gossip)))
    }

    /// The gossip service, for a lane that rides gossip itself (catalogue
    /// advertisements), or `None` without it.
    pub fn gossip(&self) -> Option<&Gossip> {
        self.gossip.as_ref()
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

/// Dial as the overlay does: the address book, then an address the peer was
/// recently seen connecting from; then open the salted ALPN on the carrier.
async fn overlay_connect(
    handle: &CarrierHandle,
    carrier: &IrohTransport,
    peer: PeerID,
    alpn: Alpn,
) -> Result<IrohStream, TransportError> {
    let node =
        murm_overlay::NodeId::from_bytes(&peer.to_bytes()).map_err(|e| backend("peer key", e))?;
    let conn = handle
        .connect(node, alpn.as_bytes())
        .await
        .map_err(|e| backend("connect", e))?;
    carrier.open_stream(conn, alpn).await
}

fn overlay_outbound(stream: IrohStream, alpn: Alpn, local: PeerID) -> OutboundSession<IrohStream> {
    OutboundSession::new(stream, alpn, Some(local), None, IngressContext::iroh())
}

/// The overlay's dialing, without the services: what the space host holds,
/// so it neither keeps the overlay alive nor needs it in an `Arc`.
struct OverlayCarrier {
    handle: CarrierHandle,
    carrier: Arc<IrohTransport>,
}

impl Transport for OverlayCarrier {
    type Stream = IrohStream;

    fn carrier_context(&self) -> IngressContext {
        IngressContext::iroh()
    }

    fn local_peer_id(&self) -> PeerID {
        self.carrier.local_peer_id()
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<IrohStream, TransportError> {
        overlay_connect(&self.handle, &self.carrier, peer, alpn).await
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
        Ok(overlay_outbound(stream, alpn, self.local_peer_id()))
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
        overlay_connect(&self.handle, &self.carrier, peer, alpn).await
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
        Ok(overlay_outbound(stream, alpn, self.local_peer_id()))
    }
}
