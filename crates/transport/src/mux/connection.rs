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

#[derive(Debug)]
pub(crate) enum Refusal {
    Full,
    Closed,
}

type Request = oneshot::Sender<Result<Counted, Refusal>>;
const REQUESTS: usize = 16;

type Socket<S> = Compat<BufWriter<PreparedStream<S>>>;

#[derive(Clone)]
pub(crate) struct Handle {
    pub(super) shared: Arc<Shared>,
    requests: mpsc::Sender<Request>,
}

impl Handle {
    pub(crate) fn peer(&self) -> PeerID {
        self.shared.facts.peer()
    }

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

enum Requests {
    Broken,
    Opened,
    Waiting,
}

pub(super) struct Driver<S> {
    connection: yamux::Connection<Socket<S>>,
    requests: mpsc::Receiver<Request>,
    waiting: VecDeque<Request>,
    shared: Arc<Shared>,
    inbound: Arc<Inbound>,
    ids: InboundIds,
    deadline: Duration,
    cap: usize,
    idle: Duration,
    idle_at: Option<Instant>,
    timer: Pin<Box<Sleep>>,
    closing: bool,
}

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

    pub(super) async fn run(mut self) {
        poll_fn(|cx| self.poll(cx)).await;
        self.shared.close();
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if !self.closing {
            loop {
                if self.poll_inbound(cx).is_ready() {
                    return Poll::Ready(());
                }
                match self.poll_requests(cx) {
                    Requests::Broken => return self.poll_inbound(cx),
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
            return self.connection.poll_close(cx).map(|_| ());
        }
        Poll::Pending
    }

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
                    self.waiting.push_front(request);
                    break;
                },
            }
        }
        outcome
    }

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
