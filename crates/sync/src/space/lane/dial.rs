// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Dialing, and the door.
//!
//! ## Dialing
//!
//! Each peer a source brings up gets a supervisor. It waits while the peer
//! has a session, dials when it has none, retries a failure after
//! [`RETRY`], and stops when the source takes the peer down, the peer's
//! hooks or its gate reject it, or a session ends cleanly (the peer left).
//!
//! ## The door (D64)
//!
//! A lane joined with a gate runs the door on each session's stream after
//! the hooks pass and before the slot is claimed, and judges its live
//! sessions again after each door (see [`gate`](super::gate)).

use super::*;

impl<E> Lane<E>
where
    E: Extensions + Clone + Send + Sync + 'static,
{
    /// Run the hooks on an authenticated peer.
    pub(super) async fn hooks_allow(&self, peer: PeerID) -> bool {
        let Ok(node) = p2panda_core::VerifyingKey::from_bytes(&peer.to_bytes()) else {
            return false;
        };
        matches!(
            self.hooks.after_handshake(node, &self.topic).await,
            AfterHandshakeOutcome::Accept
        )
    }

    /// Supervise dialing one peer from a source.
    pub(super) fn supervise(self: &Arc<Self>, peer: SpacePeer) {
        if self.dialer.is_local(peer.carrier) {
            return;
        }
        let mut state = lock(&self.state);
        if state.closed || state.supervisors.contains_key(&peer.carrier) {
            return;
        }
        state.next_id += 1;
        let id = state.next_id;
        let lane = Arc::clone(self);
        let abort = self.spawn(async move {
            lane.dial_loop(peer).await;
            let mut state = lock(&lane.state);
            if state
                .supervisors
                .get(&peer.carrier)
                .is_some_and(|(s, _)| *s == id)
            {
                state.supervisors.remove(&peer.carrier);
            }
        });
        state.supervisors.insert(peer.carrier, (id, abort));
    }

    async fn dial_loop(self: &Arc<Self>, peer: SpacePeer) {
        // The key the peer proved last time, when the source named none.
        let mut known = peer.key;
        let mut wait = RETRY;
        loop {
            if let Some(key) = known {
                self.wait_until_free(key).await;
            }
            if let Ok((mut stream, limits, proved, context)) =
                self.dialer.dial(peer, self.key).await
            {
                known = Some(proved);
                if !self.hooks_allow(proved).await {
                    return;
                }
                match self.run_door(proved, &mut stream, true).await {
                    DoorOutcome::Refused => return,
                    // Refused by the peer, or cut: retry, less often (D71).
                    DoorOutcome::Cut | DoorOutcome::Lost => {
                        wait = backed_off(self.gate.as_deref(), wait);
                    },
                    DoorOutcome::Admitted => {
                        wait = RETRY;
                        if let Some(slot) = self.claim(proved, true) {
                            // The peer closed the session: it left.
                            let done = self.start_session(slot, proved, stream, limits, context);
                            if let Ok(Ok(_)) = done.await {
                                return;
                            }
                        } else {
                            // The peer's own session won; wait for it to end.
                            continue;
                        }
                    },
                }
            }
            tokio::time::sleep(wait).await;
        }
    }

    /// Run the door on a session's stream, if the lane is gated, then judge
    /// the live sessions again.
    pub(super) async fn run_door(
        &self,
        peer: PeerID,
        stream: &mut BoxedStream,
        outbound: bool,
    ) -> DoorOutcome {
        let Some(gate) = &self.gate else {
            return DoorOutcome::Admitted;
        };
        let outcome = if outbound {
            dial_door(&**gate, peer, stream).await
        } else {
            accept_door(&**gate, peer, stream).await
        };
        if outcome.shut_here() {
            self.status.refused_at_door();
        }
        self.rejudge();
        outcome
    }
}
