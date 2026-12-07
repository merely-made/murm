// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Topic membership and the peer report: who the address book ties to a
//! topic, and whether this node is talking to each of them now.

use std::collections::HashSet;

use murm_overlay::addrs::NodeInfo;
use p2panda_core::{Topic, VerifyingKey};
use transport::{PeerID, Transport, TransportError};

use super::host::{IrohOverlay, backend};

/// A peer the address book associates with a topic.
///
/// Identity and reachability are separate facts and this type keeps them so.
/// A paired device is named by its peer id forever; whether it can be reached
/// right now is a property of what discovery has currently resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownPeer {
    /// The peer's durable identity.
    pub peer: PeerID,
    /// Whether the address book holds an address for it. Knowledge of an
    /// address, not a live link: read [`connected`](Self::connected) for that.
    pub reachable: bool,
    /// Whether this node is configured as a discovery bootstrap locally.
    pub bootstrap: bool,
    /// Whether this node is talking to the peer now.
    ///
    /// While subscribed to the topic's gossip: whether the peer is a direct
    /// gossip neighbour there. Otherwise: whether at least one connection to
    /// it is open on the carrier, whichever protocol opened it. Neither reads
    /// iroh's path state, which is wrong both ways (it can mark a delivering
    /// peer inactive when both sides dial at once, and keeps a dead peer
    /// active for a minute); that view stays in
    /// [`IrohTransport::peer_paths`](transport::IrohTransport::peer_paths).
    pub connected: bool,
    /// Whether this node is subscribed to the topic's gossip, so `connected`
    /// is gossip's answer; false means the open-connection count gave it.
    pub on_overlay: bool,
}

/// How [`KnownPeer::connected`] is decided. Tests switch it to show what
/// each source says alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveRule {
    /// Gossip neighbours when subscribed, else the open-connection count.
    Live,
    /// iroh's path state for every peer.
    #[cfg(test)]
    Path,
    /// Gossip neighbours when subscribed, else nothing: no connection count.
    #[cfg(test)]
    NoCount,
}

impl IrohOverlay {
    /// Peers the address book associates with `topic`, however they were
    /// learned: mDNS, a ticket, or [`add_peer`](Self::add_peer). This node is
    /// left out.
    pub async fn peers_for_topic(&self, topic: [u8; 32]) -> Result<Vec<KnownPeer>, TransportError> {
        self.peers_for_topic_by(topic, LiveRule::Live).await
    }

    pub(super) async fn peers_for_topic_by(
        &self,
        topic: [u8; 32],
        rule: LiveRule,
    ) -> Result<Vec<KnownPeer>, TransportError> {
        let infos = self
            .address_book
            .node_infos_by_topics([Topic::from(topic)])
            .await
            .map_err(|e| backend("node_infos_by_topics", e))?;
        let local = self.carrier.local_peer_id().to_bytes();
        // Gossip tags this node with a topic when it subscribes and untags it
        // when it leaves, so the self record is the subscription.
        let subscribed = infos.iter().any(|info| info.node_id.as_bytes() == &local);
        let neighbours = if subscribed {
            self.gossip_neighbours(topic).await
        } else {
            HashSet::new()
        };
        let mut peers = Vec::new();
        for info in infos {
            if info.node_id.as_bytes() == &local {
                continue;
            }
            let peer =
                PeerID::from_bytes(info.node_id.as_bytes()).map_err(|e| backend("peer id", e))?;
            let connected = match rule {
                LiveRule::Live if subscribed => neighbours.contains(info.node_id.as_bytes()),
                LiveRule::Live => self.carrier.open_connections(peer) > 0,
                #[cfg(test)]
                LiveRule::NoCount => neighbours.contains(info.node_id.as_bytes()),
                #[cfg(test)]
                LiveRule::Path => self.path_active(peer).await,
            };
            peers.push(KnownPeer {
                peer,
                reachable: info.transports.is_some(),
                bootstrap: info.bootstrap,
                connected,
                on_overlay: subscribed,
            });
        }
        Ok(peers)
    }

