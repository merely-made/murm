// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Joining a space, on any carrier (murm_under_p2mere B4).
//!
//! A domain supplies three things: a store, a topic and an `accept` closure
//! that verifies and stores a received operation. [`JoinedSpace::join`]
//! adds the carrier's [`SpaceHost`] and a [`PeerSource`], and keeps a live
//! [`StreamSync`] session with every peer the source names or that dials
//! in. Operations one peer sends are relayed to the others.
//!
//! ## Type shape
//!
//! Generic over the extensions `E` only. The store and log-id types are
//! erased at construction, so a holder names `JoinedSpace<GroupKeyExt>`. A
//! store that serves every log id cannot fix `L`, so a call site pins it:
//! `JoinedSpace::join::<_, u64, _, _>(…)`.
//!
//! ## Lifetime
//!
//! Dropping a `JoinedSpace` aborts its sessions, dialers and drain at once.
//! [`leave_and_wait`](JoinedSpace::leave_and_wait) closes the sessions first
//! and returns once every task, and the store handles they hold, has gone.

use std::fmt::Debug;
use std::future::Future;
use std::sync::{Arc, Mutex};

use p2panda_core::{AnyOperation, Extensions, Hash, LogId, Operation, SeqNum, Topic, VerifyingKey};
use p2panda_store::logs::LogStore;
use p2panda_store::topics::TopicStore;
use tokio::sync::{mpsc, oneshot};
use transport::{IngressContext, PeerID};

use crate::space::{Arrival, LaneEntry, MakeSession, SessionRunner};
use crate::space::{Lane, LaneConfig, PeerSource, SpaceHost, SyncHooks, SyncHooksList, lane_key};
use crate::space::{SpaceGate, SyncRound, SyncStatus, gated_lane_key};
use crate::{JoinError, StreamSession, StreamSync};

/// What a join is made of: the lane key, the store, the topic, the hooks
/// and the gate, if any.
type Joining<S, H> = ([u8; 32], S, Topic, H, Option<Arc<dyn SpaceGate>>);

/// A joined space: live sessions with its peers, and the drain into the
/// owner's `accept`.
pub struct JoinedSpace<E>
where
    E: Extensions + Clone + Send + Sync + 'static,
{
    lane: Arc<Lane<E>>,
}

