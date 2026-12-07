// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Live mode for [`StreamSync`](crate::StreamSync) (murm_under_p2mere B2).
//!
//! A live session does not end after catch-up. It holds the stream and
//! carries new operations both ways: the owner pushes local ones through a
//! [`LiveSender`], and the remote's arrive at the session's `accept` closure as
//! catch-up operations do. The session ends when either side closes it
//! ([`LiveSender::close`]) or the stream fails.
//!
//! Both ends must agree to go live, as they agree on the topic: out of band,
//! through the protocol that selected the stream. A catch-up-only peer closes
//! after catch-up, which a live peer reports as an unexpected closure.
//!
//! Bounds (decision 37): the session deadline and read budget cover catch-up.
//! Once live there is no session deadline, and the read budget renews every
//! deadline-length window, so a live peer may send at most the budget per
//! window. The frame ceiling is unchanged.

use p2panda_core::Operation;
use p2panda_sync::ToSync;
use tokio::sync::{mpsc, watch};

/// Operations the owner may queue ahead of the stream.
const LIVE_BACKLOG: usize = 256;

/// The session ended; nothing more can be sent on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the live sync session has ended")]
pub struct LiveClosed;

/// The owner's handle on a live session.
///
/// Clones share the session. Dropping every handle does not end the session:
/// it keeps receiving until the remote closes or the stream fails. Call
/// [`close`](Self::close) to end it.
pub struct LiveSender<E> {
    tx: mpsc::Sender<ToSync<Operation<E>>>,
    started: watch::Receiver<bool>,
}

impl<E> Clone for LiveSender<E> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            started: self.started.clone(),
        }
    }
}

impl<E> LiveSender<E> {
    /// Push a local operation to the remote.
    ///
    /// Queued before live mode starts, it goes out once catch-up ends. The
    /// session sends an operation once, so pushing one that catch-up already
    /// carried, or pushing it twice, is harmless.
    ///
    /// # Errors
    /// [`LiveClosed`] once the session has ended.
    pub async fn send(&self, operation: Operation<E>) -> Result<(), LiveClosed> {
        self.tx
            .send(ToSync::Payload(operation))
            .await
            .map_err(|_| LiveClosed)
    }

    /// Ask the remote to close the session. The session ends when the remote
    /// has closed its side.
    ///
    /// # Errors
    /// [`LiveClosed`] once the session has ended.
    pub async fn close(&self) -> Result<(), LiveClosed> {
        self.tx.send(ToSync::Close).await.map_err(|_| LiveClosed)
    }

    /// Wait until catch-up has ended and the session is live.
    ///
    /// # Errors
    /// [`LiveClosed`] if the session ended without going live.
    pub async fn started(&self) -> Result<(), LiveClosed> {
        let mut started = self.started.clone();
        started
            .wait_for(|live| *live)
            .await
            .map(|_| ())
            .map_err(|_| LiveClosed)
    }

    /// Whether the session is live now.
    pub fn is_live(&self) -> bool {
        *self.started.borrow()
    }
}

/// The session's half: what the protocol reads, and the signal it raises.
pub(crate) struct LiveSession<E> {
    pub(crate) rx: mpsc::Receiver<ToSync<Operation<E>>>,
    pub(crate) started: watch::Sender<bool>,
}

/// A connected pair of halves.
pub(crate) fn channel<E>() -> (LiveSession<E>, LiveSender<E>) {
    let (tx, rx) = mpsc::channel(LIVE_BACKLOG);
    let (started_tx, started_rx) = watch::channel(false);
    (
        LiveSession {
            rx,
            started: started_tx,
        },
        LiveSender {
            tx,
            started: started_rx,
        },
    )
}
