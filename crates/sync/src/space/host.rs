// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The space host: one space sync service per carrier (decision 43).
//!
//! The host accepts `murm/sync/v1` on its carrier, secures each session,
//! reads the lane key the dialer names, and hands the session to the lane
//! joined under that key. The profile is the host's: native security on a
//! carrier whose streams carry their own proof (iroh, and I2P, whose
//! connection ran Noise once), Noise inside the stream on every other
//! (layer_map, phase Once). A lane the host does not hold, a peer the
//! lane's hooks reject, and a duplicate the tie-break drops are refused
//! alike: the stream closes with no reason.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::sync::Semaphore;
use transport::security::{NativeSecured, PreparedStream, SetupLimits};
use transport::{AcceptedSession, IrohStream, PeerID, Transport};

use super::BoxedStream;
use super::lane::{BoxFuture, LaneEntry};
use super::peers::SpacePeer;
use crate::sync_lane::{Named, SyncLane, SyncLaneError, space_sync_alpn};
use crate::{JoinError, StreamSyncLimits};

/// Sessions the host lets sit in setup at once, across all its lanes.
const MAX_PENDING: usize = 16;

/// Inbound sessions the host lets stand at a door at once, across all its
/// gated lanes. One over the cap is refused before its stream is admitted.
const MAX_AT_DOOR: usize = 16;

/// Longest pause between accept attempts after the carrier fails.
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// What a lane needs from its host: who this end is, and a way to dial.
pub(crate) trait Dialer: Send + Sync {
    /// The id this end proves inside a session.
    fn local(&self) -> PeerID;
    /// The carrier's own id, so a lane does not dial itself.
    fn carrier_local(&self) -> PeerID;
    /// Dial `peer`, secure the session, and name `lane`. Returns the stream,
    /// its bounds and the key the peer proved.
    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<(BoxedStream, StreamSyncLimits, PeerID), SyncLaneError>>;
    /// Hold a lane under `key`. Fails while another lane holds it.
    fn register(&self, key: [u8; 32], lane: Weak<dyn LaneEntry>) -> Result<(), JoinError>;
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
        &'a HostInner<C>,
        AcceptedSession<<C as Transport>::Stream>,
    )
        -> BoxFuture<'a, Result<(Named<<C as Transport>::Stream>, Closer), SyncLaneError>>;

type OpenFn<C> = for<'a> fn(
    &'a HostInner<C>,
    SpacePeer,
    [u8; 32],
) -> BoxFuture<
    'a,
    Result<
        (
            PreparedStream<<C as Transport>::Stream>,
            StreamSyncLimits,
            PeerID,
        ),
        SyncLaneError,
    >,
>;

struct HostInner<C: Transport> {
    carrier: Arc<C>,
    lane: SyncLane,
    key: Option<Ed25519Keypair>,
    local: PeerID,
    name: NameFn<C>,
    open: OpenFn<C>,
    lanes: Mutex<HashMap<[u8; 32], Weak<dyn LaneEntry>>>,
    doors: Semaphore,
    accept_loop: Mutex<Option<tokio::task::AbortHandle>>,
}

impl<C: Transport> Drop for HostInner<C> {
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

/// One space sync service on one carrier, shared by every space joined on
/// it. Clones share the service. Build it within a tokio runtime: it starts
/// accepting at once, and stops when the last clone and the last space
/// joined on it are gone.
#[derive(Clone)]
pub struct SpaceHost {
    pub(crate) dialer: Arc<dyn Dialer>,
}

impl std::fmt::Debug for SpaceHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpaceHost")
            .field("local", &self.dialer.local())
            .finish_non_exhaustive()
    }
}

impl SpaceHost {
    fn lane() -> SyncLane {
        SyncLane::new(space_sync_alpn(), MAX_PENDING, SetupLimits::default())
    }

