use std::sync::Arc;

use murm_overlay::iroh_mdns::MdnsDiscoveryMode;
use transport::{
    BindIps, IrohTransport, IrohTransportBuilder, PeerID, PeerPath, RelayUrl, Transport,
    TransportError,
};

use super::host::{IrohOverlay, IrohOverlayBuilder, backend};
use super::topics::KnownPeer;

#[derive(Clone, Debug)]
pub struct HostPolicy {
    pub mdns: Option<MdnsDiscoveryMode>,
    pub relay_urls: Vec<RelayUrl>,
    pub bind: BindIps,
}

impl Default for HostPolicy {
    fn default() -> Self {
        Self {
            mdns: Some(MdnsDiscoveryMode::Active),
            relay_urls: Vec::new(),
            bind: BindIps::WILDCARD,
        }
    }
}

impl HostPolicy {
    pub fn parse_relay_urls<'a>(
        urls: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<RelayUrl>, TransportError> {
        urls.into_iter()
            .map(|url| {
                url.parse::<RelayUrl>()
                    .map_err(|error| backend(&format!("relay URL {url:?}"), error))
            })
            .collect()
    }

    pub fn configure_carrier<'a>(
        &self,
        mut builder: IrohTransportBuilder<'a>,
    ) -> IrohTransportBuilder<'a> {
        builder = builder.bind_ips(self.bind);
        for relay in &self.relay_urls {
            builder = builder.relay_url(relay.clone());
        }
        builder
    }

    pub fn configure_overlay(&self, mut builder: IrohOverlayBuilder) -> IrohOverlayBuilder {
        if let Some(mode) = &self.mdns {
            builder = builder.mdns(mode.clone());
        }
        builder
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RejectedPeerHint {
    pub ticket: String,
    pub error: String,
}

pub struct OverlayHost {
    overlay: IrohOverlay,
    topic: [u8; 32],
}

impl OverlayHost {
    pub async fn bind(
        carrier: IrohTransportBuilder<'_>,
        overlay: IrohOverlayBuilder,
        topic: [u8; 32],
        policy: &HostPolicy,
    ) -> Result<Self, TransportError> {
        let carrier = Arc::new(policy.configure_carrier(carrier).bind().await?);
        let overlay = policy.configure_overlay(overlay).mount(carrier).await?;
        Ok(Self { overlay, topic })
    }

    pub fn overlay(&self) -> &IrohOverlay {
        &self.overlay
    }

    pub fn carrier(&self) -> &Arc<IrohTransport> {
        self.overlay.carrier()
    }

    pub fn local_peer_id(&self) -> PeerID {
        self.overlay.local_peer_id()
    }

    pub async fn add_peer(&self, peer: [u8; 32]) -> Result<(), TransportError> {
        self.overlay.add_topics(peer_id(peer)?, &[self.topic]).await
    }

    pub async fn remove_peer(&self, peer: [u8; 32]) -> Result<(), TransportError> {
        self.overlay.remove_topic(peer_id(peer)?, self.topic).await
    }

    pub async fn seed_peers(
        &self,
        peers: impl IntoIterator<Item = [u8; 32]>,
    ) -> Result<(), TransportError> {
        for peer in peers {
            self.add_peer(peer).await?;
        }
        Ok(())
    }

    pub async fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let peer = self.overlay.add_peer_ticket(ticket).await?;
        self.overlay.add_topics(peer, &[self.topic]).await?;
        Ok(peer)
    }

    pub async fn seed_peer_hints(
        &self,
        hints: impl IntoIterator<Item = String>,
    ) -> Vec<RejectedPeerHint> {
        let mut rejected = Vec::new();
        for ticket in hints {
            if let Err(error) = self.add_peer_ticket(&ticket).await {
                rejected.push(RejectedPeerHint {
                    ticket,
                    error: error.to_string(),
                });
            }
        }
        rejected
    }

    pub async fn known_peers(&self) -> Result<Vec<KnownPeer>, TransportError> {
        self.overlay.peers_for_topic(self.topic).await
    }

    pub async fn ticket(&self) -> Result<String, TransportError> {
        self.overlay.ticket().await
    }

    pub async fn peer_ticket(&self, peer: [u8; 32]) -> Result<Option<String>, TransportError> {
        self.carrier().peer_ticket(peer_id(peer)?).await
    }

    pub async fn peer_paths(&self, peer: [u8; 32]) -> Result<Vec<PeerPath>, TransportError> {
        self.carrier().peer_paths(peer_id(peer)?).await
    }

    pub async fn close(&self) -> Result<(), TransportError> {
        self.overlay.close().await
    }
}

fn peer_id(peer: [u8; 32]) -> Result<PeerID, TransportError> {
    PeerID::from_bytes(&peer).map_err(|error| backend("overlay peer id", error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shared_host_policy_does_not_share_node_identity() {
        let policy = HostPolicy {
            mdns: None,
            relay_urls: Vec::new(),
            bind: BindIps::LOOPBACK,
        };
        let host = |seed: [u8; 32], topic: [u8; 32]| {
            let policy = policy.clone();
            async move {
                let carrier = IrohTransport::builder_from_seed_ref(&seed);
                OverlayHost::bind(carrier, IrohOverlay::builder().gossip(), topic, &policy)
                    .await
                    .unwrap()
            }
        };
        let personal = host([31; 32], [1; 32]).await;
        let knot = host([32; 32], [2; 32]).await;
        let personal_id = personal.local_peer_id();
        assert_ne!(personal_id, knot.local_peer_id());
        personal.close().await.unwrap();
        knot.close().await.unwrap();

        let explicitly_reused = host([31; 32], [3; 32]).await;
        assert_eq!(personal_id, explicitly_reused.local_peer_id());
        explicitly_reused.close().await.unwrap();
    }
}
