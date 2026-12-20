use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use iroh::endpoint::{Connection, QuicTransportConfig};
use iroh::protocol::ProtocolHandler;
use thiserror::Error;
use tokio::task::JoinHandle;
use tracing::warn;

use crate::address_book::{AddressBook, AddressBookError};
use crate::iroh_endpoint::discovery::{AddressBookDiscovery, AddressBookSlot};
use crate::iroh_endpoint::{
    Carrier, CarrierError, ConnectionDirection, ConnectionReport, RegistrationId, Signer,
};
use crate::utils::{connectivity_status, to_verifying_key};
use crate::{NetworkId, NodeId, hash_protocol_id_with_network_id};

pub const DEFAULT_OBSERVED_ADDRESS_CAPACITY: usize = 4096;

pub const DEFAULT_OBSERVED_ADDRESS_TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone)]
pub struct CarrierHandle {
    inner: Arc<Inner>,
}

struct Inner {
    carrier: Arc<dyn Carrier>,
    node_id: NodeId,
    network_id: NetworkId,
    address_book: AddressBook,
    lookup: AddressBookSlot,
    observed: Arc<Mutex<ObservedAddresses>>,
    registered: Mutex<HashMap<Vec<u8>, RegistrationId>>,
    feed: JoinHandle<()>,
}

impl std::fmt::Debug for CarrierHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CarrierHandle")
            .field("node_id", &self.inner.node_id)
            .finish_non_exhaustive()
    }
}

impl CarrierHandle {
    pub fn builder(
        carrier: Arc<dyn Carrier>,
        address_book: AddressBook,
        signer: Signer,
    ) -> CarrierHandleBuilder {
        CarrierHandleBuilder {
            carrier,
            address_book,
            signer,
            observed_address_capacity: DEFAULT_OBSERVED_ADDRESS_CAPACITY,
            observed_address_ttl: DEFAULT_OBSERVED_ADDRESS_TTL,
        }
    }

    pub fn endpoint(&self) -> iroh::Endpoint {
        self.inner.carrier.endpoint()
    }

    pub fn network_id(&self) -> NetworkId {
        self.inner.network_id
    }

    pub fn node_id(&self) -> NodeId {
        self.inner.node_id
    }

    pub fn accept<P: ProtocolHandler>(&self, protocol_id: impl AsRef<[u8]>, protocol_handler: P) {
        let wire_alpn = hash_protocol_id_with_network_id(protocol_id, self.inner.network_id);
        let mut registered = match self.inner.registered.lock() {
            Ok(registered) => registered,
            Err(poisoned) => poisoned.into_inner(),
        };
        let registration = self
            .inner
            .carrier
            .accept(wire_alpn.clone(), Box::new(protocol_handler));
        registered.insert(wire_alpn, registration);
    }

    pub async fn connect(
        &self,
        node_id: NodeId,
        protocol_id: impl AsRef<[u8]>,
    ) -> Result<Connection, EndpointError> {
        self.dial(node_id, protocol_id.as_ref(), None).await
    }

    pub async fn connect_with_config(
        &self,
        node_id: NodeId,
        protocol_id: impl AsRef<[u8]>,
        quic_transport_config: QuicTransportConfig,
    ) -> Result<Connection, EndpointError> {
        self.dial(node_id, protocol_id.as_ref(), Some(quic_transport_config))
            .await
    }

    async fn dial(
        &self,
        node_id: NodeId,
        protocol_id: &[u8],
        config: Option<QuicTransportConfig>,
    ) -> Result<Connection, EndpointError> {
        let wire_alpn = hash_protocol_id_with_network_id(protocol_id, self.inner.network_id);

        let endpoint_addr = self
            .inner
            .address_book
            .node_info(node_id)
            .await?
            .and_then(|info| iroh::EndpointAddr::try_from(info).ok())
            .or_else(|| self.inner.observed.lock().ok()?.get(&node_id));
        let Some(endpoint_addr) = endpoint_addr else {
            return Err(EndpointError::TransportInfoMissing(node_id));
        };

        self.inner
            .carrier
            .connect(endpoint_addr, wire_alpn, config)
            .await
            .map_err(EndpointError::Connect)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.feed.abort();
        if let Ok(mut slot) = self.lookup.write() {
            slot.take();
        }
        if let Ok(registered) = self.registered.get_mut() {
            for (wire_alpn, registration) in registered.drain() {
                self.carrier.stop_accepting(&wire_alpn, registration);
            }
        }
    }
}

