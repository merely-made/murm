mod announce;
mod builder;
mod keys;
mod stream;

pub use builder::ReticulumTransportBuilder;

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use identity::{CarrierKeypair, Ed25519Keypair};
use tokio::sync::{Mutex as TokioMutex, mpsc};
use tokio::task::JoinHandle;
use tokio::time::{interval, timeout};

use retinue::destination::DestinationName;
use retinue::endpoint::{Endpoint, Interface, LinkStream, NetworkStampPolicy, StampDirectory};
use retinue::hash::AddressHash;
use retinue::identity::Identity;

use crate::{
    AcceptedSession, Alpn, IngressContext, IngressInterfaceId, PeerID, RateClass, Resolution,
    Transport, TransportError,
};

use self::announce::{build_app_data, recover_peer_id};
use self::keys::derive_identity;

pub use self::stream::ReticulumStream;

mod routes;

const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(5);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

type PeerMap = Arc<StdMutex<HashMap<PeerID, HashMap<Alpn, Identity>>>>;

type RouteMap = StdMutex<HashMap<PeerID, Identity>>;

#[derive(Clone, Debug)]
pub enum ReticulumInterface {
    TcpServer {
        bind: SocketAddr,
    },
    TcpClient {
        addr: SocketAddr,
    },
}

pub struct ReticulumTransport {
    local_peer_id: PeerID,
    endpoint: Arc<Endpoint>,
    peers: PeerMap,
    routes: RouteMap,
    identity: Identity,
    names: Arc<HashMap<Alpn, DestinationName>>,
    app_data: Arc<HashMap<Alpn, Vec<u8>>>,
    inbound: HashMap<Alpn, Arc<TokioMutex<mpsc::UnboundedReceiver<InboundLink>>>>,
    connect_timeout: Duration,
    reliable_links: bool,
    packet_bearer: AtomicBool,
    ip_bearer: bool,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for ReticulumTransport {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl ReticulumTransport {
    pub fn builder(master: &Ed25519Keypair) -> ReticulumTransportBuilder<'_> {
        ReticulumTransportBuilder::new(master)
    }

    pub fn builder_for(key: &impl CarrierKeypair) -> ReticulumTransportBuilder<'_> {
        ReticulumTransportBuilder::new(key.keypair())
    }

