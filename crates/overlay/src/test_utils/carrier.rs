// SPDX-License-Identifier: MIT OR Apache-2.0

//! A minimal [`Carrier`]: one iroh endpoint, one accept loop, one protocol table.
//!
//! It binds the way upstream's endpoint actor did, so the overlay's tests run against the same
//! endpoint shape. It is also the smallest example of what a host implements.
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{FutureExt, StreamExt};
use iroh::endpoint::{
    BindOpts, ConnectOptions, Connection, Incoming, QuicTransportConfig, presets,
};
use iroh::protocol::DynProtocolHandler;
use p2panda_core::SigningKey;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_stream::wrappers::BroadcastStream;

use crate::address_book::AddressBook;
use crate::address_book::report::ConnectionOutcome;
use crate::iroh_endpoint::{
    Carrier, CarrierError, CarrierHandle, ConnectionDirection, ConnectionReport, EndpointError,
    RegistrationId, Signer,
};
use crate::utils::{from_signing_key, to_verifying_key};
use crate::{DEFAULT_NETWORK_ID, NetworkId};

/// Period of inactivity before sending a keep-alive packet, as upstream binds.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(5);

/// Maximum inactivity before a connection times out, as upstream binds.
const MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether this host can open a UDP socket at `ip`, on a port the system
/// chooses. False where the kernel has no IPv6 or the address is not assigned.
pub(super) fn ipv6_available(ip: Ipv6Addr) -> bool {
    UdpSocket::bind(SocketAddrV6::new(ip, 0, 0, 0)).is_ok()
}

/// Where the test carrier binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrohConfig {
    pub bind_ip_v4: Ipv4Addr,
    pub bind_port_v4: u16,
    pub bind_ip_v6: Ipv6Addr,
    pub bind_port_v6: u16,
    /// Whether iroh asks the gateway for a port mapping.
    pub portmapper: bool,
    /// Relays to choose a home relay from; none leaves only direct addresses.
    pub relay_urls: Vec<iroh::RelayUrl>,
}

impl Default for IrohConfig {
    fn default() -> Self {
        Self {
            bind_ip_v4: Ipv4Addr::UNSPECIFIED,
            bind_port_v4: 0,
            bind_ip_v6: Ipv6Addr::UNSPECIFIED,
            bind_port_v6: 0,
            portmapper: true,
            relay_urls: Vec::new(),
        }
    }
}

type Protocols = Arc<RwLock<BTreeMap<Vec<u8>, (RegistrationId, Arc<dyn DynProtocolHandler>)>>>;

pub struct TestCarrier {
    endpoint: iroh::Endpoint,
    network_id: NetworkId,
    protocols: Protocols,
    registrations: AtomicU64,
    reports: broadcast::Sender<ConnectionReport>,
    accept_loop: JoinHandle<()>,
}

impl TestCarrier {
    /// Bind an endpoint and start accepting.
    pub async fn bind(
        signing_key: &SigningKey,
        network_id: NetworkId,
        config: &IrohConfig,
    ) -> Arc<Self> {
        let quic_transport_config = QuicTransportConfig::builder()
            .keep_alive_interval(KEEP_ALIVE_INTERVAL)
            .max_idle_timeout(Some(
                MAX_IDLE_TIMEOUT.try_into().expect("valid idle timeout"),
            ))
            .build();
        let portmapper = match config.portmapper {
            true => iroh::endpoint::PortmapperConfig::default(),
            false => iroh::endpoint::PortmapperConfig::Disabled,
        };

        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Custom(
                config
                    .relay_urls
                    .iter()
                    .cloned()
                    .map(iroh::RelayConfig::from)
                    .collect(),
            ))
            .secret_key(from_signing_key(signing_key.clone()))
            .transport_config(quic_transport_config)
            .portmapper_config(portmapper)
            .bind_addr(SocketAddrV4::new(config.bind_ip_v4, config.bind_port_v4))
            .expect("valid IPv4 bind address")
            // A host with no IPv6 binds IPv4 alone, as `IrohTransport` does.
            .bind_addr_with_opts(
                SocketAddrV6::new(config.bind_ip_v6, config.bind_port_v6, 0, 0),
                BindOpts::default().set_is_required(ipv6_available(config.bind_ip_v6)),
            )
            .expect("valid IPv6 bind address")
            .bind()
            .await
            .expect("test endpoint binds");

        let protocols = Protocols::default();
        let (reports, _) = broadcast::channel(256);
        let accept_loop = tokio::spawn(accept_loop(
            endpoint.clone(),
            protocols.clone(),
            reports.clone(),
        ));

        Arc::new(Self {
            endpoint,
            network_id,
            protocols,
            registrations: AtomicU64::new(0),
            reports,
            accept_loop,
        })
    }

    /// A signer over `signing_key`, as a host builds one over its own copy.
    pub fn signer(signing_key: &SigningKey) -> Signer {
        let signing_key = signing_key.clone();
        Arc::new(move |bytes| Some(signing_key.sign(bytes)))
    }

    /// The wire ALPNs registered now.
    pub fn alpns(&self) -> Vec<Vec<u8>> {
        self.protocols
            .read()
            .expect("protocol table lock")
            .keys()
            .cloned()
            .collect()
    }

    fn report(&self, report: ConnectionReport) {
        // No subscriber is not an error.
        let _ = self.reports.send(report);
    }
}

