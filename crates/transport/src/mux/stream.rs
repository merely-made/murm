// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A stream on a multiplexed connection, and what its connection shares.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt};

use crate::noise::NoiseHandshakeFacts;
use crate::{Alpn, PeerID};

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

/// What every stream of one connection shares: its handshake, how many of its
/// streams are alive, and whether it has stopped taking new ones.
pub(super) struct Shared {
    pub(super) id: u64,
    pub(super) facts: NoiseHandshakeFacts,
    open: AtomicUsize,
    closed: AtomicBool,
}

impl Shared {
    pub(super) fn new(facts: NoiseHandshakeFacts) -> Self {
        Self {
            id: NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed),
            facts,
            open: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
        }
    }
    /// Streams alive on the connection, in either direction.
    pub(super) fn open(&self) -> usize {
        self.open.load(Ordering::Acquire)
    }
    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Holds one count on its connection while alive.
struct Guard(Arc<Shared>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A yamux stream counted against its connection while it lives.
pub(super) struct Counted {
    // Declared first, so dropped first: the count falls before the yamux
    // stream's drop wakes the connection task to look at it.
    guard: Guard,
    pub(super) stream: Compat<yamux::Stream>,
}

impl Counted {
    pub(super) fn new(shared: &Arc<Shared>, stream: yamux::Stream) -> Self {
        shared.open.fetch_add(1, Ordering::AcqRel);
        Self {
            guard: Guard(Arc::clone(shared)),
            stream: stream.compat(),
        }
    }
    pub(super) fn shared(&self) -> &Arc<Shared> {
        &self.guard.0
    }
}

/// One protocol's stream on a connection that one Noise handshake secured.
///
/// Implements tokio's [`AsyncRead`] and [`AsyncWrite`]. Shutting it down
/// half-closes the stream; dropping it resets the stream if still open.
pub struct MuxStream {
    inner: Counted,
    protocol: Alpn,
}

impl MuxStream {
    pub(super) fn new(inner: Counted, protocol: Alpn) -> Self {
        Self { inner, protocol }
    }

    /// The handshake that secured this stream's connection: both peers in
    /// their roles and the handshake hash. Every stream on the connection
    /// reports the same facts.
    pub fn handshake(&self) -> &NoiseHandshakeFacts {
        &self.inner.shared().facts
    }

    /// The remote peer the connection's handshake proved.
    pub fn peer(&self) -> PeerID {
        self.handshake().peer()
    }

    /// The protocol this stream declared in its first frame.
    pub fn protocol(&self) -> &Alpn {
        &self.protocol
    }

    /// The stream's yamux id: odd where the connection's dialler opened it.
    pub(super) fn yamux_id(&self) -> u32 {
        self.inner.stream.get_ref().id().val()
    }
}

impl std::fmt::Debug for MuxStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MuxStream")
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl AsyncRead for MuxStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for MuxStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner.stream).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner.stream).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner.stream).poll_shutdown(cx)
    }
}
