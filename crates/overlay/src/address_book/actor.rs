use std::collections::HashSet;
use std::time::Duration;

use p2panda_core::Topic;
use p2panda_store::address_book::{AddressBookStore, NodeInfo as _};
use ractor::thread_local::ThreadLocalActor;
use ractor::{ActorProcessingErr, ActorRef, RpcReplyPort};
use tracing::debug;

use crate::NodeId;
use crate::address_book::report::ConnectionOutcome;
use crate::address_book::store::{AddressBookStoreHandle, StoreError};
use crate::address_book::watchers::{WatchedNodeInfo, WatchedNodeTopics, WatchedTopic};
use crate::addrs::{NodeInfo, NodeInfoError, NodeTransportInfo, TransportInfo};
use crate::utils::ShortFormat;
use crate::watchers::{UpdatesOnly, WatcherReceiver, WatcherSet};

pub enum ToAddressBookActor {
    NodeInfo(NodeId, RpcReplyPort<Option<NodeInfo>>),

    NodeInfosByTopics(Vec<Topic>, RpcReplyPort<Vec<NodeInfo>>),

    InsertNodeInfo(NodeInfo, RpcReplyPort<Result<bool, NodeInfoError>>),

    InsertTransportInfo(
        NodeId,
        TransportInfo,
        RpcReplyPort<Result<bool, NodeInfoError>>,
    ),

    SetTopics(NodeId, HashSet<Topic>),

    AddTopic(NodeId, Topic),

    RemoveTopic(NodeId, Topic),

    RemoveNodeInfo(NodeId, RpcReplyPort<bool>),

    RemoveOlderThan(Duration, RpcReplyPort<usize>),

    WatchNodeInfo(
        NodeId,
        UpdatesOnly,
        RpcReplyPort<WatcherReceiver<Option<NodeInfo>>>,
    ),

    WatchTopic(
        Topic,
        UpdatesOnly,
        RpcReplyPort<WatcherReceiver<HashSet<NodeId>>>,
    ),

    WatchNodeTopics(
        NodeId,
        UpdatesOnly,
        RpcReplyPort<WatcherReceiver<HashSet<Topic>>>,
    ),

    Report(NodeId, ConnectionOutcome),

    Store(RpcReplyPort<AddressBookStoreHandle>),
}

pub struct AddressBookState {
    store: AddressBookStoreHandle,
    node_watchers: WatcherSet<NodeId, WatchedNodeInfo>,
    topic_watchers: WatcherSet<Topic, WatchedTopic>,
    node_topics_watchers: WatcherSet<NodeId, WatchedNodeTopics>,
}

impl AddressBookState {
    async fn node_infos_by_topics(&self, topics: Vec<Topic>) -> Result<Vec<NodeInfo>, StoreError> {
        let result = self.store.node_infos_by_topics(&topics).await?;
        Ok(result)
    }

    async fn topics_for_node(&self, node_id: &NodeId) -> Result<HashSet<Topic>, StoreError> {
        let topics =
            AddressBookStore::<NodeId, NodeInfo>::node_topics(&self.store, node_id).await?;
        Ok(topics)
    }

    async fn set_topics_tx(
        &self,
        node_id: NodeId,
        topics: HashSet<Topic>,
    ) -> Result<(), StoreError> {
        AddressBookStore::<NodeId, NodeInfo>::set_topics_tx(&self.store, node_id, topics.clone())
            .await?;

        for topic in &topics {
            let node_ids = self
                .node_infos_by_topics(vec![*topic])
                .await?
                .into_iter()
                .map(|info| info.id());
            self.topic_watchers
                .update(topic, HashSet::from_iter(node_ids));
        }

        let topics = self.topics_for_node(&node_id).await?;
        self.node_topics_watchers.update(&node_id, topics);

        Ok(())
    }

    async fn refresh_topics_of(&self, node_id: &NodeId) -> Result<(), StoreError> {
        for topic in self.topics_for_node(node_id).await? {
            let node_ids = self
                .node_infos_by_topics(vec![topic])
                .await?
                .into_iter()
                .map(|info| info.id());
            self.topic_watchers
                .update(&topic, HashSet::from_iter(node_ids));
        }
        Ok(())
    }
}

pub type AddressBookActorArgs = (AddressBookStoreHandle,);

#[derive(Default)]
pub struct AddressBookActor;

impl ThreadLocalActor for AddressBookActor {
    type State = AddressBookState;

    type Msg = ToAddressBookActor;

    type Arguments = AddressBookActorArgs;

    async fn pre_start(
        &self,
        _myself: ActorRef<Self::Msg>,
        args: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        let (store,) = args;
        Ok(AddressBookState {
            store,
            node_watchers: WatcherSet::new(),
            topic_watchers: WatcherSet::new(),
            node_topics_watchers: WatcherSet::new(),
        })
    }

