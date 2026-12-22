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
use crate::content::ContentStore;
use crate::deposit::{DEPOSIT_REQUEST, Offer, take_deposit};
use crate::node::{Agreements, HolderNode, lock, merge};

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
        }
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
                let chain = if agreed {
                    self.holder.chain(&key).await.map_err(protocol)?
                } else {
                    None
                };
                let offer = Offer {
                    log: key,
                    chain: chain.as_ref(),
                    budget: lock(&self.agreements)
                        .get(&key)
                        .map_or(0, |retention| retention.max_content_bytes),
                };
                take_deposit(&self.content, offer, &mut stream, limits).await
            },
            PUSH_REQUEST => self.take_push(stream, key, agreed, limits).await,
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
    async fn take_push<St>(
        self,
        mut stream: St,
        key: [u8; 32],
        agreed: bool,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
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
        let outcome = StreamSync::<_, u64, EditionExt, _>::new(
            edition_topic(&key),
            store.clone(),
            processor_accept(OperationProcessor::new(store, policy)),
        )
        .run(stream, limits)
        .await?;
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
        Ok(outcome)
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
