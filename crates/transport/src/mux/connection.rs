// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The task that drives one yamux connection.
//!
//! yamux makes progress only while its connection is polled, so each
//! connection has a task of its own. It takes requests for outbound streams
//! from [`Handle`]s, hands each inbound stream to a task that reads its
//! protocol and routes it, refuses an inbound stream under an id the peer
//! has used before ([`InboundIds`]), and closes the connection once it has
//! carried no stream for its idle time.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, BufWriter};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, Sleep, sleep_until};
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt};

use super::ids::{InboundIds, UNSEEN};
use super::stream::{Counted, Shared};
use super::{Inbound, route};
use crate::PeerID;
use crate::noise::MAX_PLAINTEXT;
use crate::security::PreparedStream;

/// Why a stream could not be opened on a connection.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The connection holds as many streams as Murm opens on one.
    Full,
    /// The connection has ended or is closing.
    Closed,
}

type Request = oneshot::Sender<Result<Counted, Refusal>>;
/// Requests waiting for the connection task to take them.
const REQUESTS: usize = 16;

/// The connection's carrier under yamux. The buffer gathers a yamux frame's
/// header and body, which yamux writes apart, into one Noise message.
type Socket<S> = Compat<BufWriter<PreparedStream<S>>>;

/// A way to open streams on one connection.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(super) shared: Arc<Shared>,
    requests: mpsc::Sender<Request>,
}

impl Handle {
    pub(crate) fn peer(&self) -> PeerID {
        self.shared.facts.peer()
    }

    /// Open a stream. Nothing is sent until the stream is first written.
    pub(super) async fn open(&self) -> Result<Counted, Refusal> {
        if self.shared.is_closed() {
            return Err(Refusal::Closed);
        }
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(reply)
            .await
            .map_err(|_| Refusal::Closed)?;
        answer.await.map_err(|_| Refusal::Closed)?
    }
}

/// What a pass over the waiting requests did.
enum Requests {
    /// An open failed, which in yamux ends the connection.
    Broken,
    /// At least one stream opened.
    Opened,
    /// Nothing more can be done until the connection or a requester wakes
    /// this task.
    Waiting,
}

/// One connection's yamux state and the work waiting on it.
pub(super) struct Driver<S> {
    connection: yamux::Connection<Socket<S>>,
    requests: mpsc::Receiver<Request>,
    waiting: VecDeque<Request>,
    shared: Arc<Shared>,
    inbound: Arc<Inbound>,
    /// The peer's stream ids this connection has carried.
    ids: InboundIds,
    /// How long an inbound stream has to name its protocol.
    deadline: Duration,
    /// How many streams this side lets the connection hold.
    cap: usize,
    idle: Duration,
    idle_at: Option<Instant>,
    timer: Pin<Box<Sleep>>,
    closing: bool,
}

/// What a connection is built from, besides its secured carrier.
pub(super) struct Settings {
    pub(super) mode: yamux::Mode,
    pub(super) config: yamux::Config,
    pub(super) cap: usize,
    pub(super) idle: Duration,
    pub(super) deadline: Duration,
}

