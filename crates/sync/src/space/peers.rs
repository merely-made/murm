use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use murm_overlay::Gossip;
use murm_overlay::gossip::GossipEvent;
use p2panda_core::Topic;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use transport::PeerID;

use crate::JoinError;
use crate::overlay::sync_overlay_topic;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpacePeer {
    pub carrier: PeerID,
    pub key: Option<PeerID>,
}

impl SpacePeer {
    pub fn new(peer: PeerID) -> Self {
        Self {
            carrier: peer,
            key: Some(peer),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerEvent {
    Up(SpacePeer),
    Down(PeerID),
}

pub struct PeerFeed {
    events: mpsc::UnboundedReceiver<PeerEvent>,
    _keep: Box<dyn Send + Sync>,
}

impl PeerFeed {
    pub fn new(
        events: mpsc::UnboundedReceiver<PeerEvent>,
        keep: impl Send + Sync + 'static,
    ) -> Self {
        Self {
            events,
            _keep: Box::new(keep),
        }
    }

    pub(crate) async fn next(&mut self) -> Option<PeerEvent> {
        self.events.recv().await
    }
}

type FeedFuture<'a> = Pin<Box<dyn Future<Output = Result<PeerFeed, JoinError>> + Send + 'a>>;

pub trait PeerSource: Send + Sync {
    fn feed(&self, topic: Topic) -> FeedFuture<'_>;
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone, Debug)]
pub struct GossipPeers(pub Gossip);

fn peer_of(node: murm_overlay::NodeId) -> Option<SpacePeer> {
    PeerID::from_bytes(node.as_bytes()).ok().map(SpacePeer::new)
}

impl PeerSource for GossipPeers {
    fn feed(&self, topic: Topic) -> FeedFuture<'_> {
        Box::pin(async move {
            let gossip_topic = Topic::from(sync_overlay_topic(*topic.as_bytes()));
            let handle = self
                .0
                .stream(gossip_topic)
                .await
                .map_err(|e| JoinError::Stream(e.to_string()))?;
            let (mut events, neighbours) = self
                .0
                .events_with_neighbours(gossip_topic)
                .await
                .map_err(|e| JoinError::Subscribe(e.to_string()))?;
            let (tx, rx) = mpsc::unbounded_channel();
            for peer in neighbours.into_iter().filter_map(peer_of) {
                let _ = tx.send(PeerEvent::Up(peer));
            }
            let task = tokio::spawn(async move {
                loop {
                    let event = match events.recv().await {
                        Ok(event) => event,
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    };
                    let sent = match event {
                        GossipEvent::Joined { topic, nodes } if topic == gossip_topic => nodes
                            .into_iter()
                            .filter_map(peer_of)
                            .all(|peer| tx.send(PeerEvent::Up(peer)).is_ok()),
                        GossipEvent::NeighbourUp { node, topic } if topic == gossip_topic => {
                            peer_of(node).is_none_or(|peer| tx.send(PeerEvent::Up(peer)).is_ok())
                        },
                        GossipEvent::NeighbourDown { node, topic } if topic == gossip_topic => {
                            peer_of(node)
                                .is_none_or(|peer| tx.send(PeerEvent::Down(peer.carrier)).is_ok())
                        },
                        _ => true,
                    };
                    if !sent {
                        break;
                    }
                }
            });
            Ok(PeerFeed::new(rx, (handle, AbortOnDrop(task))))
        })
    }
}

#[derive(Default)]
struct ListInner {
    peers: HashMap<PeerID, SpacePeer>,
    subscribers: Vec<mpsc::UnboundedSender<PeerEvent>>,
}

#[derive(Clone, Default)]
pub struct PeerList {
    inner: Arc<Mutex<ListInner>>,
}

impl std::fmt::Debug for PeerList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerList")
            .field("peers", &self.lock().peers.len())
            .finish_non_exhaustive()
    }
}

impl PeerList {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ListInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn broadcast(inner: &mut ListInner, event: PeerEvent) {
        inner.subscribers.retain(|tx| tx.send(event).is_ok());
    }

    pub fn add(&self, peer: SpacePeer) {
        let mut inner = self.lock();
        inner.peers.insert(peer.carrier, peer);
        Self::broadcast(&mut inner, PeerEvent::Up(peer));
    }

    pub fn remove(&self, carrier: PeerID) {
        let mut inner = self.lock();
        if inner.peers.remove(&carrier).is_some() {
            Self::broadcast(&mut inner, PeerEvent::Down(carrier));
        }
    }

    pub fn peers(&self) -> Vec<SpacePeer> {
        self.lock().peers.values().copied().collect()
    }
}

impl PeerSource for PeerList {
    fn feed(&self, _topic: Topic) -> FeedFuture<'_> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut inner = self.lock();
        for peer in inner.peers.values() {
            let _ = tx.send(PeerEvent::Up(*peer));
        }
        inner.subscribers.push(tx);
        Box::pin(std::future::ready(Ok(PeerFeed::new(rx, ()))))
    }
}

#[cfg(feature = "reticulum")]
#[derive(Clone)]
pub struct AnnouncedPeers {
    carrier: Arc<transport::ReticulumTransport>,
    poll: std::time::Duration,
}

#[cfg(feature = "reticulum")]
impl AnnouncedPeers {
    pub fn new(carrier: Arc<transport::ReticulumTransport>) -> Self {
        Self {
            carrier,
            poll: std::time::Duration::from_secs(1),
        }
    }
}

#[cfg(feature = "reticulum")]
impl PeerSource for AnnouncedPeers {
    fn feed(&self, topic: Topic) -> FeedFuture<'_> {
        let alpn = crate::sync_lane::public_space_alpn(topic.as_bytes());
        let carrier = Arc::clone(&self.carrier);
        let poll = self.poll;
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut seen = std::collections::HashSet::new();
            loop {
                for peer in carrier.announced_peers(&alpn) {
                    if seen.insert(peer) {
                        let event = PeerEvent::Up(SpacePeer {
                            carrier: peer,
                            key: None,
                        });
                        if tx.send(event).is_err() {
                            return;
                        }
                    }
                }
                tokio::time::sleep(poll).await;
            }
        });
        Box::pin(std::future::ready(Ok(PeerFeed::new(rx, AbortOnDrop(task)))))
    }
}
