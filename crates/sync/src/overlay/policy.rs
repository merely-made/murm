// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One carrier and its overlay, tied to one caller-chosen topic.
//!
//! Product hosts still own identity, admission, stores and protocol handlers.
//! This owns the repeated work around them: relay, bind and discovery policy,
//! route seeding, the peer report, and orderly shutdown.

use std::sync::Arc;

use murm_overlay::iroh_mdns::MdnsDiscoveryMode;
use transport::{
    BindIps, IrohTransport, IrohTransportBuilder, PeerID, PeerPath, RelayUrl, Transport,
    TransportError,
};

use super::host::{IrohOverlay, IrohOverlayBuilder, backend};
use super::topics::KnownPeer;

/// Owner-selected network policy for a resident endpoint.
#[derive(Clone, Debug)]
pub struct HostPolicy {
    /// Local discovery mode. `None` disables mDNS.
    pub mdns: Option<MdnsDiscoveryMode>,
    /// Explicit relays trusted by the owner.
    pub relay_urls: Vec<RelayUrl>,
    /// Where the endpoint binds: every interface unless a single-host test
    /// asks for [`BindIps::LOOPBACK`] (long-runs D1).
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
    /// Parse owner-configured relay strings with one fail-closed policy.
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

    /// Apply bind and relay policy to a carrier builder; the policy's bind
    /// replaces any the builder was given.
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

    /// Apply discovery policy to an overlay builder.
    pub fn configure_overlay(&self, mut builder: IrohOverlayBuilder) -> IrohOverlayBuilder {
        if let Some(mode) = &self.mdns {
            builder = builder.mdns(mode.clone());
        }
        builder
    }
}

/// A stored route that could not be restored during startup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RejectedPeerHint {
    /// The supplied ticket.
    pub ticket: String,
    /// Parse or address-book failure.
    pub error: String,
}

/// One carrier and its overlay, associated with one caller-chosen topic.
///
/// Association with the topic is reachability state only. The caller admits
/// operations and content reads from its own authority.
pub struct OverlayHost {
    overlay: IrohOverlay,
    topic: [u8; 32],
}

impl OverlayHost {
    /// Bind the carrier, then mount the overlay, both under `policy`.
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

    /// The overlay, for protocol-specific joining.
    pub fn overlay(&self) -> &IrohOverlay {
        &self.overlay
    }

    /// The carrier, for blob I/O and outside protocols.
    pub fn carrier(&self) -> &Arc<IrohTransport> {
        self.overlay.carrier()
    }

    /// Stable authenticated endpoint identity.
    pub fn local_peer_id(&self) -> PeerID {
        self.overlay.local_peer_id()
    }

    /// Associate a peer identity with this topic.
    pub async fn add_peer(&self, peer: [u8; 32]) -> Result<(), TransportError> {
        self.overlay.add_topics(peer_id(peer)?, &[self.topic]).await
    }

    /// Remove only this topic association, keeping learned routes.
    pub async fn remove_peer(&self, peer: [u8; 32]) -> Result<(), TransportError> {
        self.overlay.remove_topic(peer_id(peer)?, self.topic).await
    }

    /// Seed identities that should take part in this topic.
    pub async fn seed_peers(
        &self,
        peers: impl IntoIterator<Item = [u8; 32]>,
    ) -> Result<(), TransportError> {
        for peer in peers {
            self.add_peer(peer).await?;
        }
        Ok(())
    }

    /// Apply an owner-supplied ticket and tag its peer at once.
    pub async fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let peer = self.overlay.add_peer_ticket(ticket).await?;
        self.overlay.add_topics(peer, &[self.topic]).await?;
        Ok(peer)
    }

    /// Restore cached route hints without making stale state a startup error.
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

    /// Current route and connection report for this topic.
    pub async fn known_peers(&self) -> Result<Vec<KnownPeer>, TransportError> {
        self.overlay.peers_for_topic(self.topic).await
    }

    /// This endpoint's shareable current route.
    pub async fn ticket(&self) -> Result<String, TransportError> {
        self.overlay.ticket().await
    }

    /// Current route for one peer, if known.
    pub async fn peer_ticket(&self, peer: [u8; 32]) -> Result<Option<String>, TransportError> {
        self.carrier().peer_ticket(peer_id(peer)?).await
    }

    /// Every address held for one peer, with which ones carry traffic now.
    pub async fn peer_paths(&self, peer: [u8; 32]) -> Result<Vec<PeerPath>, TransportError> {
        self.carrier().peer_paths(peer_id(peer)?).await
    }

    /// Gracefully close the endpoint after protocol sessions have left.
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
