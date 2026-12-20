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

type Joining<S, H> = ([u8; 32], S, Topic, H, Option<Arc<dyn SpaceGate>>);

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

    pub fn publish(&self, operation: Operation<E>) -> Result<(), JoinError> {
        self.lane.publish(&operation);
        Ok(())
    }

    pub fn leave(self) {}

    pub async fn leave_and_wait(self) -> Result<(), JoinError> {
        self.lane.leave_and_wait().await;
        Ok(())
    }

    pub fn rejudge(&self) {
        self.lane.rejudge();
    }

    pub fn status_handle(&self) -> Arc<Mutex<SyncStatus>> {
        self.lane.status_handle()
    }

    pub fn sessions(&self) -> Vec<(PeerID, IngressContext)> {
        self.lane.sessions()
    }

    pub fn sync_status(&self) -> SyncStatus {
        self.lane.status()
    }

    pub fn ops_received(&self) -> u64 {
        self.lane.ops_received()
    }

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