    #[cfg(test)]
    async fn path_active(&self, peer: PeerID) -> bool {
        self.carrier
            .peer_paths(peer)
            .await
            .map(|paths| paths.iter().any(|path| path.active))
            .unwrap_or(false)
    }

    /// Direct gossip neighbours on `topic`, from gossip's own record of its
    /// neighbour events. Empty without gossip.
    async fn gossip_neighbours(&self, topic: [u8; 32]) -> HashSet<[u8; 32]> {
        let Some(gossip) = &self.gossip else {
            return HashSet::new();
        };
        gossip
            .events_with_neighbours(Topic::from(topic))
            .await
            .map(|(_, neighbours)| neighbours.iter().map(|node| *node.as_bytes()).collect())
            .unwrap_or_default()
    }

    /// Stop treating `peer` as a member of `topic`. The peer's addresses stay.
    pub async fn remove_topic(&self, peer: PeerID, topic: [u8; 32]) -> Result<(), TransportError> {
        self.address_book
            .remove_topic(node_key(peer)?, Topic::from(topic))
            .await
            .map_err(|e| backend("remove_topic", e))
    }

    /// Tag a peer with exactly these topics, so gossip can bootstrap their
    /// overlays to it. Pair with [`add_peer`](Self::add_peer) for its address.
    pub async fn set_topics(
        &self,
        peer: PeerID,
        topics: &[[u8; 32]],
    ) -> Result<(), TransportError> {
        let node_id = node_key(peer)?;
        self.ensure_record(node_id).await?;
        self.address_book
            .set_topics(node_id, topics.iter().map(|t| Topic::from(*t)))
            .await
            .map_err(|e| backend("set_topics", e))
    }

    /// Tag a peer with more topics, keeping its existing set. Two lanes on
    /// one carrier use this, or each clobbers the other's overlay.
    pub async fn add_topics(
        &self,
        peer: PeerID,
        topics: &[[u8; 32]],
    ) -> Result<(), TransportError> {
        let node_id = node_key(peer)?;
        self.ensure_record(node_id).await?;
        for topic in topics {
            self.address_book
                .add_topic(node_id, Topic::from(*topic))
                .await
                .map_err(|e| backend("add_topic", e))?;
        }
        Ok(())
    }

    /// Give a peer an address-book record before tagging it, in one store
    /// transaction: a topic's members are the nodes holding both a record and
    /// the topic, and an address arriving between a check and an overwrite
    /// would be lost (pairing plan D1b).
    async fn ensure_record(&self, node_id: VerifyingKey) -> Result<(), TransportError> {
        self.address_store
            .insert_node_info_if_absent(NodeInfo::new(node_id))
            .await
            .map(|_| ())
            .map_err(|e| backend("address record", e))
    }
}

fn node_key(peer: PeerID) -> Result<VerifyingKey, TransportError> {
    VerifyingKey::from_bytes(&peer.to_bytes()).map_err(|e| backend("peer key", e))
}

/// Mix value the overlay's sync manager uses to derive the gossip overlay
/// topic from a sync topic, replicated from its private constant.
const GOSSIP_TOPIC_MIX_VALUE: [u8; 32] = [
    253, 6, 251, 217, 173, 228, 215, 244, 130, 181, 150, 142, 220, 244, 49, 219, 35, 94, 163, 197,
    229, 93, 143, 227, 97, 61, 38, 202, 63, 250, 26, 233,
];

/// The gossip topic a joined space samples peers on ([`GossipPeers`](crate::GossipPeers)):
/// `BLAKE3(topic ++ mix)`. Tag peers with this, not the raw sync topic.
pub fn sync_overlay_topic(sync_topic: [u8; 32]) -> [u8; 32] {
    let hash = p2panda_core::Hash::digest(
        [sync_topic.as_slice(), GOSSIP_TOPIC_MIX_VALUE.as_slice()].concat(),
    );
    *hash.as_bytes()
}
