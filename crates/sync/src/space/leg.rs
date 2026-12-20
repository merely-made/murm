use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::sync::Semaphore;
use transport::security::NativeSecured;
use transport::{AcceptedSession, IngressContext, IrohStream, PeerID, Transport};

use super::BoxedStream;
use super::host::{Dialled, SpaceHostError};
use super::lane::{BoxFuture, LaneEntry};
use super::peers::SpacePeer;
use super::shared::SharedCarrier;
use crate::sync_lane::{Named, Opened, SyncLane, SyncLaneError, space_sync_alpn};

const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(30);

pub(super) struct Shared {
    pub(super) lane: SyncLane,
    pub(super) lanes: Mutex<std::collections::HashMap<[u8; 32], Weak<dyn LaneEntry>>>,
    pub(super) doors: Semaphore,
    pub(super) graph: OnceLock<[u8; 32]>,
}

pub(super) trait Leg: Send + Sync {
    fn proves(&self) -> PeerID;
    fn carrier_local(&self) -> PeerID;
    fn context(&self) -> IngressContext;
    fn holds_route(&self, peer: PeerID) -> Option<bool>;
    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<Dialled, SyncLaneError>>;
    fn claim(self: Arc<Self>) -> Result<(), SpaceHostError>;
    fn start(self: Arc<Self>);
}

type Closer = Option<(iroh::endpoint::Connection, Duration)>;

fn iroh_connection<S: 'static>(stream: &S) -> Option<iroh::endpoint::Connection> {
    (stream as &dyn std::any::Any)
        .downcast_ref::<IrohStream>()
        .map(|stream| stream.connection().clone())
}

type NameFn<C> =
    for<'a> fn(
        &'a Carried<C>,
        AcceptedSession<<C as Transport>::Stream>,
    )
        -> BoxFuture<'a, Result<(Named<<C as Transport>::Stream>, Closer), SyncLaneError>>;

type OpenFn<C> =
    for<'a> fn(
        &'a Carried<C>,
        SpacePeer,
        [u8; 32],
    ) -> BoxFuture<'a, Result<Opened<<C as Transport>::Stream>, SyncLaneError>>;

pub(super) struct Carried<C: Transport> {
    carrier: Arc<C>,
    key: Option<Ed25519Keypair>,
    local: PeerID,
    name: NameFn<C>,
    open: OpenFn<C>,
    shared: Arc<Shared>,
    sharing: Option<SharedCarrier<C>>,
    accept_loop: Mutex<Option<tokio::task::AbortHandle>>,
}

impl<C: Transport> Drop for Carried<C> {
    fn drop(&mut self) {
        if let Some(task) = self
            .accept_loop
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl<C: Transport + 'static> Carried<C> {
    pub(super) fn noise(carrier: Arc<C>, key: Ed25519Keypair, shared: Arc<Shared>) -> Self {
        let local = PeerID::from_public_key(key.public_key());
        Self {
            carrier,
            key: Some(key),
            local,
            name: |leg, accepted| {
                Box::pin(async move {
                    let key = leg.key.as_ref().expect("a Noise leg holds its key");
                    Ok((leg.shared.lane.name_noise(key, accepted).await?, None))
                })
            },
            open: |leg, peer, lane| {
                Box::pin(async move {
                    let key = leg.key.as_ref().expect("a Noise leg holds its key");
                    let graph = leg
                        .shared
                        .graph
                        .get()
                        .filter(|_| peer.key.is_some_and(|key| key != peer.carrier));
                    leg.shared
                        .lane
                        .open_space_noise(&*leg.carrier, peer.carrier, key, peer.key, graph, &lane)
                        .await
                })
            },
            shared,
            sharing: None,
            accept_loop: Mutex::new(None),
        }
    }

    pub(super) fn shared(
        sharing: SharedCarrier<C>,
        key: Ed25519Keypair,
        shared: Arc<Shared>,
    ) -> Self {
        let mut leg = Self::noise(Arc::clone(sharing.carrier()), key, shared);
        leg.sharing = Some(sharing);
        leg
    }

    pub(super) fn native(carrier: Arc<C>, shared: Arc<Shared>) -> Self
    where
        C::Stream: NativeSecured,
    {
        let local = carrier.local_peer_id();
        Self {
            carrier,
            key: None,
            local,
            name: |leg, accepted| {
                Box::pin(async move {
                    let wait = leg.shared.lane.setup_for(&accepted.ingress).timeout;
                    let closer = iroh_connection(&accepted.stream).map(|c| (c, wait));
                    Ok((leg.shared.lane.name_native(accepted).await?, closer))
                })
            },
            open: |leg, peer, lane| {
                Box::pin(async move {
                    let opened = leg
                        .shared
                        .lane
                        .open_space_native(&*leg.carrier, peer.carrier, &lane)
                        .await?;
                    if peer.key.is_some_and(|key| key != opened.2) {
                        return Err(SyncLaneError::Refused);
                    }
                    Ok(opened)
                })
            },
            shared,
            sharing: None,
            accept_loop: Mutex::new(None),
        }
    }
}

impl<C: Transport + 'static> Leg for Carried<C> {
    fn proves(&self) -> PeerID {
        self.local
    }

