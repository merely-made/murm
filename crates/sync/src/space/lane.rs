// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One joined lane: its live sessions, one per peer, the drain into the
//! owner's `accept`, and relay between sessions.
//!
//! ## One session per peer
//!
//! A slot holds the session with one authenticated peer. When both ends dial
//! at once, the session the smaller peer id dialed is kept: an inbound
//! session is refused, or replaces the outbound one, by that rule, and an
//! outbound session that finds an inbound one already there yields or
//! replaces it the same way. Both ends apply the same rule to the same pair,
//! so they keep the same session.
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
//!
//! ## Relay (decision 44)
//!
//! Every session feeds one drain, which calls the owner's `accept` in order.
//! An operation `accept` counts is queued to every other live session, as a
//! published one is to all of them. A session sends an operation at most
//! once, whichever way it came, so relay never loops.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use p2panda_core::{Extensions, Operation, Topic};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::{AbortHandle, JoinSet};
use transport::PeerID;

use super::gate::{DoorOutcome, SpaceGate, accept_door, backed_off, dial_door};
use super::hooks::{AfterHandshakeOutcome, DynSyncHooks};
use super::host::Dialer;
use super::local::LocalRunner;
use super::peers::{PeerEvent, PeerFeed, SpacePeer};
use super::status::StatusCell;
use super::{BoxedStream, SyncRound, SyncStatus};
use crate::live::LiveSender;
use crate::{StreamSyncError, StreamSyncLimits, StreamSyncOutcome};

/// How long a supervisor waits before redialing a peer whose session failed.
pub(crate) const RETRY: Duration = Duration::from_secs(5);

/// How long [`Lane::leave_and_wait`] lets sessions close before aborting
/// them.
const CLOSE_GRACE: Duration = Duration::from_secs(1);

pub(crate) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Runs one session over a stream the host secured and admitted. The
/// session's future runs on the lane's own thread ([`LocalRunner`]).
pub(crate) type SessionRunner = Box<
    dyn FnOnce(
            BoxedStream,
            StreamSyncLimits,
        ) -> Pin<Box<dyn Future<Output = Result<StreamSyncOutcome, StreamSyncError>>>>
        + Send,
>;

/// Makes a live session whose arrivals are tagged with the peer it runs with.
pub(crate) type MakeSession<E> =
    Box<dyn Fn(PeerID) -> (SessionRunner, LiveSender<E>) + Send + Sync>;

/// An operation a session received, waiting for the owner's verdict.
pub(crate) struct Arrival<E> {
    pub(crate) operation: Operation<E>,
    pub(crate) origin: PeerID,
    pub(crate) verdict: oneshot::Sender<bool>,
}

/// What the host needs from a lane to serve an inbound session.
pub(crate) trait LaneEntry: Send + Sync {
    /// Run the lane's hooks on an authenticated peer.
    fn allows(self: Arc<Self>, peer: PeerID) -> BoxFuture<'static, bool>;
    /// Whether the lane was joined with a gate.
    fn gated(&self) -> bool;
    /// Run the door on an inbound stream. The stream back if admitted.
    fn door(
        self: Arc<Self>,
        peer: PeerID,
        stream: BoxedStream,
    ) -> BoxFuture<'static, Option<BoxedStream>>;
    /// Claim the peer's slot for an inbound session, by the tie-break rule.
    fn claim_inbound(&self, peer: PeerID) -> Option<u64>;
    /// Give back a claimed slot that never started.
    fn release(&self, peer: PeerID, slot: u64);
    /// Run the session in a claimed slot. Resolves when it ends.
    fn start(
        self: Arc<Self>,
        slot: u64,
        peer: PeerID,
        stream: BoxedStream,
        limits: StreamSyncLimits,
    ) -> oneshot::Receiver<Result<StreamSyncOutcome, StreamSyncError>>;
}

/// What [`Lane::new`] is built from.
pub(crate) struct LaneConfig<E> {
    pub(crate) key: [u8; 32],
    pub(crate) topic: Topic,
    pub(crate) hooks: Box<dyn DynSyncHooks<Topic>>,
    pub(crate) make: MakeSession<E>,
    pub(crate) dialer: Arc<dyn Dialer>,
    pub(crate) gate: Option<Arc<dyn SpaceGate>>,
}

struct Slot<E> {
    id: u64,
    outbound: bool,
    live: Option<LiveSender<E>>,
    queue: Option<mpsc::UnboundedSender<Operation<E>>>,
    abort: Option<AbortHandle>,
}

