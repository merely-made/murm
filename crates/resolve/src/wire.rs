use std::future::ready;
use std::sync::Arc;
use std::time::Duration;

use muniment::{Backend, MemoryBackend};
use murm_sync::{
    StreamSession, StreamSync, StreamSyncError, StreamSyncLimits, StreamSyncOutcome,
    processor_accept,
};
use stickleback::edition::{
    EditionChain, EditionError, EditionExt, EditionLimits, EditionOperation, EditionPolicy,
    VerifyingKey, edition_topic, verify_edition_chain,
};
use stickleback::{MunimentStore, OperationProcessor};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use transport::Alpn;
use transport::content::ContentSource;

use crate::content::{CONTENT_REQUEST, ContentAsk, ContentSession, serve_content};

pub const RELEASE_PROTOCOL: &str = "mere/release/v1";
pub const NOT_HELD: &str = "holder does not hold the log";

pub(crate) const VERSION: u8 = 1;
const READ_REQUEST: u8 = b'R';
const CATCH_UP_REQUEST: u8 = b'C';
const REFUSED: u8 = 0;
const FROM_HEAD: u8 = 1;
const FROM_START: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldHead {
    pub seq: u32,
    pub id: [u8; 32],
}

impl HeldHead {
    fn of(editions: &[EditionOperation]) -> Option<Self> {
        editions.last().map(|head| Self {
            seq: head.header.seq_num,
            id: *head.hash.as_bytes(),
        })
    }

    pub async fn read<St: AsyncRead + Unpin>(
        stream: &mut St,
        deadline: Duration,
    ) -> Result<Self, StreamSyncError> {
        let mut seq = [0u8; 4];
        let mut id = [0u8; 32];
        bounded(deadline, stream.read_exact(&mut seq)).await?;
        bounded(deadline, stream.read_exact(&mut id)).await?;
        Ok(Self {
            seq: u32::from_be_bytes(seq),
            id,
        })
    }
}

pub fn release_alpn() -> Alpn {
    Alpn::new(RELEASE_PROTOCOL)
}

pub fn key_alpn(key: &[u8; 32]) -> Alpn {
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    Alpn::new(&format!("{RELEASE_PROTOCOL}/{hex}"))
}

pub type EditionStore<B = MemoryBackend> = MunimentStore<B, EditionExt>;
pub(crate) type Processor<B = MemoryBackend> = OperationProcessor<B, EditionExt, EditionPolicy>;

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

pub struct ReadSession {
    pub(crate) key: [u8; 32],
    pub(crate) store: EditionStore,
    pub(crate) processor: Processor,
    pub(crate) held: Vec<EditionOperation>,
}

pub enum Pull {
    Log(ReadSession),
    Content(ContentSession),
}

impl StreamSession for Pull {
    async fn run<St>(
        self,
        stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        match self {
            Self::Log(session) => session.run(stream, limits).await,
            Self::Content(session) => session.run(stream, limits).await,
        }
    }
}

impl StreamSession for ReadSession {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let deadline = limits.deadline();
        let head = HeldHead::of(&self.held);
        let kind = if head.is_some() {
            CATCH_UP_REQUEST
        } else {
            READ_REQUEST
        };
        let mut request = vec![kind, VERSION];
        request.extend_from_slice(&self.key);
        if let Some(head) = head {
            request.extend_from_slice(&head.seq.to_be_bytes());
            request.extend_from_slice(&head.id);
        }
        bounded(deadline, async {
            stream.write_all(&request).await?;
            stream.flush().await
        })
        .await?;
        let mut reply = [0u8; 1];
        bounded(deadline, stream.read_exact(&mut reply)).await?;
        match (reply[0], head) {
            (FROM_HEAD, _) => {
                for edition in &self.held {
                    self.processor.process(edition).await.map_err(protocol)?;
                }
            },
            (FROM_START, Some(_)) => {},
            _ => return Err(protocol(NOT_HELD)),
        }
        StreamSync::<_, u64, EditionExt, _>::new(
            edition_topic(&self.key),
            self.store,
            processor_accept(self.processor),
        )
        .run(stream, limits)
        .await
    }
}

pub struct Holder<B = MemoryBackend> {
    store: EditionStore<B>,
    processor: Processor<B>,
}