    fn carrier_local(&self) -> PeerID {
        self.carrier.local_peer_id()
    }

    fn context(&self) -> IngressContext {
        self.carrier.carrier_context()
    }

    fn holds_route(&self, peer: PeerID) -> Option<bool> {
        self.carrier.holds_route(peer)
    }

    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<Dialled, SyncLaneError>> {
        Box::pin(async move {
            let (stream, limits, proved, context) = (self.open)(self, peer, lane).await?;
            Ok((Box::new(stream) as BoxedStream, limits, proved, context))
        })
    }

    fn claim(self: Arc<Self>) -> Result<(), SpaceHostError> {
        let Some(sharing) = &self.sharing else {
            return Ok(());
        };
        let frame = *self.shared.graph.get().ok_or(SpaceHostError::NoGraphName)?;
        if sharing.register(frame, Arc::downgrade(&self)) {
            Ok(())
        } else {
            Err(SpaceHostError::GraphNameTaken)
        }
    }

    fn start(self: Arc<Self>) {
        if self.sharing.is_some() {
            return;
        }
        let weak = Arc::downgrade(&self);
        let carrier = Arc::clone(&self.carrier);
        let task = tokio::spawn(async move {
            let mut backoff = Duration::from_millis(100);
            loop {
                match carrier.accept(space_sync_alpn()).await {
                    Ok(accepted) => {
                        backoff = Duration::from_millis(100);
                        let Some(leg) = weak.upgrade() else { break };
                        tokio::spawn(inbound(leg, accepted));
                    },
                    Err(_) => {
                        if weak.strong_count() == 0 {
                            break;
                        }
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(ACCEPT_BACKOFF_MAX);
                    },
                }
            }
        });
        *self
            .accept_loop
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(task.abort_handle());
    }
}

pub(super) async fn inbound<C: Transport + 'static>(
    leg: Arc<Carried<C>>,
    accepted: AcceptedSession<C::Stream>,
) {
    let context = accepted.ingress;
    let Ok((named, closer)) = (leg.name)(&leg, accepted).await else {
        return;
    };
    let entry = leg
        .shared
        .lanes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&named.lane)
        .and_then(Weak::upgrade);
    let Some(entry) = entry else {
        let _ = named.refuse();
        return;
    };
    let peer = named.peer;
    if !matches!(
        named.within(Arc::clone(&entry).allows(peer)).await,
        Ok(true)
    ) {
        let _ = named.refuse();
        return;
    }
    let (slot, stream, limits) = if entry.gated() {
        let Ok(at_door) = leg.shared.doors.try_acquire() else {
            let _ = named.refuse();
            return;
        };
        let Ok((stream, limits)) = named.admit() else {
            return;
        };
        let admitted = Arc::clone(&entry).door(peer, Box::new(stream)).await;
        drop(at_door);
        let Some(stream) = admitted else {
            return;
        };
        let Some(slot) = entry.claim_inbound(peer) else {
            return;
        };
        (slot, stream, limits)
    } else {
        let Some(slot) = entry.claim_inbound(peer) else {
            let _ = named.refuse();
            return;
        };
        let Ok((stream, limits)) = named.admit() else {
            entry.release(peer, slot);
            return;
        };
        (slot, Box::new(stream) as BoxedStream, limits)
    };
    let done = entry.start(slot, peer, stream, limits, context);
    let _ = done.await;
    if let Some((connection, wait)) = closer {
        let _ = tokio::time::timeout(wait, connection.closed()).await;
    }
}
