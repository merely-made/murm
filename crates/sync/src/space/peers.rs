// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Where a joined space finds its peers (decision 42).
//!
//! A [`PeerSource`] turns a space's topic into a feed of peers coming and
//! going. The space dials each peer that comes up and stops redialing one
//! that goes down. The sources here: gossip neighbours on the iroh overlay,
//! a list the owner fills from invitations, and a public space's announces
//! on Reticulum.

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

/// A peer to sync a space with: whom to reach, not by which carrier. A host
/// of several carriers dials this id on each in turn, first on those that
/// hold a route to it (layer_map, phase Legs). Where a member proves one key
/// on every carrier, its id is the same on each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpacePeer {
    /// The peer the carrier dials.
    pub carrier: PeerID,
    /// The key the peer must prove inside the session, or `None` to sync with
    /// whoever answers. `None` is right only for a public space found by its
    /// announce.
    pub key: Option<PeerID>,
}

impl SpacePeer {
    /// A peer whose carrier id is also the key it proves: every Mere peer,
    /// whose transport identity is its master key.
    pub fn new(peer: PeerID) -> Self {
        Self {
            carrier: peer,
            key: Some(peer),
        }
    }
}

/// A change in who a space can sync with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerEvent {
    /// Dial this peer, and redial it after a failure.
    Up(SpacePeer),
    /// Stop redialing the peer with this carrier id, on every carrier of the
    /// host. A live session runs on until it ends.
    Down(PeerID),
}

/// A source's feed for one space: its events and whatever keeps the source
/// subscribed.
pub struct PeerFeed {
    events: mpsc::UnboundedReceiver<PeerEvent>,
    _keep: Box<dyn Send + Sync>,
}

impl PeerFeed {
    /// A feed of `events`, holding `keep` (a subscription, a task guard)
    /// until the space leaves.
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

/// Where a joined space finds peers.
pub trait PeerSource: Send + Sync {
    /// Start a feed of peers for `topic`.
    fn feed(&self, topic: Topic) -> FeedFuture<'_>;
}

/// Aborts a task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Gossip neighbours on the iroh overlay, on the space's peer-sampling topic
/// ([`sync_overlay_topic`]). Gossip bootstraps from address-book peers
/// tagged with that topic.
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
            // Another lane may hold this topic already: then no Joined event
            // comes, so start from its current neighbours.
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

/// Peers the owner names: from invitations, a card, a route. Clones share
/// the list; changes reach every space fed from it.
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
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ListInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn broadcast(inner: &mut ListInner, event: PeerEvent) {
        inner.subscribers.retain(|tx| tx.send(event).is_ok());
    }

    /// Add a peer, or replace the one with its carrier id.
    pub fn add(&self, peer: SpacePeer) {
        let mut inner = self.lock();
        inner.peers.insert(peer.carrier, peer);
        Self::broadcast(&mut inner, PeerEvent::Up(peer));
    }

    /// Remove the peer with this carrier id.
    pub fn remove(&self, carrier: PeerID) {
        let mut inner = self.lock();
        if inner.peers.remove(&carrier).is_some() {
            Self::broadcast(&mut inner, PeerEvent::Down(carrier));
        }
    }

    /// The peers listed now.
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

/// Holders of a public space on Reticulum: whoever announces
/// [`public_space_alpn`](crate::sync_lane::public_space_alpn) for it
/// (decision 41). The carrier must watch that name.
///
/// An announce names a carrier, not a key, so these peers sync with whoever
/// answers.
#[cfg(feature = "reticulum")]
#[derive(Clone)]
pub struct AnnouncedPeers {
    carrier: Arc<transport::ReticulumTransport>,
    poll: std::time::Duration,
}

#[cfg(feature = "reticulum")]
impl AnnouncedPeers {
    /// Watch `carrier`'s announces, checking once a second.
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
