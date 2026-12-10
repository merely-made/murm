// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The space host: one space sync service over one carrier or several
//! (decision 43; layer_map, phase Legs).
//!
//! The host accepts `murm/sync/v1` on each of its carriers (see
//! [`leg`](super::leg)) and hands each session to the lane joined under
//! the key the dialer names. Every carrier proves the same key, so a lane
//! sees one peer per member whatever carrier its session rides, and relay
//! (decision 44) runs between sessions on different carriers as between
//! sessions on one. A dial tries the carriers in the order the host's
//! [`CarrierPreference`] gives.
//!
//! Several graphs' hosts share a carrier through a [`SharedCarrier`], each
//! proving its own graph's key on it; a dial to a device alias names the
//! graph first, by the [`graph_name`](SpaceHostBuilder::graph_name) its
//! host is given (layer_map, phase Radio keys).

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
use crate::{JoinError, StreamSyncLimits};

/// Sessions the host lets sit in setup at once, across all its lanes and
/// carriers.
const MAX_PENDING: usize = 16;

/// Inbound sessions the host lets stand at a door at once, across all its
/// gated lanes. One over the cap is refused before its stream is admitted.
const MAX_AT_DOOR: usize = 16;

/// A dialled session: the stream, its bounds, the key the peer proved and
/// the session's context.
pub(crate) type Dialled = (BoxedStream, StreamSyncLimits, PeerID, IngressContext);

/// What a lane needs from its host: who this end is, and a way to dial.
pub(crate) trait Dialer: Send + Sync {
    /// The id this end proves inside a session.
    fn local(&self) -> PeerID;
    /// Whether `carrier` is one of this host's own carrier ids, so a lane
    /// does not dial itself.
    fn is_local(&self, carrier: PeerID) -> bool;
    /// Dial `peer`, secure the session, and name `lane`. Returns the stream,
    /// its bounds, the key the peer proved and the carrier's context.
    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<Dialled, SyncLaneError>>;
    /// Hold a lane under `key`. Fails while another lane holds it.
    fn register(&self, key: [u8; 32], lane: Weak<dyn LaneEntry>) -> Result<(), JoinError>;
}

/// Why a [`SpaceHostBuilder`] refused to build.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SpaceHostError {
    /// No carrier was given.
    #[error("a space host needs a carrier")]
    NoCarrier,
    /// Two carriers prove different keys: a lane would see two peers for one
    /// member.
    #[error("the host's carriers prove two keys")]
    KeysDiffer {
        /// The key the first carrier proves, as its 32 bytes.
        first: [u8; 32],
        /// The first key that differs from it, as its 32 bytes.
        other: [u8; 32],
    },
    /// A carrier is shared and the host was given no
    /// [`graph_name`](SpaceHostBuilder::graph_name) to be found by on it.
    #[error("a host on a shared carrier needs its graph's name")]
    NoGraphName,
    /// Another live host already holds this graph's name on a shared
    /// carrier.
    #[error("another host holds this graph's name on the shared carrier")]
    GraphNameTaken,
}

struct Host {
    legs: Vec<Arc<dyn Leg>>,
    shared: Arc<Shared>,
    preference: Mutex<CarrierPreference>,
    local: PeerID,
}