impl<E> JoinedSpace<E>
where
    E: Extensions + Clone + Send + Sync + 'static,
{
    /// Join `topic` on `host`, syncing `store` with the peers `peers` names
    /// and any that dial in, and draining received operations into `accept`.
    ///
    /// `accept` returns whether the operation counted (verified and new); a
    /// synchronous consumer hands back [`std::future::ready`]. Counted
    /// operations are relayed to the other peers.
    ///
    /// `lane` names the space on the wire: the dialer sends BLAKE3 of it
    /// inside the secured session, and the host serves the lane joined under
    /// that key. Both peers must derive the same lane id. Scope it to the
    /// lane kind and the space, `gemot/constitution/v1/<moot-hex>`; one host
    /// holds one space per lane id.
    ///
    /// # Errors
    /// [`JoinError::Spawn`] when a space is already joined on `lane` on this
    /// host; the source's error when it cannot start a feed.
    pub async fn join<S, L, A, Fut>(
        host: &SpaceHost,
        peers: &impl PeerSource,
        lane: impl AsRef<[u8]>,
        store: S,
        topic: impl Into<Topic>,
        accept: A,
    ) -> Result<Self, JoinError>
    where
        S: LogStore<AnyOperation, VerifyingKey, L, SeqNum, Hash>
            + TopicStore<Topic, VerifyingKey, L>
            + Clone
            + Send
            + Sync
            + 'static,
        L: LogId + Debug + Send + Sync + 'static,
        A: FnMut(Operation<E>) -> Fut + Send + 'static,
        Fut: Future<Output = bool> + Send,
    {
        Self::join_with_hooks::<S, L, A, Fut, _>(
            host,
            peers,
            lane,
            store,
            topic,
            accept,
            SyncHooksList::<Topic>::new(),
        )
        .await
    }

    /// Join with peer and topic authorization hooks. They run on every
    /// authenticated peer, inbound and outbound, before a session carries any
    /// operation.
    ///
    /// # Errors
    /// As [`join`](Self::join).
    pub async fn join_with_hooks<S, L, A, Fut, H>(
        host: &SpaceHost,
        peers: &impl PeerSource,
        lane: impl AsRef<[u8]>,
        store: S,
        topic: impl Into<Topic>,
        accept: A,
        hooks: H,
    ) -> Result<Self, JoinError>
    where
        S: LogStore<AnyOperation, VerifyingKey, L, SeqNum, Hash>
            + TopicStore<Topic, VerifyingKey, L>
            + Clone
            + Send
            + Sync
            + 'static,
        L: LogId + Debug + Send + Sync + 'static,
        A: FnMut(Operation<E>) -> Fut + Send + 'static,
        Fut: Future<Output = bool> + Send,
        H: SyncHooks<Handshake = Topic> + Clone + 'static,
    {
        let key = lane_key(lane.as_ref());
        let joining = (key, store, topic.into(), hooks, None);
        Self::join_on(host, peers, joining, accept).await
    }

    /// Join with a gate (D64): this end's documents, its directory and its
    /// rule. Each session runs the door on its own stream after the
    /// transport proves the peer and `hooks` pass, and before it carries
    /// any operation; a peer not admitted gets no session.
    ///
    /// The space is named on the wire by a key derived from `lane` apart
    /// from the ungated one, so pass the same lane id as for
    /// [`join`](Self::join): a gated end and an ungated end never meet.
    ///
    /// # Errors
    /// As [`join`](Self::join).
    #[allow(clippy::too_many_arguments)]
    pub async fn join_gated<S, L, A, Fut, H>(
        host: &SpaceHost,
        peers: &impl PeerSource,
        lane: impl AsRef<[u8]>,
        store: S,
        topic: impl Into<Topic>,
        accept: A,
        hooks: H,
        gate: Arc<dyn SpaceGate>,
    ) -> Result<Self, JoinError>
    where
        S: LogStore<AnyOperation, VerifyingKey, L, SeqNum, Hash>
            + TopicStore<Topic, VerifyingKey, L>
            + Clone
            + Send
            + Sync
            + 'static,
        L: LogId + Debug + Send + Sync + 'static,
        A: FnMut(Operation<E>) -> Fut + Send + 'static,
        Fut: Future<Output = bool> + Send,
        H: SyncHooks<Handshake = Topic> + Clone + 'static,
    {
        let key = gated_lane_key(lane.as_ref());
        let joining = (key, store, topic.into(), hooks, Some(gate));
        Self::join_on(host, peers, joining, accept).await
    }

    async fn join_on<S, L, A, Fut, H>(
        host: &SpaceHost,
        peers: &impl PeerSource,
        (key, store, topic, hooks, gate): Joining<S, H>,
        accept: A,
    ) -> Result<Self, JoinError>
    where
        S: LogStore<AnyOperation, VerifyingKey, L, SeqNum, Hash>
            + TopicStore<Topic, VerifyingKey, L>
            + Clone
            + Send
            + Sync
            + 'static,
        L: LogId + Debug + Send + Sync + 'static,
        A: FnMut(Operation<E>) -> Fut + Send + 'static,
        Fut: Future<Output = bool> + Send,
        H: SyncHooks<Handshake = Topic> + Clone + 'static,
    {
        let (arrivals_tx, arrivals) = mpsc::unbounded_channel::<Arrival<E>>();
        let make: MakeSession<E> = Box::new(move |origin: PeerID| {
            let arrivals = arrivals_tx.clone();
            let forward = move |operation: Operation<E>| {
                let arrivals = arrivals.clone();
                async move {
                    let (verdict, counted) = oneshot::channel();
                    let arrival = Arrival {
                        operation,
                        origin,
                        verdict,
                    };
                    if arrivals.send(arrival).is_err() {
                        return false;
                    }
                    counted.await.unwrap_or(false)
                }
            };
            let (session, live) =
                StreamSync::<S, L, E, _>::new(topic, store.clone(), forward).live();
            let runner: SessionRunner =
                Box::new(move |stream, limits| Box::pin(session.run(stream, limits)));
            (runner, live)
        });
        let dialer = host.dialer();
        let lane = Lane::new(LaneConfig {
            key,
            topic,
            hooks: Box::new(hooks),
            make,
            dialer: Arc::clone(&dialer),
            gate,
        });
        let entry: Arc<dyn LaneEntry> = lane.clone();
        dialer.register(lane.key(), Arc::downgrade(&entry))?;
        lane.drain(arrivals, accept);
        let feed = match peers.feed(topic).await {
            Ok(feed) => feed,
            Err(error) => {
                lane.abort();
                return Err(error);
            },
        };
        lane.follow(feed);
        Ok(Self { lane })
    }

    /// Push a newly authored operation to every live session, so connected
    /// peers receive it without waiting for a catch-up.
    ///
    /// # Errors
    /// None today; kept so a caller handles a closed space when one exists.
    pub fn publish(&self, operation: Operation<E>) -> Result<(), JoinError> {
        self.lane.publish(&operation);
        Ok(())
    }

    /// Leave the space: abort every session at once. Exactly what dropping
    /// does, named so a deliberate leave reads as one.
    pub fn leave(self) {}

    /// Leave and wait until every task has released its store handle:
    /// sessions are asked to close first, then aborted.
    ///
    /// Resident processes use this before reopening a single-writer backend.
    ///
    /// # Errors
    /// None today; kept for callers that already handle a failed shutdown.
    pub async fn leave_and_wait(self) -> Result<(), JoinError> {
        self.lane.leave_and_wait().await;
        Ok(())
    }

    /// Judge every live session again and close each whose peer the gate
    /// no longer admits (D67). Call it after feeding the gate a newer
    /// document. The lane already does after each door it runs. Nothing
    /// for an ungated space.
    pub fn rejudge(&self) {
        self.lane.rejudge();
    }

    /// A shared handle on this space's counters, for a host watching several
    /// spaces from a task that cannot borrow them.
    pub fn status_handle(&self) -> Arc<Mutex<SyncStatus>> {
        self.lane.status_handle()
    }

    /// Each peer this space holds a live session with, beside that session's
    /// context: its carrier's kind and facts, as the accepted session's
    /// ingress or the dialled session's outbound context gave them. On a
    /// host of several carriers it says which carrier each session runs on.
    pub fn sessions(&self) -> Vec<(PeerID, IngressContext)> {
        self.lane.sessions()
    }

    /// A snapshot of this space's sync activity.
    pub fn sync_status(&self) -> SyncStatus {
        self.lane.status()
    }

    /// The running count of operations `accept` counted.
    pub fn ops_received(&self) -> u64 {
        self.lane.ops_received()
    }

    /// Watch until arrivals go quiet and report what landed. Sessions sync
    /// continuously; this forces nothing.
    pub async fn resync(&self) -> SyncRound {
        self.lane.settle().await
    }
}

impl<E> Drop for JoinedSpace<E>
where
    E: Extensions + Clone + Send + Sync + 'static,
{
    fn drop(&mut self) {
        self.lane.abort();
    }
}
