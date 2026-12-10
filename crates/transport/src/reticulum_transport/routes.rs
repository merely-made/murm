// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Peers named by routes, and finding a path before a dial
//! (murm_under_p2mere B3, decision 39).
//!
//! Announces are one way to learn a peer. A route is the other: an
//! invitation carries the peer's public identity, and the dialer asks the
//! network for a path to the destination it computes from it. The path
//! request is answered with an announce, from the peer or a transport node
//! that heard one, so the dialer does not wait for the next periodic
//! announce. On a radio mesh that interval can be hours.

use std::time::Duration;

use retinue::hash::AddressHash;
use retinue::identity::Identity;
use tokio::time::{Instant, sleep};

use super::{ReticulumTransport, destination_name_for_alpn};
use crate::{Alpn, PeerID, RnsRoute, TransportError};

/// How often a dial waiting for a path checks for one. Path requests are
/// rate-limited per destination inside retinue, so asking on every check is
/// safe.
const PATH_POLL: Duration = Duration::from_millis(100);

impl ReticulumTransport {
    /// This transport's route: what an invitation carries so a peer can dial
    /// this one without having heard its announce.
    ///
    /// # Panics
    /// Never: the identity's signing half is the master public key.
    pub fn route(&self) -> RnsRoute {
        RnsRoute::from_public_bytes(self.identity.to_public_bytes())
            .expect("this transport's own identity carries a valid signing key")
    }

    /// Learn a peer from a route, and return the peer it names.
    ///
    /// A route is a hint: the peer is reachable at the destinations its
    /// identity yields, if anyone carries traffic to them. It proves nothing
    /// about who answers, which the session's security still checks.
    ///
    /// # Errors
    /// [`TransportError::Backend`] when retinue refuses the identity.
    ///
    /// # Panics
    /// If the route table's lock was poisoned by a panic elsewhere.
    pub fn add_route(&self, route: &RnsRoute) -> Result<PeerID, TransportError> {
        let identity = Identity::from_public_bytes(route.public_bytes())
            .map_err(|_| TransportError::Backend("route identity refused".into()))?;
        self.routes
            .lock()
            .expect("routes mutex poisoned")
            .insert(route.peer(), identity);
        Ok(route.peer())
    }

    /// Whether `peer` has announced `alpn` itself.
    fn announced_on(&self, peer: &PeerID, alpn: &Alpn) -> bool {
        self.peers
            .lock()
            .expect("peers mutex poisoned")
            .get(peer)
            .is_some_and(|by_alpn| by_alpn.contains_key(alpn))
    }

    /// Whether an announce on any name, or a route, has named `peer`.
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

    /// The peer's identity: from an announce on `alpn`, then from an announce
    /// on any name (the identity is the same for every destination), then
    /// from a route.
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

    /// Resolve a peer's identity and destination on `alpn`, all within
    /// [`connect_timeout`](Self::connect_timeout).
    ///
    /// A peer heard announcing `alpn` dials at once: the announce is the
    /// destination's own word that it serves here, and a direct neighbour's
    /// announce need not leave a path entry. A peer known only from another
    /// name or a route first waits for a path to the destination. Without
    /// one the identity still dials: retinue then broadcasts the link
    /// request, which reaches a neighbour but no further.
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