struct LaneState<E> {
    next_id: u64,
    slots: HashMap<PeerID, Slot<E>>,
    supervisors: HashMap<PeerID, (u64, AbortHandle)>,
    closed: bool,
}

pub(crate) struct Lane<E> {
    key: [u8; 32],
    topic: Topic,
    hooks: Box<dyn DynSyncHooks<Topic>>,
    make: MakeSession<E>,
    dialer: Arc<dyn Dialer>,
    gate: Option<Arc<dyn SpaceGate>>,
    state: Mutex<LaneState<E>>,
    status: StatusCell,
    changed: Notify,
    tasks: Mutex<JoinSet<()>>,
    local: LocalRunner,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a session the first peer dialed beats one the second dialed.
fn dialed_by_smaller(first: PeerID, second: PeerID) -> bool {
    first.to_bytes() < second.to_bytes()
}

impl<E> Lane<E>
where
    E: Extensions + Clone + Send + Sync + 'static,
{
    pub(crate) fn new(config: LaneConfig<E>) -> Arc<Self> {
        Arc::new(Self {
            key: config.key,
            topic: config.topic,
            hooks: config.hooks,
            make: config.make,
            dialer: config.dialer,
            gate: config.gate,
            state: Mutex::new(LaneState {
                next_id: 0,
                slots: HashMap::new(),
                supervisors: HashMap::new(),
                closed: false,
            }),
            status: StatusCell::default(),
            changed: Notify::new(),
            tasks: Mutex::new(JoinSet::new()),
            local: LocalRunner::new(),
        })
    }

    pub(crate) fn key(&self) -> [u8; 32] {
        self.key
    }

    /// Spawn a task the lane owns: aborted when the lane leaves. Finished
    /// tasks are reaped here.
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) -> AbortHandle {
        let mut tasks = lock(&self.tasks);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task)
    }

    /// Start the drain: every session's arrivals reach `accept` in order.
    pub(crate) fn drain<A, Fut>(
        self: &Arc<Self>,
        mut arrivals: mpsc::UnboundedReceiver<Arrival<E>>,
        mut accept: A,
    ) where
        A: FnMut(Operation<E>) -> Fut + Send + 'static,
        Fut: Future<Output = bool> + Send,
    {
        let lane = Arc::clone(self);
        let _ = self.spawn(async move {
            while let Some(arrival) = arrivals.recv().await {
                let counted = accept(arrival.operation.clone()).await;
                if counted {
                    lane.status.accepted();
                    lane.queue(&arrival.operation, Some(arrival.origin));
                }
                let _ = arrival.verdict.send(counted);
            }
        });
    }

    /// Follow a peer feed: supervise each peer it brings up.
    pub(crate) fn follow(self: &Arc<Self>, mut feed: PeerFeed) {
        let lane = Arc::clone(self);
        let _ = self.spawn(async move {
            while let Some(event) = feed.next().await {
                match event {
                    PeerEvent::Up(peer) => lane.supervise(peer),
                    PeerEvent::Down(carrier) => {
                        if let Some((_, abort)) = lock(&lane.state).supervisors.remove(&carrier) {
                            abort.abort();
                        }
                    },
                }
            }
        });
    }

    /// Queue an operation to every live session except `origin`'s.
    fn queue(&self, operation: &Operation<E>, origin: Option<PeerID>) {
        let state = lock(&self.state);
        for (peer, slot) in &state.slots {
            if Some(*peer) != origin
                && let Some(queue) = &slot.queue
            {
                let _ = queue.send(operation.clone());
            }
        }
    }

    pub(crate) fn publish(&self, operation: &Operation<E>) {
        self.queue(operation, None);
    }

    fn has_session(&self, peer: PeerID) -> bool {
        lock(&self.state).slots.contains_key(&peer)
    }

    /// Claim `peer`'s slot for a session dialed by this end (`outbound`) or
    /// by the peer, keeping the session the smaller peer id dialed.
    fn claim(&self, peer: PeerID, outbound: bool) -> Option<u64> {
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
                live: None,
                queue: None,
                abort: None,
            },
        );
        drop(state);
        self.changed.notify_waiters();
        Some(id)
    }

    fn release_slot(&self, peer: PeerID, slot: u64) {
        let mut state = lock(&self.state);
        if state.slots.get(&peer).is_some_and(|s| s.id == slot) {
            state.slots.remove(&peer);
        }
        drop(state);
        self.changed.notify_waiters();
    }

    fn start_session(
        self: &Arc<Self>,
        slot: u64,
        peer: PeerID,
        stream: BoxedStream,
        limits: StreamSyncLimits,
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
            entry.live = Some(live);
            entry.queue = Some(queue_tx);
            entry.abort = Some(abort);
        }
        done_rx
    }

    /// Run the hooks on an authenticated peer.
    async fn hooks_allow(&self, peer: PeerID) -> bool {
        let Ok(node) = p2panda_core::VerifyingKey::from_bytes(&peer.to_bytes()) else {
            return false;
        };
        matches!(
            self.hooks.after_handshake(node, &self.topic).await,
            AfterHandshakeOutcome::Accept
        )
    }

    /// Supervise dialing one peer from a source.
    fn supervise(self: &Arc<Self>, peer: SpacePeer) {
        if peer.carrier == self.dialer.carrier_local() {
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
            if let Ok((mut stream, limits, proved)) = self.dialer.dial(peer, self.key).await {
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
                            let done = self.start_session(slot, proved, stream, limits);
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
    async fn run_door(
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

    /// Close every live session whose peer the gate no longer admits.
    pub(crate) fn rejudge(&self) {
        let Some(gate) = &self.gate else { return };
        let mut state = lock(&self.state);
        let fallen: Vec<PeerID> = state
            .slots
            .keys()
            .copied()
            .filter(|peer| !gate.stands(*peer))
            .collect();
        for peer in &fallen {
            if let Some(abort) = state.slots.remove(peer).and_then(|slot| slot.abort) {
                abort.abort();
            }
        }
        drop(state);
        if !fallen.is_empty() {
            self.status.closed_by_rejudge(fallen.len() as u64);
            self.changed.notify_waiters();
        }
    }

    async fn wait_until_free(&self, peer: PeerID) {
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

    pub(crate) fn status(&self) -> SyncStatus {
        self.status.snapshot()
    }

    pub(crate) fn status_handle(&self) -> Arc<Mutex<SyncStatus>> {
        self.status.handle()
    }

    pub(crate) fn ops_received(&self) -> u64 {
        self.status.ops_received()
    }

    pub(crate) async fn settle(&self) -> SyncRound {
        self.status.settle().await
    }

    /// Stop everything at once: no new sessions, every task aborted.
    pub(crate) fn abort(&self) {
        lock(&self.state).closed = true;
        lock(&self.tasks).abort_all();
    }

    /// Close every live session, give them [`CLOSE_GRACE`] to end, then
    /// abort what is left and wait until every task, and with them the
    /// store handles they captured, has gone.
    pub(crate) async fn leave_and_wait(&self) {
        let senders: Vec<LiveSender<E>> = {
            let mut state = lock(&self.state);
            state.closed = true;
            for (_, abort) in state.supervisors.drain() {
                abort.1.abort();
            }
            state
                .slots
                .values()
                .filter_map(|s| s.live.clone())
                .collect()
        };
        for live in &senders {
            let _ = tokio::time::timeout(CLOSE_GRACE, live.close()).await;
        }
        let _ = tokio::time::timeout(CLOSE_GRACE, async {
            loop {
                let notified = self.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if lock(&self.state).slots.is_empty() {
                    break;
                }
                notified.await;
            }
        })
        .await;
        let mut tasks = std::mem::take(&mut *lock(&self.tasks));
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        self.local.close().await;
    }
}

impl<E> LaneEntry for Lane<E>
where
    E: Extensions + Clone + Send + Sync + 'static,
{
    fn allows(self: Arc<Self>, peer: PeerID) -> BoxFuture<'static, bool> {
        Box::pin(async move { self.hooks_allow(peer).await })
    }

    fn gated(&self) -> bool {
        self.gate.is_some()
    }

    fn door(
        self: Arc<Self>,
        peer: PeerID,
        mut stream: BoxedStream,
    ) -> BoxFuture<'static, Option<BoxedStream>> {
        Box::pin(async move {
            let outcome = self.run_door(peer, &mut stream, false).await;
            (outcome == DoorOutcome::Admitted).then_some(stream)
        })
    }

    fn claim_inbound(&self, peer: PeerID) -> Option<u64> {
        self.claim(peer, false)
    }

    fn release(&self, peer: PeerID, slot: u64) {
        self.release_slot(peer, slot);
    }

    fn start(
        self: Arc<Self>,
        slot: u64,
        peer: PeerID,
        stream: BoxedStream,
        limits: StreamSyncLimits,
    ) -> oneshot::Receiver<Result<StreamSyncOutcome, StreamSyncError>> {
        self.start_session(slot, peer, stream, limits)
    }
}
