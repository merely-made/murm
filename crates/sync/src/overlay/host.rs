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
use crate::space::{GossipPeers, SpaceHost};
use crate::sync_lane::space_sync_alpn;
use crate::{MunimentAddressBook, StreamSyncOverrides};

const SPACE_ACCEPT_CAPACITY: usize = 64;
const SPACE_FIRST_STREAM: Duration = Duration::from_secs(10);

pub(super) type AddressStore = MunimentAddressBook<MemoryBackend, JsonCodec>;

pub(super) fn backend(what: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("{what}: {error}"))
}

#[derive(Clone, Debug)]
pub struct IrohOverlayBuilder {
    mdns: Option<MdnsDiscoveryMode>,
    discovery: Option<DiscoveryConfig>,
    gossip: bool,
    observed_address_capacity: usize,
    observed_address_ttl: Duration,
    sync_limits: StreamSyncOverrides,
}

impl Default for IrohOverlayBuilder {
    fn default() -> Self {
        Self {
            mdns: None,
            discovery: None,
            gossip: false,
            observed_address_capacity: DEFAULT_OBSERVED_ADDRESS_CAPACITY,
            observed_address_ttl: DEFAULT_OBSERVED_ADDRESS_TTL,
            sync_limits: StreamSyncOverrides::default(),
        }
    }
}

impl IrohOverlayBuilder {
    pub fn mdns(mut self, mode: MdnsDiscoveryMode) -> Self {
        self.mdns = Some(mode);
        self
    }

    pub fn discovery(self) -> Self {
        self.discovery_config(DiscoveryConfig::default())
    }

    pub fn discovery_config(mut self, config: DiscoveryConfig) -> Self {
        self.discovery = Some(config);
        self
    }

    pub fn gossip(mut self) -> Self {
        self.gossip = true;
        self
    }

    pub fn observed_address_capacity(mut self, capacity: usize) -> Self {
        self.observed_address_capacity = capacity;
        self
    }

    pub fn observed_address_ttl(mut self, ttl: Duration) -> Self {
        self.observed_address_ttl = ttl;
        self
    }

    pub fn sync_limits(mut self, limits: StreamSyncOverrides) -> Self {
        self.sync_limits = limits;
        self
    }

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
            sync_limits: self.sync_limits,
            address_book,
            address_store,
            carrier,
        })
    }
}

pub struct IrohOverlay {
    pub(super) gossip: Option<Gossip>,
    _discovery: Option<Discovery>,
    _mdns: Option<MdnsDiscovery>,
    handle: CarrierHandle,
    space: Mutex<Option<SpaceHost>>,
    sync_limits: StreamSyncOverrides,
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
    pub fn builder() -> IrohOverlayBuilder {
        IrohOverlayBuilder::default()
    }

    pub fn carrier(&self) -> &Arc<IrohTransport> {
        &self.carrier
    }

    pub async fn add_peer(&self, addr: EndpointAddr) -> Result<(), TransportError> {
        self.carrier.add_peer(addr.clone()).await?;
        self.address_book
            .insert_node_info(NodeInfo::from(addr))
            .await
            .map(|_| ())
            .map_err(|e| backend("insert_node_info", e))
    }

    pub async fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let (peer, addr) = transport::parse_ticket(ticket)?;
        self.add_peer(addr).await?;
        Ok(peer)
    }

    pub async fn ticket(&self) -> Result<String, TransportError> {
        self.carrier.ticket().await
    }

    pub async fn endpoint_addr(&self) -> Result<EndpointAddr, TransportError> {
        self.carrier.endpoint_addr().await
    }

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
            Err(TransportError::Backend(reason)) if reason.contains("already registered") => {},
            Err(error) => return Err(error),
        }
        let host = SpaceHost::builder_with(self.sync_limits)
            .native(Arc::new(OverlayCarrier {
                handle: self.handle.clone(),
                carrier: Arc::clone(&self.carrier),
            }))
            .build()
            .expect("one carrier proves one key");
        *space = Some(host.clone());
        Ok(host)
    }

    pub fn space_parts(&self) -> Option<(SpaceHost, GossipPeers)> {
        let gossip = self.gossip.clone()?;
        let host = self.space_host().ok()?;
        Some((host, GossipPeers(gossip)))
    }

    pub fn gossip(&self) -> Option<&Gossip> {
        self.gossip.as_ref()
    }

    pub fn handle(&self) -> &CarrierHandle {
        &self.handle
    }

    pub async fn close(&self) -> Result<(), TransportError> {
        self.carrier.close().await
    }
}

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
