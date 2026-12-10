// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A carrier several graphs' space hosts share (layer_map D6, phase Radio
//! keys).
//!
//! A device alias is one carrier for every graph on a shared radio, and each
//! graph's host proves its own carrier key inside the link. So a dial names
//! the graph before any key is proven: its first 32 bytes on the stream are
//! the graph's frame, BLAKE3 over `murm/sync/shared-carrier/v1`, a zero
//! byte, and the 32-byte name the graph's hosts are given
//! ([`SpaceHostBuilder::graph_name`](super::SpaceHostBuilder::graph_name)).
//! Those bytes ride inside the carrier's own encryption: a Reticulum link,
//! or a stream carrier's outer handshake. The shared carrier runs the one
//! accept loop on `murm/sync/v1`, reads each stream's frame, and hands the
//! stream to the host registered under it, which runs Noise as its graph's
//! key. A frame no host holds closes the stream with no reason, so a
//! dialler learns nothing of the graphs it did not name, nor how many there
//! are.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use transport::security::SetupLimits;
use transport::{AcceptedSession, Transport};

use super::leg::{Carried, inbound};
use crate::setup_timeout_for;
use crate::sync_lane::space_sync_alpn;

/// The domain a graph's name is hashed under before it goes on the wire.
const GRAPH_DOMAIN: &[u8] = b"murm/sync/shared-carrier/v1\0";

/// Bytes of the frame that names a graph.
const GRAPH_FRAME_LEN: usize = 32;

/// Streams the shared carrier lets wait for their frame at once. One more is
/// dropped before any byte is read.
const MAX_WAITING: usize = 16;

/// Longest pause between accept attempts after the carrier fails.
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// The frame that names a graph on a shared carrier, from the name its
/// hosts are given.
pub(super) fn graph_frame(name: &[u8; 32]) -> [u8; GRAPH_FRAME_LEN] {
    let mut input = GRAPH_DOMAIN.to_vec();
    input.extend_from_slice(name);
    *p2panda_core::Hash::digest(&input).as_bytes()
}

struct Inner<C: Transport> {
    carrier: Arc<C>,
    graphs: Mutex<HashMap<[u8; GRAPH_FRAME_LEN], Weak<Carried<C>>>>,
    waiting: Arc<Semaphore>,
    accept_loop: Mutex<Option<tokio::task::AbortHandle>>,
}

impl<C: Transport> Drop for Inner<C> {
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

/// One carrier that several graphs' [`SpaceHost`](super::SpaceHost)s share,
/// each proving its own graph's key inside the link: a device alias
/// (layer_map D6). Add it to each host with
/// [`SpaceHostBuilder::shared`](super::SpaceHostBuilder::shared).
///
/// The carrier must accept [`space_sync_alpn`]. Clones share the carrier.
/// Build it within a tokio runtime: it starts accepting at once, and stops
/// when the last clone and the last host on it are gone. A dial names its
/// graph inside the carrier's encryption, so give it a carrier that
/// encrypts: Reticulum, I2P, iroh. The memory carrier does not.
pub struct SharedCarrier<C: Transport> {
    inner: Arc<Inner<C>>,
}

impl<C: Transport> Clone for SharedCarrier<C> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<C: Transport> std::fmt::Debug for SharedCarrier<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let graphs = self
            .inner
            .graphs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|held| held.strong_count() > 0)
            .count();
        f.debug_struct("SharedCarrier")
            .field("local", &self.inner.carrier.local_peer_id())
            .field("graphs", &graphs)
            .finish_non_exhaustive()
    }
}

impl<C: Transport + 'static> SharedCarrier<C> {
    /// Share `carrier` among graphs, accepting
    /// [`space_sync_alpn`] on it for all of them.
    pub fn new(carrier: Arc<C>) -> Self {
        let inner = Arc::new(Inner {
            carrier: Arc::clone(&carrier),
            graphs: Mutex::new(HashMap::new()),
            waiting: Arc::new(Semaphore::new(MAX_WAITING)),
            accept_loop: Mutex::new(None),
        });
        let weak = Arc::downgrade(&inner);
        let waiting = Arc::clone(&inner.waiting);
        let task = tokio::spawn(async move {
            let mut backoff = Duration::from_millis(100);
            loop {
                match carrier.accept(space_sync_alpn()).await {
                    Ok(accepted) => {
                        backoff = Duration::from_millis(100);
                        let Some(inner) = weak.upgrade() else { break };
                        if let Ok(permit) = Arc::clone(&waiting).try_acquire_owned() {
                            tokio::spawn(dispatch(inner, accepted, permit));
                        }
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
        Self { inner }
    }

    /// The carrier itself.
    pub fn carrier(&self) -> &Arc<C> {
        &self.inner.carrier
    }

    /// Hold `frame` for `leg`. Fails while another live leg holds it.
    pub(super) fn register(&self, frame: [u8; GRAPH_FRAME_LEN], leg: Weak<Carried<C>>) -> bool {
        let mut graphs = self
            .inner
            .graphs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        graphs.retain(|_, held| held.strong_count() > 0);
        if graphs.contains_key(&frame) {
            return false;
        }
        graphs.insert(frame, leg);
        true
    }
}

/// Read one stream's frame under its carrier's setup deadline and hand the
/// stream to the host that holds that graph. Anything else drops the
/// stream, which closes it with no reason.
async fn dispatch<C: Transport + 'static>(
    inner: Arc<Inner<C>>,
    mut accepted: AcceptedSession<C::Stream>,
    permit: OwnedSemaphorePermit,
) {
    let wait = setup_timeout_for(&accepted.ingress, SetupLimits::default().timeout);
    let mut frame = [0u8; GRAPH_FRAME_LEN];
    let read = tokio::time::timeout(wait, accepted.stream.read_exact(&mut frame)).await;
    drop(permit);
    if !matches!(read, Ok(Ok(_))) {
        return;
    }
    let leg = inner
        .graphs
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&frame)
        .and_then(Weak::upgrade);
    drop(inner);
    if let Some(leg) = leg {
        inbound(leg, accepted).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_graphs_frame_is_its_name_hashed_under_the_domain() {
        let name = [7u8; 32];
        let frame = graph_frame(&name);
        assert_ne!(frame, name);
        assert_ne!(frame, graph_frame(&[8u8; 32]));
        let mut input = b"murm/sync/shared-carrier/v1\0".to_vec();
        input.extend_from_slice(&name);
        assert_eq!(frame, *p2panda_core::Hash::digest(&input).as_bytes());
    }
}
