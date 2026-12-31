use std::time::Duration;

use identity::Ed25519Keypair;
use muniment::{Backend, MemoryBackend};
use murm_resolve::{CONTENT_REQUEST, ContentAsk, EditionStore, HeldHead, Holder, serve_content};
use murm_sync::{
    StreamSession, StreamSync, StreamSyncError, StreamSyncLimits, StreamSyncOutcome,
    processor_accept,
};
use std::sync::Arc;
use stickleback::OperationProcessor;
use stickleback::edition::{EditionExt, EditionPolicy, edition_topic};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use transport::content::HeldContent;

use crate::ack::Ack;
use crate::brought::{BROUGHT, Brought};
use crate::content::ContentStore;
use crate::deposit::{DEPOSIT_REQUEST, Offer, take_deposit};
use crate::node::{Agreements, HolderNode, lock, merge, record_key};

const VERSION: u8 = 1;
pub(crate) const ACK_REQUEST: u8 = b'A';
pub(crate) const PUSH_REQUEST: u8 = b'P';
const READ_REQUEST: u8 = b'R';
const CATCH_UP_REQUEST: u8 = b'C';

pub(crate) fn protocol(what: impl ToString) -> StreamSyncError {
    StreamSyncError::Protocol(what.to_string())
}

pub(crate) async fn bounded<T>(
    deadline: Duration,
    work: impl Future<Output = std::io::Result<T>>,
) -> Result<T, StreamSyncError> {
    match tokio::time::timeout(deadline, work).await {
        Ok(done) => done.map_err(protocol),
        Err(_) => Err(StreamSyncError::Deadline),
    }
}

pub struct HolderService<B> {
    holder: Arc<Holder<B>>,
    content: Arc<ContentStore<B>>,
    agreements: Agreements,
    signer: Arc<Ed25519Keypair>,
    backend: B,
    max_logs: usize,
    brought: Option<Brought>,
    own_device: bool,
}

impl<B> HolderService<B> {
    pub(crate) fn new(node: &HolderNode<B>) -> Self
    where
        B: Backend + Clone + Send + Sync + 'static,
    {
        Self {
            holder: node.holder.clone(),
            content: node.content.clone(),
            agreements: node.agreements.clone(),
            signer: node.signer.clone(),
            backend: node.backend.clone(),
            max_logs: node.max_logs,
            brought: node.brought.clone(),
            own_device: false,
        }
    }

    /// The caller proved it is one of the owner's devices, so it may bring logs.
    #[must_use]
    pub fn for_own_device(mut self) -> Self {
        self.own_device = true;
        self
    }

    /// Sign acknowledgements as this carrier's identity rather than the node's default signer.
    #[must_use]
    pub fn with_signer(mut self, signer: impl Into<Arc<Ed25519Keypair>>) -> Self {
        self.signer = signer.into();
        self
    }
}

impl<B: Backend + Clone + Send + Sync + 'static> StreamSession for HolderService<B> {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let deadline = limits.deadline();
        let mut head = [0u8; 2];
        bounded(deadline, stream.read_exact(&mut head)).await?;
        if head[1] != VERSION {
            return Err(protocol("unsupported holder request version"));
        }
        let mut key = [0u8; 32];
        bounded(deadline, stream.read_exact(&mut key)).await?;
        let agreed = lock(&self.agreements).contains_key(&key);
        match head[0] {
            READ_REQUEST => {
                self.holder
                    .session()
                    .serve_key(stream, key, None, agreed, limits)
                    .await
            },
            CATCH_UP_REQUEST => {
                let since = HeldHead::read(&mut stream, deadline).await?;
                self.holder
                    .session()
                    .serve_key(stream, key, Some(since), agreed, limits)
                    .await
            },
            CONTENT_REQUEST => {
                let ask = ContentAsk::read(&mut stream, deadline).await?;
                let held = if agreed {
                    self.content
                        .get(&key, &ask.digest)
                        .await
                        .map_err(protocol)?
                } else {
                    None
                };
                let held = held.map(HeldContent::new);
                serve_content(&mut stream, held.as_ref(), ask.offset, limits).await
            },
            DEPOSIT_REQUEST => {
                let turn = self.turn(&key).await;
                let chain = if agreed {
                    self.holder.chain(&key).await.map_err(protocol)?
                } else {
                    None
                };
                let mut budget = lock(&self.agreements)
                    .get(&key)
                    .map_or(0, |retention| retention.max_content_bytes);
                if let Some((brought, _)) = &turn {
                    budget = budget.min(self.room_left(brought, &key).await?);
                }
                let offer = Offer {
                    log: key,
                    chain: chain.as_ref(),
                    budget,
                };
                take_deposit(&self.content, offer, &mut stream, limits).await
            },
            PUSH_REQUEST if agreed => self.take_push(stream, key, true, limits).await,
            PUSH_REQUEST => self.take_new_log(stream, key, limits).await,
            ACK_REQUEST => {
                let mut challenge = [0u8; 32];
                bounded(deadline, stream.read_exact(&mut challenge)).await?;
                let statement = self.statement(&key, agreed, challenge).await;
                bounded(deadline, async {
                    match statement {
                        Some(ack) => {
                            stream.write_all(&[1]).await?;
                            stream.write_all(&ack.encode()).await?;
                        },
                        None => stream.write_all(&[0]).await?,
                    }
                    stream.flush().await
                })
                .await?;
                Ok(StreamSyncOutcome::default())
            },
            _ => Err(protocol("not a holder request")),
        }
    }
}