impl<S> Driver<S>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    pub(super) fn new(
        secured: PreparedStream<S>,
        shared: Arc<Shared>,
        inbound: Arc<Inbound>,
        settings: Settings,
    ) -> (Self, Handle) {
        let socket = BufWriter::with_capacity(MAX_PLAINTEXT, secured).compat();
        let (send, receive) = mpsc::channel(REQUESTS);
        let handle = Handle {
            shared: Arc::clone(&shared),
            requests: send,
        };
        // yamux gives the dialler (its client) odd ids and the acceptor even.
        let first = match settings.mode {
            yamux::Mode::Client => 2,
            yamux::Mode::Server => 1,
        };
        let driver = Self {
            connection: yamux::Connection::new(socket, settings.config, settings.mode),
            requests: receive,
            waiting: VecDeque::new(),
            shared,
            inbound,
            ids: InboundIds::new(first, UNSEEN),
            deadline: settings.deadline,
            cap: settings.cap,
            idle: settings.idle,
            idle_at: None,
            timer: Box::pin(sleep_until(Instant::now() + settings.idle)),
            closing: false,
        };
        (driver, handle)
    }

    /// Drive the connection until it ends; the connection takes no stream
    /// once this returns.
    pub(super) async fn run(mut self) {
        poll_fn(|cx| self.poll(cx)).await;
        self.shared.close();
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if !self.closing {
            loop {
                // Inbound first: it also lets yamux reap streams dropped
                // here, before an open is weighed against its limit.
                if self.poll_inbound(cx).is_ready() {
                    return Poll::Ready(());
                }
                match self.poll_requests(cx) {
                    // The open failed and the connection is cleaning up:
                    // drive that to its end.
                    Requests::Broken => return self.poll_inbound(cx),
                    // yamux polls a new stream's queue, and so registers
                    // for its writes, only when the connection is polled
                    // again.
                    Requests::Opened => continue,
                    Requests::Waiting => break,
                }
            }
            if self.poll_idle(cx) {
                self.closing = true;
                self.shared.close();
                for request in self.waiting.drain(..) {
                    let _ = request.send(Err(Refusal::Closed));
                }
            }
        }
        if self.closing {
            // Sends yamux's GoAway, flushes and shuts the carrier down.
            return self.connection.poll_close(cx).map(|_| ());
        }
        Poll::Pending
    }

    /// Hand each new inbound stream to a routing task, and drop one under an
    /// id the peer has used, which resets it. Ready when the connection has
    /// ended.
    fn poll_inbound(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            match self.connection.poll_next_inbound(cx) {
                Poll::Ready(Some(Ok(stream))) => {
                    if !self.ids.take(stream.id().val()) {
                        continue;
                    }
                    let counted = Counted::new(&self.shared, stream);
                    tokio::spawn(route(Arc::clone(&self.inbound), counted, self.deadline));
                },
                Poll::Ready(Some(Err(_)) | None) => return Poll::Ready(()),
                Poll::Pending => return Poll::Pending,
            }
        }
    }

    /// Open a stream for each waiting request.
    fn poll_requests(&mut self, cx: &mut Context<'_>) -> Requests {
        while let Poll::Ready(Some(request)) = self.requests.poll_recv(cx) {
            self.waiting.push_back(request);
        }
        let mut outcome = Requests::Waiting;
        while let Some(request) = self.waiting.pop_front() {
            if request.is_closed() {
                continue;
            }
            if self.shared.open() >= self.cap {
                let _ = request.send(Err(Refusal::Full));
                continue;
            }
            match self.connection.poll_new_outbound(cx) {
                Poll::Ready(Ok(stream)) => {
                    let _ = request.send(Ok(Counted::new(&self.shared, stream)));
                    outcome = Requests::Opened;
                },
                Poll::Ready(Err(_)) => {
                    self.shared.close();
                    let _ = request.send(Err(Refusal::Closed));
                    for request in self.waiting.drain(..) {
                        let _ = request.send(Err(Refusal::Closed));
                    }
                    return Requests::Broken;
                },
                Poll::Pending => {
                    // Too many of this side's streams await the peer's
                    // acknowledgement; yamux wakes this task when one comes.
                    self.waiting.push_front(request);
                    break;
                },
            }
        }
        outcome
    }

    /// Whether the connection has now carried no stream for its idle time.
    fn poll_idle(&mut self, cx: &mut Context<'_>) -> bool {
        if self.shared.open() > 0 || !self.waiting.is_empty() {
            self.idle_at = None;
            return false;
        }
        let at = *self
            .idle_at
            .get_or_insert_with(|| Instant::now() + self.idle);
        if self.timer.deadline() != at {
            self.timer.as_mut().reset(at);
        }
        self.timer.as_mut().poll(cx).is_ready()
    }
}
