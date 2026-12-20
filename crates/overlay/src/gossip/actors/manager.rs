use std::collections::{HashMap, HashSet};

use iroh_gossip::DeliveryScope as IrohDeliveryScope;
use iroh_gossip::Gossip as IrohGossip;
use p2panda_core::Topic;
use ractor::thread_local::{ThreadLocalActor, ThreadLocalActorSpawner};
use ractor::{ActorId, ActorProcessingErr, ActorRef, RpcReplyPort, SupervisionEvent};
use tokio::sync::{broadcast, mpsc, oneshot};
use tracing::{debug, trace, warn};

use crate::NodeId;
use crate::address_book::AddressBook;
use crate::gossip::GossipConfig;
use crate::gossip::actors::session::{GossipSession, ToGossipSession};
use crate::gossip::events::GossipEvent;
use crate::hash_protocol_id_with_network_id;
use crate::iroh_endpoint::CarrierHandle;
use crate::utils::{ShortFormat, from_verifying_key};

pub enum ToGossipManager {
    RegisterProtocol,

    Subscribe(
        Topic,
        Vec<NodeId>,
        #[allow(clippy::type_complexity)]
        RpcReplyPort<(mpsc::Sender<Vec<u8>>, broadcast::Sender<Vec<u8>>)>,
    ),

    Unsubscribe(Topic),

    JoinNodes(Topic, Vec<NodeId>),

    Joined {
        topic: Topic,
        nodes: Vec<NodeId>,
        session_id: ActorId,
    },

    NeighborUp {
        node_id: NodeId,
        session_id: ActorId,
    },

    NeighborDown {
        node_id: NodeId,
        session_id: ActorId,
    },

    ReceivedMessage {
        bytes: Vec<u8>,
        #[allow(unused)]
        delivered_from: NodeId,
        delivery_scope: IrohDeliveryScope,
        topic: Topic,
        #[allow(unused)]
        session_id: ActorId,
    },

    Events(RpcReplyPort<broadcast::Receiver<GossipEvent>>),

    EventsWithNeighbours(
        Topic,
        RpcReplyPort<(broadcast::Receiver<GossipEvent>, HashSet<NodeId>)>,
    ),

    Shutdown,
}

type GossipSenders = HashMap<Topic, (mpsc::Sender<Vec<u8>>, broadcast::Sender<Vec<u8>>)>;

#[derive(Default)]
pub struct Sessions {
    pub sessions_by_actor_id: HashMap<ActorId, Topic>,
    pub sessions_by_topic: HashMap<Topic, ActorRef<ToGossipSession>>,
    pub gossip_senders: GossipSenders,
    pub gossip_joined_senders: HashMap<ActorId, oneshot::Sender<()>>,
}

pub struct GossipManagerState {
    my_node_id: NodeId,
    address_book: AddressBook,
    endpoint: CarrierHandle,
    pool: ThreadLocalActorSpawner,
    gossip: Option<IrohGossip>,
    sessions: Sessions,
    neighbours: HashMap<Topic, HashSet<NodeId>>,
    events_tx: broadcast::Sender<GossipEvent>,
}

impl GossipManagerState {
    fn drop_topic_state(&mut self, actor_id: &ActorId, topic: &Topic) {
        self.sessions.sessions_by_actor_id.remove(actor_id);
        self.sessions.sessions_by_topic.remove(topic);
        self.sessions.gossip_senders.remove(topic);
        self.sessions.gossip_joined_senders.remove(actor_id);
        self.neighbours.remove(topic);
    }
}

#[derive(Default)]
pub struct GossipManager;

impl ThreadLocalActor for GossipManager {
    type State = GossipManagerState;

    type Msg = ToGossipManager;

    type Arguments = (GossipConfig, AddressBook, CarrierHandle);

    async fn pre_start(
        &self,
        myself: ActorRef<Self::Msg>,
        args: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        let (config, address_book, endpoint) = args;
        let my_node_id = endpoint.node_id();

        let mixed_alpn = hash_protocol_id_with_network_id(iroh_gossip::ALPN, endpoint.network_id());

        let gossip = IrohGossip::builder()
            .alpn(mixed_alpn)
            .max_message_size(config.max_message_size)
            .membership_config(config.membership)
            .broadcast_config(config.broadcast)
            .spawn(endpoint.endpoint());

        let sessions = Sessions::default();
        let neighbours = HashMap::new();
        let (events_tx, _) = broadcast::channel(64);

        let pool = ThreadLocalActorSpawner::new();

        myself.send_message(ToGossipManager::RegisterProtocol)?;

        Ok(GossipManagerState {
            my_node_id,
            address_book,
            endpoint,
            pool,
            gossip: Some(gossip),
            sessions,
            neighbours,
            events_tx,
        })
    }