impl<B: Backend + Clone + Send + Sync + 'static> HolderService<B> {
    /// One session at a time for logs own devices bring, so content sent right after a
    /// push finds the pushed log stored.
    async fn turn(&self, key: &[u8; 32]) -> Option<(&Brought, tokio::sync::MutexGuard<'_, ()>)> {
        let brought = self.brought.as_ref()?;
        if !brought.logs().contains(key) {
            return None;
        }
        Some((brought, brought.turn.lock().await))
    }

    async fn room_left(&self, brought: &Brought, key: &[u8; 32]) -> Result<u64, StreamSyncError> {
        let others: Vec<_> = brought
            .logs()
            .iter()
            .filter(|log| *log != key)
            .copied()
            .collect();
        let mut used = 0u64;
        for log in others {
            used = used.saturating_add(self.content.size(&log).await.map_err(protocol)?);
        }
        Ok(brought.allowance.max_total_bytes.saturating_sub(used))
    }

    async fn take_new_log<St>(
        &self,
        stream: St,
        key: [u8; 32],
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let brought = self.brought.as_ref().filter(|_| self.own_device);
        let Some(brought) = brought.filter(|b| b.admit(&self.agreements, key, self.max_logs))
        else {
            return self.take_push(stream, key, false, limits).await;
        };
        let taken = self.take_push(stream, key, true, limits).await;
        let held = matches!(self.holder.chain(&key).await, Ok(Some(_)));
        let recorded = match held {
            true => self.backend.put(&record_key(&key), &[BROUGHT]).await,
            false => Ok(()),
        };
        if !held || recorded.is_err() {
            brought.logs().remove(&key);
            lock(&self.agreements).remove(&key);
            self.holder.forget(&key).await;
        }
        recorded.map_err(protocol)?;
        taken
    }

    async fn take_push<St>(
        &self,
        mut stream: St,
        key: [u8; 32],
        agreed: bool,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let _turn = self.turn(&key).await;
        bounded(limits.deadline(), async {
            stream.write_all(&[u8::from(agreed)]).await?;
            stream.flush().await
        })
        .await?;
        if !agreed {
            return Ok(StreamSyncOutcome::default());
        }
        let inbox = Holder::new(MemoryBackend::new());
        if let Some(held) = self.holder.chain(&key).await.map_err(protocol)? {
            inbox.hold(held.operations()).await;
        }
        let store: EditionStore = inbox.store().clone();
        let policy = EditionPolicy {
            only_key: Some(key),
            ..EditionPolicy::default()
        };
        // A sender may hang up once it has sent everything, so what arrived is kept first.
        let outcome = StreamSync::<_, u64, EditionExt, _>::new(
            edition_topic(&key),
            store.clone(),
            processor_accept(OperationProcessor::new(store, policy)),
        )
        .run(stream, limits)
        .await;
        if let Some(offered) = inbox.chain(&key).await.map_err(protocol)? {
            merge(
                &self.holder,
                &self.agreements,
                key,
                offered.operations(),
                "push",
            )
            .await
            .map_err(protocol)?;
        }
        outcome
    }

    async fn statement(&self, key: &[u8; 32], agreed: bool, challenge: [u8; 32]) -> Option<Ack> {
        if !agreed {
            return None;
        }
        let chain = self.holder.chain(key).await.ok()??;
        let head = chain.head();
        let content = head.body.content.digest();
        let content = self.content.has(key, &content).await.ok()?;
        Some(Ack::sign(
            &self.signer,
            *key,
            head.id.0,
            head.seq_num,
            challenge,
            content,
        ))
    }
}
