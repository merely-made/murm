use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::{Duration, Instant};

use identity::Ed25519Keypair;
use murm_sync::StreamSyncOutcome;
use murm_sync::sync_lane::{SyncLane, SyncLaneError};
use transport::security::SetupLimits;
use transport::{Alpn, PeerID, RnsRoute, Transport};

use crate::hint::Hint;
use crate::wire::{ReadSession, key_alpn, release_alpn};

pub type Local<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone, Debug)]
pub struct Ask<'a> {
    pub key: [u8; 32],
    pub hints: &'a [Hint],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub label: String,
    pub peer: Option<PeerID>,
    pub expected: Option<PeerID>,
    pub addr: Option<SocketAddr>,
}

#[derive(Debug, thiserror::Error)]
pub enum PullError {
    #[error(transparent)]
    Lane(#[from] SyncLaneError),
    #[error("route is unusable on this carrier")]
    Unusable,
}

pub trait Carrier {
    fn name(&self) -> &'static str;
    fn routes<'a>(&'a self, ask: &'a Ask<'a>) -> Local<'a, Vec<Route>>;
    fn pull<'a>(
        &'a self,
        route: &'a Route,
        ask: &'a Ask<'a>,
        session: ReadSession,
    ) -> Local<'a, Result<StreamSyncOutcome, PullError>>;
}

fn lane_for(alpn: Alpn) -> SyncLane {
    SyncLane::new(alpn, 4, SetupLimits::default())
}

pub struct TransportAdapter<T> {
    name: &'static str,
    transport: T,
    noise_key: Ed25519Keypair,
    peers: Vec<PeerID>,
    discover: Option<fn(&T, &Alpn) -> Vec<PeerID>>,
    route: Option<fn(&T, &RnsRoute) -> Option<PeerID>>,
    discovery_wait: Duration,
    per_key_alpn: bool,
}

impl<T: Transport> TransportAdapter<T> {
    pub fn new(name: &'static str, transport: T, noise_key: Ed25519Keypair) -> Self {
        Self {
            name,
            transport,
            noise_key,
            peers: Vec::new(),
            discover: None,
            route: None,
            discovery_wait: Duration::ZERO,
            per_key_alpn: false,
        }
    }

    #[must_use]
    pub fn with_peers(mut self, peers: Vec<PeerID>) -> Self {
        self.peers = peers;
        self
    }

    #[must_use]
    pub fn announced(mut self, discover: fn(&T, &Alpn) -> Vec<PeerID>) -> Self {
        self.discover = Some(discover);
        self.per_key_alpn = true;
        self
    }

    #[must_use]
    pub fn routed(mut self, learn: fn(&T, &RnsRoute) -> Option<PeerID>) -> Self {
        self.route = Some(learn);
        self
    }

    #[must_use]
    pub fn waiting(mut self, wait: Duration) -> Self {
        self.discovery_wait = wait;
        self
    }

    fn alpn(&self, key: &[u8; 32]) -> Alpn {
        if self.per_key_alpn {
            key_alpn(key)
        } else {
            release_alpn()
        }
    }
}

impl<T: Transport> Carrier for TransportAdapter<T> {
    fn name(&self) -> &'static str {
        self.name
    }

    fn routes<'a>(&'a self, ask: &'a Ask<'a>) -> Local<'a, Vec<Route>> {
        Box::pin(async move {
            let mut peers = self.peers.clone();
            if let Some(discover) = self.discover {
                let alpn = self.alpn(&ask.key);
                let start = Instant::now();
                loop {
                    let found = discover(&self.transport, &alpn);
                    if !found.is_empty() || start.elapsed() >= self.discovery_wait {
                        peers.extend(found);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            peers.extend(ask.hints.iter().filter_map(|hint| match hint {
                Hint::Peer(peer) => Some(*peer),
                Hint::Reticulum(route) => {
                    self.route.and_then(|learn| learn(&self.transport, route))
                },
                _ => None,
            }));
            let mut seen = Vec::new();
            for peer in peers {
                if !seen.contains(&peer) && peer != self.transport.local_peer_id() {
                    seen.push(peer);
                }
            }
            seen.into_iter()
                .map(|peer| Route {
                    label: format!("{} peer {}", self.name, short(&peer)),
                    peer: Some(peer),
                    expected: None,
                    addr: None,
                })
                .collect()
        })
    }

    fn pull<'a>(
        &'a self,
        route: &'a Route,
        ask: &'a Ask<'a>,
        session: ReadSession,
    ) -> Local<'a, Result<StreamSyncOutcome, PullError>> {
        Box::pin(async move {
            let peer = route.peer.ok_or(PullError::Unusable)?;
            Ok(lane_for(self.alpn(&ask.key))
                .dial_noise_any(&self.transport, peer, &self.noise_key, None, session)
                .await?)
        })
    }
}

pub struct NoiseTcpAdapter {
    noise_key: Ed25519Keypair,
}

impl NoiseTcpAdapter {
    pub fn new(noise_key: Ed25519Keypair) -> Self {
        Self { noise_key }
    }
}

impl Carrier for NoiseTcpAdapter {
    fn name(&self) -> &'static str {
        "noise+tcp"
    }

    fn routes<'a>(&'a self, ask: &'a Ask<'a>) -> Local<'a, Vec<Route>> {
        Box::pin(async move {
            ask.hints
                .iter()
                .filter_map(|hint| match hint {
                    Hint::NoiseTcp { addr, peer } => Some(Route {
                        label: format!("noise+tcp {addr}"),
                        peer: None,
                        expected: Some(*peer),
                        addr: Some(*addr),
                    }),
                    _ => None,
                })
                .collect()
        })
    }

    fn pull<'a>(
        &'a self,
        route: &'a Route,
        _ask: &'a Ask<'a>,
        session: ReadSession,
    ) -> Local<'a, Result<StreamSyncOutcome, PullError>> {
        Box::pin(async move {
            let (Some(addr), Some(expected)) = (route.addr, route.expected) else {
                return Err(PullError::Unusable);
            };
            Ok(lane_for(release_alpn())
                .dial_noise_tcp(addr, &self.noise_key, expected, session)
                .await?)
        })
    }
}

pub(crate) fn short(peer: &PeerID) -> String {
    peer.to_bytes()[..4]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