/// One space sync service over one carrier or several, shared by every
/// space joined on it. Clones share the service. Build it within a tokio
/// runtime: it starts accepting at once, and stops when the last clone and
/// the last space joined on it are gone.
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
    /// Serve spaces on any carrier through Noise, proving `key`. The carrier
    /// must accept [`space_sync_alpn`](crate::sync_lane::space_sync_alpn).
    ///
    /// # Panics
    /// Never: a host of one carrier proves one key.
    pub fn noise<C>(carrier: Arc<C>, key: Ed25519Keypair) -> Self
    where
        C: Transport + 'static,
    {
        Self::builder()
            .noise(carrier, key)
            .build()
            .expect("one carrier proves one key")
    }

    /// Serve spaces on a carrier whose streams carry their own proof
    /// ([`NativeSecured`]): iroh, or I2P, whose connections each ran one
    /// Noise handshake. The carrier's key is the peer id, and no second
    /// handshake runs inside a session. The carrier must accept
    /// [`space_sync_alpn`](crate::sync_lane::space_sync_alpn).
    ///
    /// A carrier that proves no peer of its own, such as Reticulum, does not
    /// compile here; serve it with [`noise`](Self::noise):
    ///
    /// ```compile_fail
    /// # use std::sync::Arc;
    /// fn host(carrier: Arc<transport::memory::MemoryTransport>) -> murm_sync::SpaceHost {
    ///     murm_sync::SpaceHost::native(carrier)
    /// }
    /// ```
    ///
    /// # Panics
    /// Never: a host of one carrier proves one key.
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

    /// Start a host over several carriers. Each proves the same key, the
    /// graph's carrier key (D72); [`SpaceHostBuilder::build`] refuses two.
    pub fn builder() -> SpaceHostBuilder {
        SpaceHostBuilder {
            shared: Arc::new(Shared {
                lane: SyncLane::new(space_sync_alpn(), MAX_PENDING, SetupLimits::default()),
                lanes: Mutex::new(HashMap::new()),
                doors: Semaphore::new(MAX_AT_DOOR),
                graph: OnceLock::new(),
            }),
            legs: Vec::new(),
            preference: CarrierPreference::default(),
            graph_name: None,
        }
    }

    /// The id this host proves to its peers.
    pub fn local_peer_id(&self) -> PeerID {
        self.host.local
    }

    /// Which carrier a dial tries first.
    pub fn preference(&self) -> CarrierPreference {
        *self
            .host
            .preference
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Change which carrier a dial tries first. Every dial after this follows
    /// it; a session already running stays on its carrier until it ends.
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

/// A [`SpaceHost`] being built from its carriers, in the order the owner
/// prefers among carriers the [`CarrierPreference`] ties.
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
    /// Serve on a carrier through Noise, proving `key`, as
    /// [`SpaceHost::noise`] does. The carrier itself may be bound to another
    /// key; `key` is what the host proves on it.
    #[must_use]
    pub fn noise<C>(mut self, carrier: Arc<C>, key: Ed25519Keypair) -> Self
    where
        C: Transport + 'static,
    {
        let leg = Carried::noise(carrier, key, Arc::clone(&self.shared));
        self.legs.push(Arc::new(leg));
        self
    }

    /// Serve on a carrier whose streams carry their own proof, as
    /// [`SpaceHost::native`] does. The carrier's own key is what the host
    /// proves on it.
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

    /// Serve on a carrier other graphs' hosts share, through Noise, proving
    /// `key`: a device alias (layer_map D6). The shared carrier accepts for
    /// this host the streams that name its graph, so the host must be given
    /// its [`graph_name`](Self::graph_name).
    #[must_use]
    pub fn shared<C>(mut self, carrier: &SharedCarrier<C>, key: Ed25519Keypair) -> Self
    where
        C: Transport + 'static,
    {
        let leg = Carried::shared(carrier.clone(), key, Arc::clone(&self.shared));
        self.legs.push(Arc::new(leg));
        self
    }

    /// The name this host's graph goes by on a carrier it shares with other
    /// graphs: 32 bytes the host makes from the graph id under a context of
    /// its own, so that only the graph's members and invitees can make them.
    /// Every host of the graph is given the same name. A host with a name
    /// names its graph when it dials a peer whose carrier id is not the key
    /// the peer proves, a peer on a device alias; a host without one dials
    /// as before.
    #[must_use]
    pub fn graph_name(mut self, name: [u8; 32]) -> Self {
        self.graph_name = Some(name);
        self
    }

    /// Which carrier a dial tries first; [`CarrierPreference::default`]
    /// unless set.
    #[must_use]
    pub fn preference(mut self, preference: CarrierPreference) -> Self {
        self.preference = preference;
        self
    }

    /// Start accepting on every carrier. Call it within a tokio runtime.
    ///
    /// # Errors
    /// [`SpaceHostError::NoCarrier`] with no carrier,
    /// [`SpaceHostError::KeysDiffer`] when two carriers prove different
    /// keys, [`SpaceHostError::NoGraphName`] for a shared carrier with no
    /// graph name, and [`SpaceHostError::GraphNameTaken`] when another live
    /// host holds the name on a shared carrier. Nothing has started
    /// accepting then.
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
