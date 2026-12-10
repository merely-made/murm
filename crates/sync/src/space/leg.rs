// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One carrier of a space host: its accept loop, its security profile and
//! its dial (layer_map, phase Legs).
//!
//! A leg secures each session with its host's profile for that carrier:
//! native security on a carrier whose streams carry their own proof (iroh,
//! and I2P, whose connection ran Noise once), Noise inside the stream on
//! every other (layer_map, phase Once). It reads the lane key the dialer
//! names and hands the session to the lane joined under that key, from the
//! table every leg of the host shares. A lane the host does not hold, a peer
//! the lane's hooks reject, and a duplicate the tie-break drops are refused
//! alike: the stream closes with no reason.
//!
//! A leg on a carrier several graphs share takes no accept loop of its own:
//! the [`SharedCarrier`] reads the frame that names the graph and hands the
//! stream here (layer_map, phase Radio keys).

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

/// Longest pause between accept attempts after the carrier fails.
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// What every leg of one host shares: the sync lane and its setup gate, the
/// lanes joined on the host, the count of sessions at a door, and the frame
/// that names the host's graph on a shared carrier, if it was given one.
pub(super) struct Shared {
    pub(super) lane: SyncLane,
    pub(super) lanes: Mutex<std::collections::HashMap<[u8; 32], Weak<dyn LaneEntry>>>,
    pub(super) doors: Semaphore,
    pub(super) graph: OnceLock<[u8; 32]>,
}

/// One carrier of a host, whatever its stream type.
pub(super) trait Leg: Send + Sync {
    /// The key this leg proves inside a session.
    fn proves(&self) -> PeerID;
    /// The carrier's own id.
    fn carrier_local(&self) -> PeerID;
    /// What the carrier reports of itself before any session.
    fn context(&self) -> IngressContext;
    /// Whether the carrier holds a route to `peer`, if it can tell.
    fn holds_route(&self, peer: PeerID) -> Option<bool>;
    /// Dial `peer`, secure the session, and name `lane`.
    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<Dialled, SyncLaneError>>;
    /// Take this leg's place on a shared carrier, before any leg starts.
    /// A leg on a carrier of its own has none to take.
    fn claim(self: Arc<Self>) -> Result<(), SpaceHostError>;
    /// Start accepting on the carrier. The loop stops when the leg is gone.
    fn start(self: Arc<Self>);
}

/// After an inbound iroh session, keep its connection until the dialer
/// closes it, for at most this long, as `serve_native` does. Only iroh:
/// a mux stream's connection follows the mux's own idle rule.
type Closer = Option<(iroh::endpoint::Connection, Duration)>;

/// The iroh connection under `stream`, if it is an iroh stream.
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

/// A leg on carrier `C`.
pub(super) struct Carried<C: Transport> {
    carrier: Arc<C>,
    key: Option<Ed25519Keypair>,
    local: PeerID,
    name: NameFn<C>,
    open: OpenFn<C>,
    shared: Arc<Shared>,
    /// The carrier other graphs' hosts share with this one, which accepts
    /// for it.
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
    /// A leg that runs Noise inside the carrier's streams, proving `key`.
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
                    // A peer whose carrier is bound to another key than the
                    // one it proves is on a device alias: name the graph.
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

    /// A Noise leg on a carrier other graphs' hosts share, proving `key`.
    pub(super) fn shared(
        sharing: SharedCarrier<C>,
        key: Ed25519Keypair,
        shared: Arc<Shared>,
    ) -> Self {
        let mut leg = Self::noise(Arc::clone(sharing.carrier()), key, shared);
        leg.sharing = Some(sharing);
        leg
    }

    /// A leg on the carrier's own proof: the carrier's key is the peer id.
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

/// Serve one inbound session: secure, name, check, claim, run. A gated
/// lane admits the stream and runs the door before it claims.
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
        // The door runs after setup is lifted: its frame is not the
        // metered setup framing, and its own limits bound it (D64).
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