    /// Serve spaces on any carrier through Noise, proving `key`. The carrier
    /// must accept [`space_sync_alpn`](crate::sync_lane::space_sync_alpn).
    ///
    /// # Panics
    /// Never: an Ed25519 public key is always a peer id.
    pub fn noise<C>(carrier: Arc<C>, key: Ed25519Keypair) -> Self
    where
        C: Transport + 'static,
    {
        let local = PeerID::from_bytes(&key.public_key().to_bytes())
            .expect("an Ed25519 public key is a peer id");
        start(HostInner {
            carrier,
            lane: Self::lane(),
            doors: Semaphore::new(MAX_AT_DOOR),
            key: Some(key),
            local,
            name: |inner, accepted| {
                Box::pin(async move {
                    let key = inner.key.as_ref().expect("a Noise host holds its key");
                    Ok((inner.lane.name_noise(key, accepted).await?, None))
                })
            },
            open: |inner, peer, lane| {
                Box::pin(async move {
                    let key = inner.key.as_ref().expect("a Noise host holds its key");
                    inner
                        .lane
                        .open_space_noise(&*inner.carrier, peer.carrier, key, peer.key, &lane)
                        .await
                })
            },
            lanes: Mutex::new(HashMap::new()),
            accept_loop: Mutex::new(None),
        })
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
    pub fn native<C>(carrier: Arc<C>) -> Self
    where
        C: Transport + 'static,
        C::Stream: NativeSecured,
    {
        let local = carrier.local_peer_id();
        start(HostInner {
            carrier,
            lane: Self::lane(),
            doors: Semaphore::new(MAX_AT_DOOR),
            key: None,
            local,
            name: |inner, accepted| {
                Box::pin(async move {
                    let wait = inner.lane.setup_for(&accepted.ingress).timeout;
                    let closer = iroh_connection(&accepted.stream).map(|c| (c, wait));
                    Ok((inner.lane.name_native(accepted).await?, closer))
                })
            },
            open: |inner, peer, lane| {
                Box::pin(async move {
                    let (stream, limits, proved) = inner
                        .lane
                        .open_space_native(&*inner.carrier, peer.carrier, &lane)
                        .await?;
                    if peer.key.is_some_and(|key| key != proved) {
                        return Err(SyncLaneError::Refused);
                    }
                    Ok((stream, limits, proved))
                })
            },
            lanes: Mutex::new(HashMap::new()),
            accept_loop: Mutex::new(None),
        })
    }

    /// The id this host proves to its peers.
    pub fn local_peer_id(&self) -> PeerID {
        self.dialer.local()
    }
}

fn start<C: Transport + 'static>(inner: HostInner<C>) -> SpaceHost {
    let inner = Arc::new(inner);
    let weak = Arc::downgrade(&inner);
    let carrier = Arc::clone(&inner.carrier);
    let task = tokio::spawn(async move {
        let mut backoff = Duration::from_millis(100);
        loop {
            match carrier.accept(space_sync_alpn()).await {
                Ok(accepted) => {
                    backoff = Duration::from_millis(100);
                    let Some(inner) = weak.upgrade() else { break };
                    tokio::spawn(inbound(inner, accepted));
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
    *inner
        .accept_loop
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(task.abort_handle());
    SpaceHost { dialer: inner }
}

/// Serve one inbound session: secure, name, check, claim, run. A gated
/// lane admits the stream and runs the door before it claims.
async fn inbound<C: Transport + 'static>(
    inner: Arc<HostInner<C>>,
    accepted: AcceptedSession<C::Stream>,
) {
    let Ok((named, closer)) = (inner.name)(&inner, accepted).await else {
        return;
    };
    let entry = inner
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
        let Ok(at_door) = inner.doors.try_acquire() else {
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
    let done = entry.start(slot, peer, stream, limits);
    let _ = done.await;
    if let Some((connection, wait)) = closer {
        let _ = tokio::time::timeout(wait, connection.closed()).await;
    }
}

impl<C: Transport + 'static> Dialer for HostInner<C> {
    fn local(&self) -> PeerID {
        self.local
    }

    fn carrier_local(&self) -> PeerID {
        self.carrier.local_peer_id()
    }

    fn dial(
        &self,
        peer: SpacePeer,
        lane: [u8; 32],
    ) -> BoxFuture<'_, Result<(BoxedStream, StreamSyncLimits, PeerID), SyncLaneError>> {
        Box::pin(async move {
            let (stream, limits, proved) = (self.open)(self, peer, lane).await?;
            Ok((Box::new(stream) as BoxedStream, limits, proved))
        })
    }

    fn register(&self, key: [u8; 32], lane: Weak<dyn LaneEntry>) -> Result<(), JoinError> {
        let mut lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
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
