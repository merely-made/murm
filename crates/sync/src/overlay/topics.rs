use std::collections::HashSet;

use murm_overlay::addrs::NodeInfo;
use p2panda_core::{Topic, VerifyingKey};
use transport::{PeerID, Transport, TransportError};

use super::host::{IrohOverlay, backend};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownPeer {
    pub peer: PeerID,
    pub reachable: bool,
    pub bootstrap: bool,
    pub connected: bool,
    pub on_overlay: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveRule {
    Live,
    #[cfg(test)]
    Path,
    #[cfg(test)]
    NoCount,
}

impl IrohOverlay {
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

    pub async fn remove_topic(&self, peer: PeerID, topic: [u8; 32]) -> Result<(), TransportError> {
        self.address_book
            .remove_topic(node_key(peer)?, Topic::from(topic))
            .await
            .map_err(|e| backend("remove_topic", e))
    }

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

const GOSSIP_TOPIC_MIX_VALUE: [u8; 32] = [
    253, 6, 251, 217, 173, 228, 215, 244, 130, 181, 150, 142, 220, 244, 49, 219, 35, 94, 163, 197,
    229, 93, 143, 227, 97, 61, 38, 202, 63, 250, 26, 233,
];

pub fn sync_overlay_topic(sync_topic: [u8; 32]) -> [u8; 32] {
    let hash = p2panda_core::Hash::digest(
        [sync_topic.as_slice(), GOSSIP_TOPIC_MIX_VALUE.as_slice()].concat(),
    );
    *hash.as_bytes()
}