impl<B: Backend + Clone + Send + Sync + 'static> Holder<B> {
    pub fn new(backend: B) -> Self {
        let store = EditionStore::new(backend);
        Self {
            processor: OperationProcessor::new(store.clone(), EditionPolicy::default()),
            store,
        }
    }

    pub fn store(&self) -> &EditionStore<B> {
        &self.store
    }

    pub async fn hold(&self, editions: &[stickleback::edition::EditionOperation]) -> usize {
        let mut stored = 0;
        for edition in editions {
            let kept = self.processor.process(edition).await;
            stored += usize::from(kept.is_ok_and(|outcome| outcome.inserted()));
        }
        stored
    }

    pub async fn chain(&self, key: &[u8; 32]) -> Result<Option<EditionChain>, EditionError> {
        chain_of(&self.store, key).await
    }

    pub async fn forget(&self, key: &[u8; 32]) -> usize {
        let Ok(Some(held)) = self.chain(key).await else {
            return 0;
        };
        let mut removed = 0;
        for operation in held.operations() {
            removed += usize::from(
                self.store
                    .delete_operation(&operation.hash)
                    .await
                    .unwrap_or(false),
            );
        }
        removed
    }

    pub fn session(&self) -> HolderSession<B> {
        HolderSession {
            store: self.store.clone(),
            content: None,
        }
    }
}

pub struct HolderSession<B = MemoryBackend> {
    store: EditionStore<B>,
    content: Option<Arc<dyn ContentSource>>,
}

impl<B: Backend + Clone + Send + Sync + 'static> StreamSession for HolderSession<B> {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let deadline = limits.deadline();
        let mut request = [0u8; 34];
        bounded(deadline, stream.read_exact(&mut request)).await?;
        let mut key = [0u8; 32];
        key.copy_from_slice(&request[2..]);
        let since = match (request[0], request[1]) {
            (READ_REQUEST, VERSION) => None,
            (CATCH_UP_REQUEST, VERSION) => Some(HeldHead::read(&mut stream, deadline).await?),
            (CONTENT_REQUEST, VERSION) => {
                let ask = ContentAsk::read(&mut stream, deadline).await?;
                let held = match &self.content {
                    Some(source) if names(&self.store, &key, &ask.digest).await => {
                        source.content(&ask.digest)
                    },
                    _ => None,
                };
                return serve_content(&mut stream, held.as_deref(), ask.offset, limits).await;
            },
            _ => return Err(protocol("not a release-log request")),
        };
        self.serve_key(stream, key, since, true, limits).await
    }
}

async fn names<B>(store: &EditionStore<B>, key: &[u8; 32], digest: &[u8; 32]) -> bool
where
    B: Backend + Clone + Send + Sync + 'static,
{
    chain_of(store, key)
        .await
        .ok()
        .flatten()
        .is_some_and(|chain| names_content(&chain, digest))
}

pub fn names_content(chain: &EditionChain, digest: &[u8; 32]) -> bool {
    chain
        .editions()
        .iter()
        .any(|edition| edition.body.content.digest() == *digest)
}

async fn chain_of<B>(
    store: &EditionStore<B>,
    key: &[u8; 32],
) -> Result<Option<EditionChain>, EditionError>
where
    B: Backend + Clone + Send + Sync + 'static,
{
    let Ok(author) = VerifyingKey::from_bytes(key) else {
        return Ok(None);
    };
    let held = store
        .get_log_entries(&author, &0u64, None, None)
        .await
        .map_err(|error| EditionError::Invalid(error.to_string()))?;
    let Some(held) = held else { return Ok(None) };
    let operations: Vec<EditionOperation> = held.into_iter().map(|(op, _)| op).collect();
    verify_edition_chain(key, &operations, EditionLimits::default()).map(Some)
}

impl<B: Backend + Clone + Send + Sync + 'static> HolderSession<B> {
    #[must_use]
    pub fn with_content(mut self, source: Arc<dyn ContentSource>) -> Self {
        self.content = Some(source);
        self
    }

    async fn contains(&self, key: &[u8; 32], head: HeldHead) -> bool {
        let Ok(author) = VerifyingKey::from_bytes(key) else {
            return false;
        };
        self.store
            .get_log_entries(&author, &0u64, None, None)
            .await
            .ok()
            .flatten()
            .is_some_and(|held| {
                held.iter().any(|(edition, _)| {
                    edition.header.seq_num == head.seq && *edition.hash.as_bytes() == head.id
                })
            })
    }

    pub async fn serve_key<St>(
        self,
        mut stream: St,
        key: [u8; 32],
        since: Option<HeldHead>,
        allowed: bool,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let deadline = limits.deadline();
        let held = allowed
            && match VerifyingKey::from_bytes(&key) {
                Ok(author) => self
                    .store
                    .get_latest_entry(&author, &0u64)
                    .await
                    .is_ok_and(|latest| latest.is_some()),
                Err(_) => false,
            };
        let reply = match since {
            _ if !held => REFUSED,
            Some(since) if !self.contains(&key, since).await => FROM_START,
            _ => FROM_HEAD,
        };
        bounded(deadline, async {
            stream.write_all(&[reply]).await?;
            stream.flush().await
        })
        .await?;
        if !held {
            return Ok(StreamSyncOutcome::default());
        }
        StreamSync::<_, u64, EditionExt, _>::new(edition_topic(&key), self.store, |_operation| {
            ready(false)
        })
        .run(stream, limits)
        .await
    }
}
