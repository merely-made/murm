use std::fmt::Debug;
use std::future::Future;
use std::marker::PhantomData;
use std::time::Duration;

use futures_util::StreamExt;
use muniment::Backend;
use p2panda_core::{AnyOperation, Extensions, Hash, LogId, Operation, SeqNum, Topic, VerifyingKey};
use p2panda_store::logs::LogStore;
use p2panda_store::topics::TopicStore;
use p2panda_sync::protocols::{TopicLogSync, TopicLogSyncEvent, TopicLogSyncMessage};
use p2panda_sync::traits::Protocol;
use stickleback::{OperationPolicy, OperationProcessor};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_util::codec::Framed;

use crate::live::{LiveSender, LiveSession};
use crate::stream_codec::{CborCodec, Fault, FaultKind, LiveWindow};

pub const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;
pub const MAX_SESSION_BYTES: u64 = 1 << 32;
pub const MAX_DEADLINE: Duration = Duration::from_secs(3600);
const EVENT_BACKLOG: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamSyncLimits {
    max_frame_bytes: u32,
    max_session_bytes: u64,
    deadline: Duration,
}

impl StreamSyncLimits {
    pub fn new(
        max_frame_bytes: u32,
        max_session_bytes: u64,
        deadline: Duration,
    ) -> Result<Self, StreamSyncError> {
        if max_frame_bytes == 0 || max_frame_bytes > MAX_FRAME_BYTES {
            return Err(StreamSyncError::Limits("frame ceiling out of range"));
        }
        if max_session_bytes < u64::from(max_frame_bytes) || max_session_bytes > MAX_SESSION_BYTES {
            return Err(StreamSyncError::Limits("session budget out of range"));
        }
        if deadline.is_zero() || deadline > MAX_DEADLINE {
            return Err(StreamSyncError::Limits("deadline out of range"));
        }
        Ok(Self {
            max_frame_bytes,
            max_session_bytes,
            deadline,
        })
    }

    pub fn max_frame_bytes(&self) -> u32 {
        self.max_frame_bytes
    }

    pub fn max_session_bytes(&self) -> u64 {
        self.max_session_bytes
    }

    pub fn deadline(&self) -> Duration {
        self.deadline
    }
}

impl Default for StreamSyncLimits {
    fn default() -> Self {
        Self {
            max_frame_bytes: 1024 * 1024,
            max_session_bytes: 64 * 1024 * 1024,
            deadline: Duration::from_secs(60),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamSyncOutcome {
    pub received: u64,
    pub accepted: u64,
    pub declined: u64,
    pub live: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum StreamSyncError {
    #[error("stream sync limits: {0}")]
    Limits(&'static str),
    #[error("stream sync deadline expired")]
    Deadline,
    #[error("stream sync frame over the ceiling")]
    FrameTooLarge,
    #[error("stream sync read budget exceeded")]
    BudgetExceeded,
    #[error("stream sync protocol: {0}")]
    Protocol(String),
    #[error("stream sync refused: the carrier may drop or reorder bytes")]
    Unreliable,
}

pub trait StreamSession {
    fn run<St>(
        self,
        stream: St,
        limits: StreamSyncLimits,
    ) -> impl Future<Output = Result<StreamSyncOutcome, StreamSyncError>>
    where
        St: AsyncRead + AsyncWrite + Unpin;
}

pub struct StreamSync<S, L, E, A> {
    topic: Topic,
    store: S,
    accept: A,
    live: Option<LiveSession<E>>,
    _types: PhantomData<fn() -> (L, E)>,
}

impl<S, L, E, A, Fut> StreamSync<S, L, E, A>
where
    A: FnMut(Operation<E>) -> Fut,
    Fut: Future<Output = bool>,
{
    pub fn new(topic: impl Into<Topic>, store: S, accept: A) -> Self {
        Self {
            topic: topic.into(),
            store,
            accept,
            live: None,
            _types: PhantomData,
        }
    }

    #[must_use]
    pub fn live(mut self) -> (Self, LiveSender<E>) {
        let (session, sender) = crate::live::channel();
        self.live = Some(session);
        (self, sender)
    }
}

impl<S, L, E, A, Fut> StreamSession for StreamSync<S, L, E, A>
where
    S: LogStore<AnyOperation, VerifyingKey, L, SeqNum, Hash>
        + TopicStore<Topic, VerifyingKey, L>
        + Clone
        + Send
        + 'static,
    L: LogId + Debug + Send + 'static,
    E: Extensions + Clone + Send + 'static,
    A: FnMut(Operation<E>) -> Fut,
    Fut: Future<Output = bool>,
{
    async fn run<St>(
        mut self,
        stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let fault = Fault::default();
        let window = LiveWindow::new(limits.deadline);
        let codec = CborCodec::<TopicLogSyncMessage<L>>::new(
            limits.max_frame_bytes,
            limits.max_session_bytes,
            fault.clone(),
            window.clone(),
        );
        let (mut sink, mut messages) = Framed::new(stream, codec).split();
        let (event_tx, mut events) = mpsc::channel(EVENT_BACKLOG);
        let (live_rx, started) = match self.live {
            Some(live) => (Some(live.rx), Some(live.started)),
            None => (None, None),
        };
        let protocol =
            TopicLogSync::<Topic, S, L, E>::new(self.topic, self.store.clone(), live_rx, event_tx);

        let run = protocol.run(&mut sink, &mut messages);
        let accept = &mut self.accept;
        let drain = async {
            let mut outcome = StreamSyncOutcome::default();
            while let Some(event) = events.recv().await {
                match event {
                    TopicLogSyncEvent::OperationReceived { operation, .. } => {
                        outcome.received += 1;
                        if accept(*operation).await {
                            outcome.accepted += 1;
                        } else {
                            outcome.declined += 1;
                        }
                    },
                    TopicLogSyncEvent::LiveModeStarted => {
                        window.start();
                        outcome.live = true;
                        if let Some(started) = &started {
                            started.send_replace(true);
                        }
                    },
                    _ => {},
                }
            }
            outcome
        };
        let catch_up_deadline = async {
            tokio::time::sleep(limits.deadline).await;
            if window.is_live() {
                std::future::pending::<()>().await;
            }
        };

        let (result, outcome) = tokio::select! {
            biased;
            done = async { tokio::join!(run, drain) } => done,
            () = catch_up_deadline => return Err(StreamSyncError::Deadline),
        };

        match (result, fault.get()) {
            (Ok(()), _) => Ok(outcome),
            (Err(_), Some(FaultKind::Oversize)) => Err(StreamSyncError::FrameTooLarge),
            (Err(_), Some(FaultKind::Budget)) => Err(StreamSyncError::BudgetExceeded),
            (Err(error), None) => Err(StreamSyncError::Protocol(error.to_string())),
        }
    }
}

pub fn processor_accept<B, E, P>(
    processor: OperationProcessor<B, E, P>,
) -> impl FnMut(Operation<E>) -> std::pin::Pin<Box<dyn Future<Output = bool>>>
where
    B: Backend + Clone + 'static,
    E: Extensions + 'static,
    P: OperationPolicy<E> + Clone + 'static,
{
    move |operation| {
        let processor = processor.clone();
        Box::pin(async move {
            processor
                .process(&operation)
                .await
                .is_ok_and(|outcome| outcome.inserted())
        })
    }
}
