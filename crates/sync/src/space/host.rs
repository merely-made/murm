use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use identity::Ed25519Keypair;
use tokio::sync::Semaphore;
use transport::security::{NativeSecured, SetupLimits};
use transport::{IngressContext, PeerID, Transport, TransportError};

use super::BoxedStream;
use super::lane::{BoxFuture, LaneEntry};
use super::leg::{Carried, Leg, Shared};
use super::peers::SpacePeer;
use super::preference::CarrierPreference;
use super::shared::{SharedCarrier, graph_frame};
use crate::sync_lane::{SyncLane, SyncLaneError, space_sync_alpn};
use crate::{JoinError, StreamSyncLimits, StreamSyncOverrides};

const MAX_PENDING: usize = 16;

const MAX_AT_DOOR: usize = 16;

pub(crate) type Dialled = (BoxedStream, StreamSyncLimits, PeerID, IngressContext);

pub(crate) trait Dialer: Send + Sync {
    fn local(&self) -> PeerID;
    fn is_local(&self, carrier: PeerID) -> bool;
    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<Dialled, SyncLaneError>>;
    fn register(&self, key: [u8; 32], lane: Weak<dyn LaneEntry>) -> Result<(), JoinError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SpaceHostError {
    #[error("a space host needs a carrier")]
    NoCarrier,
    #[error("the host's carriers prove two keys")]
    KeysDiffer { first: [u8; 32], other: [u8; 32] },
    #[error("a host on a shared carrier needs its graph's name")]
    NoGraphName,
    #[error("another host holds this graph's name on the shared carrier")]
    GraphNameTaken,
}

struct Host {
    legs: Vec<Arc<dyn Leg>>,
    shared: Arc<Shared>,
    preference: Mutex<CarrierPreference>,
    local: PeerID,
}

#[derive(Clone)]
pub struct SpaceHost {
    host: Arc<Host>,
}

impl std::fmt::Debug for SpaceHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpaceHost")
            .field("local", &self.host.local)
            .field("carriers", &self.host.legs.len())
            .finish_non_exhaustive()
    }
}

impl SpaceHost {
    pub fn noise<C>(carrier: Arc<C>, key: Ed25519Keypair) -> Self
    where
        C: Transport + 'static,
    {
        Self::builder()
            .noise(carrier, key)
            .build()
            .expect("one carrier proves one key")
    }

    pub fn native<C>(carrier: Arc<C>) -> Self
    where
        C: Transport + 'static,
        C::Stream: NativeSecured,
    {
        Self::builder()
            .native(carrier)
            .build()
            .expect("one carrier proves one key")
    }

    pub fn builder() -> SpaceHostBuilder {
        Self::builder_with(StreamSyncOverrides::default())
    }

    pub fn builder_with(limits: StreamSyncOverrides) -> SpaceHostBuilder {
        SpaceHostBuilder {
            shared: Arc::new(Shared {
                lane: SyncLane::new(space_sync_alpn(), MAX_PENDING, SetupLimits::default())
                    .with_overrides(limits),
                lanes: Mutex::new(HashMap::new()),
                doors: Semaphore::new(MAX_AT_DOOR),
                graph: OnceLock::new(),
            }),
            legs: Vec::new(),
            preference: CarrierPreference::default(),
            graph_name: None,
        }
    }

    pub fn local_peer_id(&self) -> PeerID {
        self.host.local
    }

    pub fn preference(&self) -> CarrierPreference {
        *self
            .host
            .preference
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_preference(&self, preference: CarrierPreference) {
        *self
            .host
            .preference
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = preference;
    }

    pub(crate) fn dialer(&self) -> Arc<dyn Dialer> {
        Arc::clone(&self.host) as Arc<dyn Dialer>
    }
}

pub struct SpaceHostBuilder {
    shared: Arc<Shared>,
    legs: Vec<Arc<dyn Leg>>,
    preference: CarrierPreference,
    graph_name: Option<[u8; 32]>,
}

impl std::fmt::Debug for SpaceHostBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpaceHostBuilder")
            .field("carriers", &self.legs.len())
            .field("preference", &self.preference)
            .field("graph_name", &self.graph_name.is_some())
            .finish_non_exhaustive()
    }
}

impl SpaceHostBuilder {
    #[must_use]
    pub fn noise<C>(mut self, carrier: Arc<C>, key: Ed25519Keypair) -> Self
    where
        C: Transport + 'static,
    {
        let leg = Carried::noise(carrier, key, Arc::clone(&self.shared));
        self.legs.push(Arc::new(leg));
        self
    }

    #[must_use]
    pub fn native<C>(mut self, carrier: Arc<C>) -> Self
    where
        C: Transport + 'static,
        C::Stream: NativeSecured,
    {
        let leg = Carried::native(carrier, Arc::clone(&self.shared));
        self.legs.push(Arc::new(leg));
        self
    }

    #[must_use]
    pub fn shared<C>(mut self, carrier: &SharedCarrier<C>, key: Ed25519Keypair) -> Self
    where
        C: Transport + 'static,
    {
        let leg = Carried::shared(carrier.clone(), key, Arc::clone(&self.shared));
        self.legs.push(Arc::new(leg));
        self
    }

    #[must_use]
    pub fn graph_name(mut self, name: [u8; 32]) -> Self {
        self.graph_name = Some(name);
        self
    }

    #[must_use]
    pub fn preference(mut self, preference: CarrierPreference) -> Self {
        self.preference = preference;
        self
    }

    pub fn build(self) -> Result<SpaceHost, SpaceHostError> {
        let first = self.legs.first().ok_or(SpaceHostError::NoCarrier)?.proves();
        if let Some(other) = self
            .legs
            .iter()
            .map(|leg| leg.proves())
            .find(|key| *key != first)
        {
            return Err(SpaceHostError::KeysDiffer {
                first: first.to_bytes(),
                other: other.to_bytes(),
            });
        }
        if let Some(name) = &self.graph_name {
            let _ = self.shared.graph.set(graph_frame(name));
        }
        for leg in &self.legs {
            Arc::clone(leg).claim()?;
        }
        for leg in &self.legs {
            Arc::clone(leg).start();
        }
        Ok(SpaceHost {
            host: Arc::new(Host {
                legs: self.legs,
                shared: self.shared,
                preference: Mutex::new(self.preference),
                local: first,
            }),
        })
    }
}

impl Dialer for Host {
    fn local(&self) -> PeerID {
        self.local
    }

    fn is_local(&self, carrier: PeerID) -> bool {
        self.legs.iter().any(|leg| leg.carrier_local() == carrier)
    }

    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<Dialled, SyncLaneError>> {
        let preference = *self
            .preference
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let carriers: Vec<_> = self
            .legs
            .iter()
            .map(|leg| (leg.holds_route(peer.carrier), leg.context()))
            .collect();
        let order = preference.order(&carriers);
        Box::pin(async move {
            let mut failed = None;
            for index in order {
                match self.legs[index].dial(peer, lane).await {
                    Ok(dialled) => return Ok(dialled),
                    Err(error) => failed = Some(error),
                }
            }
            Err(failed.unwrap_or(SyncLaneError::Carrier(TransportError::ConnectionRefused)))
        })
    }

    fn register(&self, key: [u8; 32], lane: Weak<dyn LaneEntry>) -> Result<(), JoinError> {
        let mut lanes = self
            .shared
            .lanes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        lanes.retain(|_, held| held.strong_count() > 0);
        if lanes.contains_key(&key) {
            return Err(JoinError::Spawn(
                "a space is already joined on this lane".into(),
            ));
        }
        lanes.insert(key, lane);
        Ok(())
    }
}