    async fn handle(
        &self,
        _myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            ToAddressBookActor::InsertNodeInfo(node_info, reply) => {
                if let Err(err) = node_info.verify() {
                    let _ = reply.send(Err(err));
                    return Ok(());
                }

                let result = state.store.insert_node_info_tx(node_info.clone()).await?;

                state
                    .node_watchers
                    .update(&node_info.node_id, Some(node_info.clone()));
                state.refresh_topics_of(&node_info.node_id).await?;

                let _ = reply.send(Ok(result));
            },
            ToAddressBookActor::InsertTransportInfo(node_id, transport_info, reply) => {
                if let Err(err) = transport_info.verify(&node_id) {
                    let _ = reply.send(Err(err));
                    return Ok(());
                }

                let mut node_info = match state.store.node_info(&node_id).await? {
                    Some(current) => current,
                    None => NodeInfo::new(node_id),
                };

                match node_info.update_transports(transport_info) {
                    Ok(is_newer) => {
                        state.store.insert_node_info_tx(node_info.clone()).await?;

                        let _ = reply.send(Ok(is_newer));
                    },
                    Err(err) => {
                        let _ = reply.send(Err(err));
                    },
                }

                state
                    .node_watchers
                    .update(&node_info.node_id, Some(node_info.clone()));
                state.refresh_topics_of(&node_info.node_id).await?;
            },
            ToAddressBookActor::WatchNodeInfo(node_id, updates_only, reply) => {
                let node_info = state.store.node_info(&node_id).await?;
                let rx = state.node_watchers.subscribe(
                    node_id,
                    updates_only,
                    WatchedNodeInfo::from_node_info(node_info),
                );
                let _ = reply.send(rx);
            },
            ToAddressBookActor::WatchTopic(topic, updates_only, reply) => {
                let node_ids: HashSet<NodeId> = state
                    .node_infos_by_topics(vec![topic])
                    .await?
                    .iter()
                    .map(|info| info.id())
                    .collect();

                let rx = state.topic_watchers.subscribe(
                    topic,
                    updates_only,
                    WatchedTopic::from_node_ids(topic, node_ids),
                );
                let _ = reply.send(rx);
            },
            ToAddressBookActor::WatchNodeTopics(node_id, updates_only, reply) => {
                let topics = state.topics_for_node(&node_id).await?;
                let rx = state.node_topics_watchers.subscribe(
                    node_id,
                    updates_only,
                    WatchedNodeTopics::from_topics(node_id, topics),
                );
                let _ = reply.send(rx);
            },
            ToAddressBookActor::Report(remote_node_id, outcome) => {
                let Some(mut node_info) =
                    AddressBookStore::<NodeId, NodeInfo>::node_info(&state.store, &remote_node_id)
                        .await?
                else {
                    return Ok(());
                };

                let before = node_info.is_stale();

                match outcome {
                    ConnectionOutcome::Successful => {
                        node_info.metrics.report_successful_connection();
                    },
                    ConnectionOutcome::Failed => {
                        node_info.metrics.report_failed_connection();
                    },
                }

                let after = node_info.is_stale();

                match (before, after) {
                    (true, false) => {
                        debug!(
                            remote_node_id = %remote_node_id.fmt_short(),
                            "mark node as active after being stale"
                        );
                    },
                    (false, true) => {
                        debug!(remote_node_id = %remote_node_id.fmt_short(), "mark node as stale");
                    },
                    _ => (),
                }

                state.store.insert_node_info_tx(node_info).await?;
            },
            ToAddressBookActor::NodeInfo(node_id, reply) => {
                let result = state.store.node_info(&node_id).await?;
                let _ = reply.send(result);
            },
            ToAddressBookActor::NodeInfosByTopics(topics, reply) => {
                let result = state.node_infos_by_topics(topics).await?;
                let _ = reply.send(result);
            },
            ToAddressBookActor::SetTopics(node_id, topics) => {
                state.set_topics_tx(node_id, topics).await?;
            },
            ToAddressBookActor::AddTopic(node_id, topic) => {
                let mut topics =
                    AddressBookStore::<NodeId, NodeInfo>::node_topics(&state.store, &node_id)
                        .await?;
                if topics.insert(topic) {
                    state.set_topics_tx(node_id, topics).await?;
                }
            },
            ToAddressBookActor::RemoveTopic(node_id, topic) => {
                let mut topics =
                    AddressBookStore::<NodeId, NodeInfo>::node_topics(&state.store, &node_id)
                        .await?;
                if topics.remove(&topic) {
                    state.set_topics_tx(node_id, topics).await?;
                }
            },
            ToAddressBookActor::RemoveNodeInfo(node_id, reply) => {
                let result = AddressBookStore::<NodeId, NodeInfo>::remove_node_info_tx(
                    &state.store,
                    &node_id,
                )
                .await?;
                let _ = reply.send(result);
            },
            ToAddressBookActor::RemoveOlderThan(duration, reply) => {
                let result = AddressBookStore::<NodeId, NodeInfo>::remove_older_than_tx(
                    &state.store,
                    duration,
                )
                .await?;
                let _ = reply.send(result);
            },
            ToAddressBookActor::Store(reply) => {
                let _ = reply.send(state.store.clone());
            },
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use p2panda_core::SigningKey;
    use p2panda_store::SqliteStore;

    use crate::address_book::AddressBookStoreHandle;
    use p2panda_store::address_book::NodeInfo as _;
    use ractor::call;
    use ractor::thread_local::{ThreadLocalActor, ThreadLocalActorSpawner};

    use crate::addrs::{
        NodeInfo, NodeMetrics, NodeTransportInfo, TransportAddress, UnsignedTransportInfo,
    };
    use crate::test_utils::test_args;

    use super::{AddressBookActor, ToAddressBookActor};

    #[tokio::test]
    async fn insert_node_and_transport_info() {
        let args = test_args();
        let store = AddressBookStoreHandle::with_transactions(SqliteStore::temporary().await);

        let spawner = ThreadLocalActorSpawner::new();

        let (actor, _handle) = AddressBookActor::spawn(None, (store,), spawner)
            .await
            .unwrap();

        let node_info = NodeInfo::new(args.verifying_key.clone());
        let result = call!(actor, ToAddressBookActor::InsertNodeInfo, node_info).unwrap();
        assert!(result.is_ok());
        assert!(result.unwrap());

        let mut node_info = NodeInfo::new(args.verifying_key.clone());
        node_info.bootstrap = true;
        let result = call!(actor, ToAddressBookActor::InsertNodeInfo, node_info).unwrap();
        assert!(result.is_ok());
        assert!(!result.unwrap());

        let result = call!(
            actor,
            ToAddressBookActor::NodeInfo,
            args.verifying_key.clone()
        )
        .unwrap()
        .expect("node info exists in store");
        assert!(result.bootstrap);
        assert!(result.transports().is_none());

        let node_info = {
            NodeInfo {
                node_id: args.verifying_key.clone(),
                bootstrap: false,
                transports: Some({
                    let mut unsigned = UnsignedTransportInfo::new();
                    unsigned.add_addr(TransportAddress::from_iroh(
                        args.verifying_key.clone(),
                        Some("https://my.relay.net".parse().unwrap()),
                        [],
                    ));
                    let mut transport_info = unsigned.sign(&args.signing_key.clone()).unwrap();
                    transport_info.timestamp = 1234.into();
                    transport_info.into()
                }),
                metrics: NodeMetrics::default(),
            }
        };
        assert!(node_info.verify().is_err());
        let result = call!(actor, ToAddressBookActor::InsertNodeInfo, node_info).unwrap();
        assert!(result.is_err());

        let mut node_info = NodeInfo::new(args.verifying_key.clone());
        node_info.bootstrap = true;
        let result = call!(actor, ToAddressBookActor::InsertNodeInfo, node_info).unwrap();
        assert!(result.is_ok());

        let transport_info = {
            let mut unsigned = UnsignedTransportInfo::new();
            unsigned.add_addr(TransportAddress::from_iroh(
                args.verifying_key.clone(),
                Some("https://my.relay.net".parse().unwrap()),
                [],
            ));
            unsigned.sign(&args.signing_key).unwrap()
        };
        let result = call!(
            actor,
            ToAddressBookActor::InsertTransportInfo,
            args.verifying_key.clone(),
            transport_info.into()
        )
        .unwrap();
        assert!(result.is_ok());

        let result = call!(
            actor,
            ToAddressBookActor::NodeInfo,
            args.verifying_key.clone()
        )
        .unwrap()
        .expect("node info exists in store");
        assert!(result.bootstrap);

        assert!(result.transports().is_some());

        let transport_info = {
            let mut unsigned = UnsignedTransportInfo::new();
            unsigned.add_addr(TransportAddress::from_iroh(
                args.verifying_key.clone(),
                Some("https://my.relay.net".parse().unwrap()),
                [],
            ));
            let mut transport_info = unsigned.sign(&args.signing_key.clone()).unwrap();
            transport_info.timestamp = 1234.into();
            transport_info
        };
        assert!(transport_info.verify(&args.verifying_key).is_err());
        let result = call!(
            actor,
            ToAddressBookActor::InsertTransportInfo,
            args.verifying_key.clone(),
            transport_info.into()
        )
        .unwrap();
        assert!(result.is_err());

        let signing_key = SigningKey::generate();
        let verifying_key = signing_key.verifying_key();
        let transport_info = {
            let mut unsigned = UnsignedTransportInfo::new();
            unsigned.add_addr(TransportAddress::from_iroh(
                verifying_key,
                Some("https://my.relay.net".parse().unwrap()),
                [],
            ));
            unsigned.sign(&signing_key).unwrap()
        };
        let result = call!(
            actor,
            ToAddressBookActor::InsertTransportInfo,
            verifying_key,
            transport_info.into()
        )
        .unwrap();
        assert!(result.is_ok());

        let result = call!(actor, ToAddressBookActor::NodeInfo, verifying_key)
            .unwrap()
            .expect("node info exists in store");
        assert!(!result.bootstrap);
        assert!(result.transports().is_some());
    }
}