impl Drop for TestCarrier {
    fn drop(&mut self) {
        self.accept_loop.abort();
    }
}

impl Carrier for TestCarrier {
    fn endpoint(&self) -> iroh::Endpoint {
        self.endpoint.clone()
    }

    fn network_id(&self) -> NetworkId {
        self.network_id
    }

    fn accept(&self, wire_alpn: Vec<u8>, handler: Box<dyn DynProtocolHandler>) -> RegistrationId {
        let registration = RegistrationId(self.registrations.fetch_add(1, Ordering::Relaxed));
        let mut protocols = self.protocols.write().expect("protocol table lock");
        protocols.insert(wire_alpn, (registration, Arc::from(handler)));
        self.endpoint.set_alpns(protocols.keys().cloned().collect());
        registration
    }

    fn stop_accepting(&self, wire_alpn: &[u8], registration: RegistrationId) {
        let mut protocols = self.protocols.write().expect("protocol table lock");
        if protocols
            .get(wire_alpn)
            .is_some_and(|(current, _)| *current == registration)
        {
            protocols.remove(wire_alpn);
        }
        self.endpoint.set_alpns(protocols.keys().cloned().collect());
    }

    fn connect(
        &self,
        addr: iroh::EndpointAddr,
        wire_alpn: Vec<u8>,
        config: Option<QuicTransportConfig>,
    ) -> BoxFuture<'_, Result<Connection, CarrierError>> {
        async move {
            let node_id = to_verifying_key(addr.id);
            let mut options = ConnectOptions::default();
            if let Some(config) = config {
                options = options.with_transport_config(config);
            }
            let result: Result<Connection, CarrierError> = async {
                let connecting = self
                    .endpoint
                    .connect_with_opts(addr, &wire_alpn, options)
                    .await?;
                Ok(connecting.await?)
            }
            .await;
            self.report(ConnectionReport {
                node_id,
                direction: ConnectionDirection::Outbound,
                outcome: match result {
                    Ok(_) => ConnectionOutcome::Successful,
                    Err(_) => ConnectionOutcome::Failed,
                },
                observed: None,
            });
            result
        }
        .boxed()
    }

    fn outcomes(&self) -> BoxStream<'static, ConnectionReport> {
        BroadcastStream::new(self.reports.subscribe())
            .filter_map(|report| async move { report.ok() })
            .boxed()
    }
}

async fn accept_loop(
    endpoint: iroh::Endpoint,
    protocols: Protocols,
    reports: broadcast::Sender<ConnectionReport>,
) {
    while let Some(incoming) = endpoint.accept().await {
        tokio::spawn(accept_one(incoming, protocols.clone(), reports.clone()));
    }
}

async fn accept_one(
    incoming: Incoming,
    protocols: Protocols,
    reports: broadcast::Sender<ConnectionReport>,
) {
    let Ok(mut accepting) = incoming.accept() else {
        return;
    };
    let Ok(alpn) = accepting.alpn().await else {
        return;
    };
    let Some(handler) = protocols
        .read()
        .expect("protocol table lock")
        .get(&alpn)
        .map(|(_, handler)| Arc::clone(handler))
    else {
        return;
    };
    let Ok(connection) = handler.on_accepting(accepting).await else {
        return;
    };

    // The handshake authenticated the remote; its path is a local dial hint only.
    let observed = iroh::EndpointAddr {
        id: connection.remote_id(),
        addrs: connection
            .paths()
            .iter()
            .map(|path| path.remote_addr().clone())
            .collect(),
    };
    let _ = reports.send(ConnectionReport {
        node_id: to_verifying_key(connection.remote_id()),
        direction: ConnectionDirection::Inbound,
        outcome: ConnectionOutcome::Successful,
        observed: Some(observed),
    });

    let _ = handler.accept(connection).await;
}

/// Binds a [`TestCarrier`] and mounts the overlay on it, in the shape upstream's
/// `Endpoint::builder` had, so moved tests read as before.
pub struct TestEndpoint;

impl TestEndpoint {
    pub fn builder(address_book: AddressBook) -> TestEndpointBuilder {
        TestEndpointBuilder {
            address_book,
            network_id: DEFAULT_NETWORK_ID,
            signing_key: SigningKey::generate(),
            config: IrohConfig::default(),
        }
    }
}

pub struct TestEndpointBuilder {
    address_book: AddressBook,
    network_id: NetworkId,
    signing_key: SigningKey,
    config: IrohConfig,
}

impl TestEndpointBuilder {
    pub fn network_id(mut self, network_id: NetworkId) -> Self {
        self.network_id = network_id;
        self
    }

    pub fn signing_key(mut self, signing_key: SigningKey) -> Self {
        self.signing_key = signing_key;
        self
    }

    pub fn config(mut self, config: IrohConfig) -> Self {
        self.config = config;
        self
    }

    pub async fn spawn(self) -> Result<CarrierHandle, EndpointError> {
        let carrier = TestCarrier::bind(&self.signing_key, self.network_id, &self.config).await;
        CarrierHandle::builder(
            carrier,
            self.address_book,
            TestCarrier::signer(&self.signing_key),
        )
        .spawn()
    }
}