    async fn handle(
        &self,
        myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            ToGossipManager::RegisterProtocol => {
                state.endpoint.accept(
                    iroh_gossip::ALPN,
                    state
                        .gossip
                        .as_ref()
                        .expect("gossip was initialised when actor started")
                        .clone(),
                );
            },
            ToGossipManager::Subscribe(topic, nodes, reply) => {
                let (to_gossip_tx, to_gossip_rx) = mpsc::channel(128);

                let (from_gossip_tx, _from_gossip_rx) = broadcast::channel(128);

                let (gossip_joined_tx, gossip_joined_rx) = oneshot::channel();

                let nodes = nodes
                    .iter()
                    .map(|key: &NodeId| from_verifying_key(*key))
                    .collect();

                let subscription = state
                    .gossip
                    .as_ref()
                    .expect("gossip was initialised when actor started")
                    .subscribe(topic.into(), nodes)
                    .await?;

                let (gossip_session_actor, _) = GossipSession::spawn_linked(
                    None,
                    (
                        state.my_node_id,
                        state.address_book.clone(),
                        topic,
                        subscription,
                        to_gossip_rx,
                        gossip_joined_rx,
                        myself.clone(),
                        state.pool.clone(),
                    ),
                    myself.clone().into(),
                    state.pool.clone(),
                )
                .await?;

                let gossip_session_actor_id = gossip_session_actor.get_id();
                state
                    .sessions
                    .sessions_by_actor_id
                    .insert(gossip_session_actor_id, topic);

                state
                    .sessions
                    .sessions_by_topic
                    .insert(topic, gossip_session_actor);

                state
                    .sessions
                    .gossip_joined_senders
                    .insert(gossip_session_actor_id, gossip_joined_tx);

                state
                    .sessions
                    .gossip_senders
                    .insert(topic, (to_gossip_tx.clone(), from_gossip_tx.clone()));

                state
                    .address_book
                    .add_topic(state.my_node_id, topic)
                    .await?;

                let _ = reply.send((to_gossip_tx, from_gossip_tx));
            },
            ToGossipManager::Unsubscribe(topic) => {
                trace!(
                    node_id = state.my_node_id.fmt_short(),
                    topic = topic.fmt_short(),
                    "unsubscribe from gossip topic"
                );

                if let Some(actor) = state.sessions.sessions_by_topic.get(&topic) {
                    let actor_id = actor.get_id();

                    actor.stop(Some("received unsubscribe request".to_string()));

                    state.drop_topic_state(&actor_id, &topic);
                }

                state
                    .address_book
                    .remove_topic(state.my_node_id, topic)
                    .await?;

                let _ = state.events_tx.send(GossipEvent::Left { topic });
            },
            ToGossipManager::JoinNodes(topic, nodes) => {
                let nodes: Vec<iroh::EndpointId> = nodes
                    .iter()
                    .map(|key: &NodeId| from_verifying_key(*key))
                    .collect();

                if let Some(session) = state.sessions.sessions_by_topic.get(&topic) {
                    let _ = session.cast(ToGossipSession::JoinNodes(nodes.clone()));
                }
            },
            ToGossipManager::ReceivedMessage { bytes, topic, .. } => {
                if let Some((_, from_gossip_tx)) = state.sessions.gossip_senders.get(&topic) {
                    if from_gossip_tx.receiver_count() > 0 && from_gossip_tx.send(bytes).is_err() {
                        warn!(topic = %topic.fmt_short(), "failed to forward gossip message to subscribers");
                    }
                }
            },
            ToGossipManager::Joined {
                topic,
                nodes,
                session_id,
            } => {
                debug!(topic = %topic.fmt_short(), nodes = %nodes.fmt_short(), "joined topic");

                if let Some(gossip_joined_tx) =
                    state.sessions.gossip_joined_senders.remove(&session_id)
                    && gossip_joined_tx.send(()).is_err()
                {
                    warn!("oneshot gossip joined receiver dropped")
                }

                let nodes = HashSet::from_iter(nodes);
                state.neighbours.insert(topic, nodes.clone());

                let _ = state.events_tx.send(GossipEvent::Joined { topic, nodes });
            },
            ToGossipManager::NeighborUp {
                node_id,
                session_id,
            } => {
                let Some(topic) = state.sessions.sessions_by_actor_id.get(&session_id) else {
                    return Ok(());
                };

                let Some(neighbors) = state.neighbours.get_mut(topic) else {
                    return Ok(());
                };

                let _ = state.events_tx.send(GossipEvent::NeighbourUp {
                    topic: *topic,
                    node: node_id,
                });

                neighbors.insert(node_id);
            },
            ToGossipManager::NeighborDown {
                node_id,
                session_id,
            } => {
                let Some(topic) = state.sessions.sessions_by_actor_id.get(&session_id) else {
                    return Ok(());
                };

                let Some(neighbors) = state.neighbours.get_mut(topic) else {
                    return Ok(());
                };

                let _ = state.events_tx.send(GossipEvent::NeighbourDown {
                    topic: *topic,
                    node: node_id,
                });

                neighbors.remove(&node_id);
            },
            ToGossipManager::Events(reply) => {
                let _ = reply.send(state.events_tx.subscribe());
            },
            ToGossipManager::EventsWithNeighbours(topic, reply) => {
                let events = state.events_tx.subscribe();
                let neighbours = state.neighbours.get(&topic).cloned().unwrap_or_default();
                let _ = reply.send((events, neighbours));
            },
            ToGossipManager::Shutdown => {
                if let Some(gossip) = state.gossip.take()
                    && let Err(err) = gossip.shutdown().await
                {
                    warn!("failed to gracefully shut down iroh gossip: {err:?}");
                }
            },
        }

        Ok(())
    }

    async fn handle_supervisor_evt(
        &self,
        _myself: ActorRef<Self::Msg>,
        message: SupervisionEvent,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            SupervisionEvent::ActorStarted(actor) => {
                let actor_id = actor.get_id();
                if let Some(topic) = state.sessions.sessions_by_actor_id.get(&actor_id) {
                    debug!(
                        %actor_id,
                        topic = topic.fmt_short(),
                        "received ready from gossip session",
                    );
                }
            },
            SupervisionEvent::ActorFailed(actor, panic_msg) => {

                let actor_id = actor.get_id();
                if let Some(topic) = state.sessions.sessions_by_actor_id.remove(&actor_id) {
                    warn!(
                        %actor_id,
                        topic = topic.fmt_short(),
                        "gossip session failed: {panic_msg:#?}",
                    );

                    state.drop_topic_state(&actor_id, &topic);
                }
            },
            _ => (),
        }

        Ok(())
    }
}