    #[allow(clippy::too_many_arguments)]
    async fn bind_inner(
        master: &Ed25519Keypair,
        alpns: Vec<Alpn>,
        announced: Vec<Alpn>,
        watched: Vec<Alpn>,
        interfaces: Vec<ReticulumInterface>,
        announce_interval: Duration,
        connect_timeout: Duration,
        link_mtu: Option<u32>,
        reliable_links: bool,
        reliable_initial_rtt: Option<Duration>,
        reliable_max_window: Option<u32>,
        network_stamps: Option<NetworkStampPolicy>,
        stamp_storage: Option<PathBuf>,
    ) -> Result<Self, TransportError> {
        let local_peer_id = PeerID::from_public_key(master.public_key());
        let private_identity = derive_identity(master);
        let identity = *private_identity.public();

        let ip_bearer = interfaces.iter().any(|iface| {
            matches!(
                iface,
                ReticulumInterface::TcpServer { .. } | ReticulumInterface::TcpClient { .. }
            )
        });
        let endpoint = Endpoint::new(private_identity);
        if let Some(link_mtu) = link_mtu {
            endpoint.set_link_mtu(link_mtu);
        }
        if let Some(rtt) = reliable_initial_rtt {
            endpoint.set_reliable_initial_rtt(rtt);
        }
        if let Some(window) = reliable_max_window {
            endpoint.set_reliable_max_window(window);
        }
        if let Some(policy) = network_stamps {
            endpoint.set_network_stamp_policy(policy);
        }
        if let Some(storage) = stamp_storage {
            endpoint.set_destination_stamp_store(StampDirectory::in_storage(&storage));
        }

        for iface in interfaces {
            match iface {
                ReticulumInterface::TcpServer { bind } => {
                    endpoint.listen_tcp(bind).await?;
                },
                ReticulumInterface::TcpClient { addr } => {
                    endpoint.attach_tcp_client(addr).await?;
                },
            }
        }

        let mut names: HashMap<Alpn, DestinationName> = HashMap::new();
        let mut app_data: HashMap<Alpn, Vec<u8>> = HashMap::new();
        let mut inbound = HashMap::new();
        let mut inbound_senders: HashMap<AddressHash, mpsc::UnboundedSender<InboundLink>> =
            HashMap::new();
        for alpn in &alpns {
            let name = destination_name_for_alpn(alpn);
            let data = build_app_data(&local_peer_id, &name, &identity, master);
            let dest = name.destination_hash(&identity);
            if reliable_links {
                endpoint.register_reliable(name.clone(), &data);
            } else {
                endpoint.register(name.clone(), &data);
            }

            let (tx, rx) = mpsc::unbounded_channel();
            inbound_senders.insert(dest, tx);
            inbound.insert(alpn.clone(), Arc::new(TokioMutex::new(rx)));
            names.insert(alpn.clone(), name);
            app_data.insert(alpn.clone(), data);
        }

        register_announced(&endpoint, announced, master, &mut names, &mut app_data);

        for alpn in watched {
            names
                .entry(alpn.clone())
                .or_insert_with(|| destination_name_for_alpn(&alpn));
        }

        let endpoint = Arc::new(endpoint);
        let names = Arc::new(names);
        let app_data = Arc::new(app_data);
        let peers: PeerMap = Arc::new(StdMutex::new(HashMap::new()));

        let tasks = vec![
            tokio::spawn(run_accept_router(
                Arc::clone(&endpoint),
                inbound_senders,
                reliable_links,
            )),
            tokio::spawn(run_announce_listener(
                Arc::clone(&endpoint),
                Arc::clone(&names),
                Arc::clone(&peers),
            )),
            tokio::spawn(run_announce_sender(
                Arc::clone(&endpoint),
                Arc::clone(&names),
                Arc::clone(&app_data),
                announce_interval,
            )),
        ];

        Ok(Self {
            local_peer_id,
            endpoint,
            peers,
            routes: StdMutex::new(HashMap::new()),
            identity,
            names,
            app_data,
            inbound,
            connect_timeout,
            reliable_links,
            packet_bearer: AtomicBool::new(false),
            ip_bearer,
            tasks,
        })
    }

    pub fn attach_packet_interface(&self) -> Interface {
        self.packet_bearer.store(true, Ordering::Release);
        self.endpoint.attach_interface()
    }

    fn with_facts(&self, context: IngressContext) -> IngressContext {
        let packet = self.packet_bearer.load(Ordering::Acquire);
        let mut context = context.with_resolution(if self.ip_bearer {
            Resolution::NetworkAddress
        } else {
            Resolution::MeshPseudonym
        });
        if self.reliable_links {
            context = context.with_reliable(true);
        } else if packet {
            context = context.with_reliable(false);
        }
        if packet {
            context = context.with_rate(RateClass::Narrowband);
        }
        context
    }

    pub fn announce_now(&self) {
        for (alpn, name) in self.names.iter() {
            if let Some(data) = self.app_data.get(alpn) {
                self.endpoint.announce(name, data);
            }
        }
    }

    pub fn announced_peers(&self, alpn: &Alpn) -> Vec<PeerID> {
        let peers = self.peers.lock().expect("peers mutex poisoned");
        peers
            .iter()
            .filter(|(_, by_alpn)| by_alpn.contains_key(alpn))
            .map(|(peer, _)| *peer)
            .collect()
    }

    pub async fn shutdown(&self, grace: Duration) {
        self.endpoint.shutdown(grace).await;
    }
}

fn register_announced(
    endpoint: &Endpoint,
    announced: Vec<Alpn>,
    master: &Ed25519Keypair,
    names: &mut HashMap<Alpn, DestinationName>,
    app_data: &mut HashMap<Alpn, Vec<u8>>,
) {
    let peer = PeerID::from_public_key(master.public_key());
    let identity = *endpoint.identity();
    for alpn in announced {
        if let Entry::Vacant(slot) = names.entry(alpn) {
            let name = destination_name_for_alpn(slot.key());
            let data = build_app_data(&peer, &name, &identity, master);
            endpoint.register(name.clone(), &data);
            app_data.insert(slot.key().clone(), data);
            slot.insert(name);
        }
    }
}