pub struct CarrierHandleBuilder {
    carrier: Arc<dyn Carrier>,
    address_book: AddressBook,
    signer: Signer,
    observed_address_capacity: usize,
    observed_address_ttl: Duration,
}

impl CarrierHandleBuilder {
    pub fn observed_address_capacity(mut self, capacity: usize) -> Self {
        self.observed_address_capacity = capacity;
        self
    }

    pub fn observed_address_ttl(mut self, ttl: Duration) -> Self {
        self.observed_address_ttl = ttl;
        self
    }

    pub fn spawn(self) -> Result<CarrierHandle, EndpointError> {
        let endpoint = self.carrier.endpoint();
        let node_id = to_verifying_key(endpoint.id());
        let network_id = self.carrier.network_id();

        let lookup: AddressBookSlot = Arc::new(RwLock::new(Some(self.address_book.clone())));
        endpoint
            .address_lookup()
            .map_err(|err| EndpointError::Closed(err.to_string()))?
            .add(AddressBookDiscovery::new(
                node_id,
                self.signer,
                lookup.clone(),
            ));

        let observed = Arc::new(Mutex::new(ObservedAddresses {
            capacity: self.observed_address_capacity,
            ttl: self.observed_address_ttl,
            entries: HashMap::new(),
        }));

        let feed = tokio::spawn(feed_address_book(
            self.carrier.clone(),
            self.address_book.clone(),
            observed.clone(),
        ));

        Ok(CarrierHandle {
            inner: Arc::new(Inner {
                carrier: self.carrier,
                node_id,
                network_id,
                address_book: self.address_book,
                lookup,
                observed,
                registered: Mutex::new(HashMap::new()),
                feed,
            }),
        })
    }
}

async fn feed_address_book(
    carrier: Arc<dyn Carrier>,
    address_book: AddressBook,
    observed: Arc<Mutex<ObservedAddresses>>,
) {
    let mut reports = carrier.outcomes();
    while let Some(report) = reports.next().await {
        let ConnectionReport {
            node_id,
            direction,
            outcome,
            observed: observed_addr,
        } = report;

        if let Some(addr) = observed_addr
            && let Ok(mut observed) = observed.lock()
        {
            observed.insert(node_id, addr);
        }

        if direction == ConnectionDirection::Outbound
            && outcome.is_failed()
            && !is_globally_reachable_endpoint(carrier.endpoint().addr())
        {
            continue;
        }

        if address_book.report(node_id, outcome).await.is_err() {
            warn!("could not record connection outcome in address book");
        }
    }
}

fn is_globally_reachable_endpoint(addr: iroh::EndpointAddr) -> bool {
    addr.ip_addrs()
        .any(|addr| connectivity_status(addr).is_global())
}

struct ObservedAddresses {
    capacity: usize,
    ttl: Duration,
    entries: HashMap<NodeId, (Instant, iroh::EndpointAddr)>,
}

impl ObservedAddresses {
    fn insert(&mut self, node_id: NodeId, addr: iroh::EndpointAddr) {
        if self.capacity == 0 || addr.addrs.is_empty() {
            return;
        }
        let ttl = self.ttl;
        self.entries.retain(|_, (seen, _)| seen.elapsed() < ttl);
        if !self.entries.contains_key(&node_id)
            && self.entries.len() >= self.capacity
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (seen, _))| *seen)
                .map(|(node, _)| *node)
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(node_id, (Instant::now(), addr));
    }

    fn get(&self, node_id: &NodeId) -> Option<iroh::EndpointAddr> {
        self.entries
            .get(node_id)
            .filter(|(seen, _)| seen.elapsed() < self.ttl)
            .map(|(_, addr)| addr.clone())
    }
}

#[derive(Debug, Error)]
pub enum EndpointError {
    #[error(transparent)]
    AddressBook(#[from] AddressBookError),

    #[error("address book does not have any iroh address info for node id {0}")]
    TransportInfoMissing(NodeId),

    #[error("carrier failed to connect: {0}")]
    Connect(CarrierError),

    #[error("carrier endpoint is closed: {0}")]
    Closed(String),
}
