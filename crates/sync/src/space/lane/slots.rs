// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One session per peer.
//!
//! A slot holds the session with one authenticated peer. When both ends dial
//! at once, the session the smaller peer id dialed is kept: an inbound
//! session is refused, or replaces the outbound one, by that rule, and an
//! outbound session that finds an inbound one already there yields or
//! replaces it the same way. Both ends apply the same rule to the same pair,
//! so they keep the same session.

use super::*;

/// Whether a session the first peer dialed beats one the second dialed.
fn dialed_by_smaller(first: PeerID, second: PeerID) -> bool {
    first.to_bytes() < second.to_bytes()
}

impl<E> Lane<E>
where
    E: Extensions + Clone + Send + Sync + 'static,
{
    fn has_session(&self, peer: PeerID) -> bool {
        lock(&self.state).slots.contains_key(&peer)
    }

    /// Claim `peer`'s slot for a session dialed by this end (`outbound`) or
    /// by the peer, keeping the session the smaller peer id dialed.
    pub(super) fn claim(&self, peer: PeerID, outbound: bool) -> Option<u64> {
        let local = self.dialer.local();
        let mut state = lock(&self.state);
        if state.closed {
            return None;
        }
        if let Some(existing) = state.slots.get(&peer) {
            if existing.outbound != outbound {
                let (new, old) = if outbound {
                    (local, peer)
                } else {
                    (peer, local)
                };
                if !dialed_by_smaller(new, old) {
                    return None;
                }
            }
            if let Some(abort) = &existing.abort {
                abort.abort();
            }
        }
        state.next_id += 1;
        let id = state.next_id;
        state.slots.insert(
            peer,
            Slot {
                id,
                outbound,
                context: None,
                live: None,
                queue: None,
                abort: None,
            },
        );
        drop(state);
        self.changed.notify_waiters();
        Some(id)
    }

    pub(super) fn release_slot(&self, peer: PeerID, slot: u64) {
        let mut state = lock(&self.state);
        if state.slots.get(&peer).is_some_and(|s| s.id == slot) {
            state.slots.remove(&peer);
        }
        drop(state);
        self.changed.notify_waiters();
    }

    pub(super) fn start_session(
        self: &Arc<Self>,
        slot: u64,
        peer: PeerID,
        stream: BoxedStream,
        limits: StreamSyncLimits,
        context: IngressContext,
    ) -> oneshot::Receiver<Result<StreamSyncOutcome, StreamSyncError>> {
        let (done_tx, done_rx) = oneshot::channel();
        let (runner, live) = (self.make)(peer);
        let (queue_tx, mut queue_rx) = mpsc::unbounded_channel();
        let mut state = lock(&self.state);
        if state.closed || state.slots.get(&peer).is_none_or(|s| s.id != slot) {
            return done_rx;
        }
        // A peer the gate dropped between its door and here never starts.
        if self.gate.as_ref().is_some_and(|gate| !gate.stands(peer)) {
            state.slots.remove(&peer);
            self.changed.notify_waiters();
            return done_rx;
        }
        let lane = Arc::clone(self);
        let (pump_live, watch_live) = (live.clone(), live.clone());
        let mut catch_up = self.status.catching_up();
        let session = self.local.run(move || runner(stream, limits));
        let task = async move {
            let pump = async move {
                while let Some(operation) = queue_rx.recv().await {
                    if pump_live.send(operation).await.is_err() {
                        break;
                    }
                }
                std::future::pending::<Infallible>().await
            };
            let watch = async move {
                if watch_live.started().await.is_ok() {
                    catch_up.live();
                }
                std::future::pending::<Infallible>().await
            };
            let result = tokio::select! {
                result = session => result.unwrap_or_else(|| {
                    Err(StreamSyncError::Protocol("the space was left".into()))
                }),
                never = pump => match never {},
                never = watch => match never {},
            };
            lane.release_slot(peer, slot);
            let _ = done_tx.send(result);
        };
        let abort = self.spawn(task);
        if let Some(entry) = state.slots.get_mut(&peer) {
            entry.context = Some(context);
            entry.live = Some(live);
            entry.queue = Some(queue_tx);
            entry.abort = Some(abort);
        }
        done_rx
    }

    pub(super) async fn wait_until_free(&self, peer: PeerID) {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.has_session(peer) {
                return;
            }
            notified.await;
        }
    }
}
