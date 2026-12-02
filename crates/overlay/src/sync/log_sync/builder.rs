// SPDX-License-Identifier: MIT OR Apache-2.0

use std::fmt::Debug;
use std::marker::PhantomData;

use p2panda_core::{AnyOperation, Extensions, Hash, LogId, SeqNum, Topic, VerifyingKey};
use p2panda_store::logs::LogStore;
use p2panda_store::topics::TopicStore;
use ractor::thread_local::{ThreadLocalActor, ThreadLocalActorSpawner};

use crate::gossip::Gossip;
use crate::iroh_endpoint::CarrierHandle;
use crate::sync::actors::SyncManager;
use crate::sync::hooks::{SyncHooks, SyncHooksList};
use crate::sync::log_sync::session::LogSyncSessionBuilder;
use crate::sync::log_sync::{LOG_SYNC_PROTOCOL_ID, LogSync, LogSyncError};

pub struct Builder<S, L, E>
where
    S: LogStore<AnyOperation, VerifyingKey, L, SeqNum, Hash>
        + TopicStore<Topic, VerifyingKey, L>
        + Clone
        + Send
        + 'static,
    L: LogId + Debug + Send + 'static,
    E: Extensions + Send + 'static,
{
    store: S,
    endpoint: CarrierHandle,
    gossip: Gossip,
    protocol_id: Vec<u8>,
    hooks: SyncHooksList<Topic>,
    _marker: PhantomData<(L, E)>,
}

impl<S, L, E> Builder<S, L, E>
where
    S: LogStore<AnyOperation, VerifyingKey, L, SeqNum, Hash>
        + TopicStore<Topic, VerifyingKey, L>
        + Clone
        + Send
        + 'static,
    L: LogId + Debug + Send + 'static,
    E: Extensions + Send + 'static,
{
    pub fn new(store: S, endpoint: CarrierHandle, gossip: Gossip) -> Self {
        Self {
            store,
            endpoint,
            gossip,
            protocol_id: LOG_SYNC_PROTOCOL_ID.to_vec(),
            hooks: SyncHooksList::new(),
            _marker: PhantomData,
        }
    }

    /// Name this instance's sync protocol id (ALPN).
    ///
    /// The endpoint keeps exactly one handler per protocol id, so every
    /// `LogSync` sharing an endpoint must name a distinct id: with the shared
    /// default, the last-spawned instance silently receives ALL inbound sync
    /// sessions and every other instance stops converging. Both peers must
    /// name the same id for the same lane, since the initiating side dials
    /// this id and the accepting side routes by it.
    pub fn protocol_id(mut self, protocol_id: impl AsRef<[u8]>) -> Self {
        self.protocol_id = protocol_id.as_ref().to_vec();
        self
    }

    /// Install hooks onto the sync manager.
    ///
    /// Sync hooks intercept the sync session establishment process.
    ///
    /// You can install multiple [`SyncHooks`] by calling this function multiple times. Order
    /// matters: hooks are invoked in the order they were installed onto the endpoint builder. Once
    /// a hook returns reject, further processing is aborted and other hooks won't be invoked.
    pub fn hooks(mut self, hook: impl SyncHooks<Handshake = Topic> + 'static + Clone) -> Self {
        self.hooks.push(hook);
        self
    }

    pub async fn spawn(self) -> Result<LogSync<S, L, E>, LogSyncError<E>> {
        let (actor_ref, actor_task) = {
            let thread_pool = ThreadLocalActorSpawner::new();

            let args = (
                self.protocol_id,
                LogSyncSessionBuilder::new(self.store),
                self.endpoint,
                self.gossip,
                self.hooks,
            );

            SyncManager::spawn(None, args, thread_pool).await?
        };

        Ok(LogSync::new(actor_ref, actor_task))
    }
}
