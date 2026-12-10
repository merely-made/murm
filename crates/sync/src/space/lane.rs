// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One joined lane: its live sessions, one per peer, the drain into the
//! owner's `accept`, and relay between sessions.
//!
//! A slot holds the session with one peer ([`slots`]); a supervisor dials
//! each peer a source brings up and runs the door on a gated lane
//! ([`dial`]).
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
use transport::{IngressContext, PeerID};

use super::gate::{DoorOutcome, SpaceGate, accept_door, backed_off, dial_door};
use super::hooks::{AfterHandshakeOutcome, DynSyncHooks};
use super::host::Dialer;
use super::local::LocalRunner;
use super::peers::{PeerEvent, PeerFeed, SpacePeer};
use super::status::StatusCell;
use super::{BoxedStream, SyncRound, SyncStatus};
use crate::live::LiveSender;
use crate::{StreamSyncError, StreamSyncLimits, StreamSyncOutcome};

mod dial;
mod slots;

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
        context: IngressContext,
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
    /// The carrier's context, once the session has started.
    context: Option<IngressContext>,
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

    /// Each peer with a running session, and that session's context.
    pub(crate) fn sessions(&self) -> Vec<(PeerID, IngressContext)> {
        lock(&self.state)
            .slots
            .iter()
            .filter_map(|(peer, slot)| slot.context.map(|context| (*peer, context)))
            .collect()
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
        context: IngressContext,
    ) -> oneshot::Receiver<Result<StreamSyncOutcome, StreamSyncError>> {
        self.start_session(slot, peer, stream, limits, context)
    }
}