fn destination_name_for_alpn(alpn: &Alpn) -> DestinationName {
    let text = String::from_utf8_lossy(alpn.as_bytes());
    let mut parts = text.splitn(2, '/');
    let app = parts.next().filter(|s| !s.is_empty()).unwrap_or("mere");
    let rest = parts.next().unwrap_or("");
    DestinationName::new(app, rest.split('/'))
}

struct InboundLink {
    stream: LinkStream,
    link: AddressHash,
    interface: IngressInterfaceId,
}

async fn run_accept_router(
    endpoint: Arc<Endpoint>,
    senders: HashMap<AddressHash, mpsc::UnboundedSender<InboundLink>>,
    reliable_links: bool,
) {
    loop {
        let accepted = if reliable_links {
            endpoint.accept_reliable_on_any().await
        } else {
            endpoint.accept_on_any().await
        };
        let Ok(accepted) = accepted else {
            break;
        };
        if let Some(tx) = senders.get(&accepted.destination) {
            let _ = tx.send(InboundLink {
                link: accepted.stream.link_id(),
                interface: IngressInterfaceId(u64::from(accepted.interface)),
                stream: accepted.stream,
            });
        }
    }
}

async fn run_announce_listener(
    endpoint: Arc<Endpoint>,
    names: Arc<HashMap<Alpn, DestinationName>>,
    peers: PeerMap,
) {
    loop {
        let announce = match endpoint.next_announcement().await {
            Ok(a) => a,
            Err(_) => break,
        };
        for (alpn, name) in names.iter() {
            if name.destination_hash(&announce.identity) != announce.destination {
                continue;
            }
            if let Some(peer_id) = recover_peer_id(&announce.app_data, name, &announce.identity) {
                peers
                    .lock()
                    .expect("peers mutex poisoned")
                    .entry(peer_id)
                    .or_default()
                    .insert(alpn.clone(), announce.identity);
            }
            break;
        }
    }
}

async fn run_announce_sender(
    endpoint: Arc<Endpoint>,
    names: Arc<HashMap<Alpn, DestinationName>>,
    app_data: Arc<HashMap<Alpn, Vec<u8>>>,
    period: Duration,
) {
    let mut timer = interval(period);
    loop {
        timer.tick().await;
        for (alpn, name) in names.iter() {
            if let Some(data) = app_data.get(alpn) {
                endpoint.announce(name, data);
            }
        }
    }
}

impl Transport for ReticulumTransport {
    fn carrier_context(&self) -> IngressContext {
        self.with_facts(IngressContext::bare(crate::TransportKind::Reticulum))
    }

    fn holds_route(&self, peer: PeerID) -> Option<bool> {
        Some(self.knows_peer(&peer))
    }

    type Stream = ReticulumStream;

    fn local_peer_id(&self) -> PeerID {
        self.local_peer_id
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<ReticulumStream, TransportError> {
        let (identity, dest) = self.resolve_peer(&peer, &alpn).await?;

        let open = async {
            if self.reliable_links {
                self.endpoint.open_reliable(dest, identity).await
            } else {
                self.endpoint.open(dest, identity).await
            }
        };
        let stream = timeout(self.connect_timeout, open)
            .await
            .map_err(|_| TransportError::Backend("link setup timed out".into()))??;

        Ok(ReticulumStream::new(stream))
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<crate::OutboundSession<ReticulumStream>, TransportError> {
        let stream = self.connect(peer, alpn.clone()).await?;
        let link = stream.link_id();
        let context = self.with_facts(IngressContext {
            link: Some(link),
            ..IngressContext::bare(crate::TransportKind::Reticulum)
        });
        Ok(crate::OutboundSession::new(
            stream,
            alpn,
            None,
            Some(link),
            context,
        ))
    }

    async fn accept(&self, alpn: Alpn) -> Result<AcceptedSession<ReticulumStream>, TransportError> {
        let queue = self
            .inbound
            .get(&alpn)
            .cloned()
            .ok_or(TransportError::AlpnNotRegistered)?;
        let mut rx = queue.lock().await;
        match rx.recv().await {
            Some(inbound) => Ok(AcceptedSession::new(
                ReticulumStream::new(inbound.stream),
                alpn,
                None,
                self.with_facts(IngressContext::reticulum(
                    inbound.interface,
                    *inbound.link.as_bytes(),
                )),
            )),
            None => Err(TransportError::Closed),
        }
    }
}

#[cfg(test)]
mod tests;
