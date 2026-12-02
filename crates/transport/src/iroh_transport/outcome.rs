// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The connection outcome feed (decision 8): one record per connection, for
//! an overlay to keep its own address book from.

use std::sync::Arc;

use iroh::EndpointAddr;
use iroh::endpoint::Connection;
use tokio::sync::broadcast;

use crate::PeerID;

/// Who opened a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionDirection {
    /// A remote peer dialled this node.
    Inbound,
    /// This node dialled the remote peer.
    Outbound,
}

/// One connection's outcome.
///
/// Inbound records are emitted once the handshake authenticates the remote;
/// an inbound attempt that fails before that names no peer and is not
/// recorded. Outbound records are emitted for every dial, success or failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionOutcome {
    /// The remote peer.
    pub peer: PeerID,
    /// Who opened it.
    pub direction: ConnectionDirection,
    /// Whether the connection was established.
    pub succeeded: bool,
    /// For an authenticated inbound connection, the remote's addresses as
    /// iroh observed them: a local dial hint, not a peer-signed record.
    pub observed: Option<EndpointAddr>,
}

/// The sending half. Sending never waits: a subscriber that falls behind the
/// buffer loses the oldest records and reads `Lagged`.
///
/// Records ride in an `Arc` so each slot of the ring is one pointer. tokio
/// builds the ring by moving empty slots off the stack, and an empty
/// `Option<ConnectionOutcome>` carried ~260 uninitialised bytes with it:
/// whatever the stack held, at times key bytes iroh's bind left there (the
/// seed residue test). A null pointer leaves no such bytes.
#[derive(Clone, Debug)]
pub(crate) struct Outcomes {
    tx: broadcast::Sender<Arc<ConnectionOutcome>>,
}

impl Outcomes {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            tx: broadcast::channel(capacity.max(1)).0,
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Arc<ConnectionOutcome>> {
        self.tx.subscribe()
    }

    fn emit(&self, outcome: ConnectionOutcome) {
        // No subscriber is not an error.
        let _ = self.tx.send(Arc::new(outcome));
    }

    /// An authenticated inbound connection, with the paths iroh observed.
    pub(crate) fn inbound(&self, connection: &Connection) {
        let Ok(peer) = PeerID::from_bytes(connection.remote_id().as_bytes()) else {
            return;
        };
        let observed = EndpointAddr {
            id: connection.remote_id(),
            addrs: connection
                .paths()
                .iter()
                .map(|path| path.remote_addr().clone())
                .collect(),
        };
        self.emit(ConnectionOutcome {
            peer,
            direction: ConnectionDirection::Inbound,
            succeeded: true,
            observed: (!observed.addrs.is_empty()).then_some(observed),
        });
    }

    /// A dial this node made.
    pub(crate) fn outbound(&self, peer: PeerID, succeeded: bool) {
        self.emit(ConnectionOutcome {
            peer,
            direction: ConnectionDirection::Outbound,
            succeeded,
            observed: None,
        });
    }
}
