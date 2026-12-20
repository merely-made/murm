use std::time::Duration;

use retinue::hash::AddressHash;
use retinue::identity::Identity;
use tokio::time::{Instant, sleep};

use super::{ReticulumTransport, destination_name_for_alpn};
use crate::{Alpn, PeerID, RnsRoute, TransportError};

const PATH_POLL: Duration = Duration::from_millis(100);

impl ReticulumTransport {
    pub fn route(&self) -> RnsRoute {
        RnsRoute::from_public_bytes(self.identity.to_public_bytes())
            .expect("this transport's own identity carries a valid signing key")
    }

    pub fn add_route(&self, route: &RnsRoute) -> Result<PeerID, TransportError> {
        let identity = Identity::from_public_bytes(route.public_bytes())
            .map_err(|_| TransportError::Backend("route identity refused".into()))?;
        self.routes
            .lock()
            .expect("routes mutex poisoned")
            .insert(route.peer(), identity);
        Ok(route.peer())
    }

    fn announced_on(&self, peer: &PeerID, alpn: &Alpn) -> bool {
        self.peers
            .lock()
            .expect("peers mutex poisoned")
            .get(peer)
            .is_some_and(|by_alpn| by_alpn.contains_key(alpn))
    }

    pub(super) fn knows_peer(&self, peer: &PeerID) -> bool {
        self.peers
            .lock()
            .expect("peers mutex poisoned")
            .contains_key(peer)
            || self
                .routes
                .lock()
                .expect("routes mutex poisoned")
                .contains_key(peer)
    }

    fn known_identity(&self, peer: &PeerID, alpn: &Alpn) -> Option<Identity> {
        {
            let peers = self.peers.lock().expect("peers mutex poisoned");
            if let Some(by_alpn) = peers.get(peer)
                && let Some(identity) = by_alpn.get(alpn).or_else(|| by_alpn.values().next())
            {
                return Some(*identity);
            }
        }
        self.routes
            .lock()
            .expect("routes mutex poisoned")
            .get(peer)
            .copied()
    }

    pub(super) async fn resolve_peer(
        &self,
        peer: &PeerID,
        alpn: &Alpn,
    ) -> Result<(Identity, AddressHash), TransportError> {
        let start = Instant::now();
        let name = destination_name_for_alpn(alpn);
        loop {
            let known = self
                .known_identity(peer, alpn)
                .map(|identity| (identity, name.destination_hash(&identity)));
            if let Some((_, dest)) = known {
                if self.announced_on(peer, alpn) || self.endpoint.has_path(dest) {
                    return Ok(known.expect("checked above"));
                }
                self.endpoint.request_path(dest);
            }
            if start.elapsed() >= self.connect_timeout {
                return known.ok_or_else(|| {
                    TransportError::Backend("peer not discovered before timeout".into())
                });
            }
            sleep(PATH_POLL).await;
        }
    }
}
