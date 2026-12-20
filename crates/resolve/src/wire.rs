use std::future::ready;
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

pub const RELEASE_PROTOCOL: &str = "mere/release/v1";
pub const NOT_HELD: &str = "holder does not hold the log";

const MAGIC: [u8; 2] = [b'R', 1];

pub fn release_alpn() -> Alpn {
    Alpn::new(RELEASE_PROTOCOL)
}

pub fn key_alpn(key: &[u8; 32]) -> Alpn {
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    Alpn::new(&format!("{RELEASE_PROTOCOL}/{hex}"))
}

pub type EditionStore<B = MemoryBackend> = MunimentStore<B, EditionExt>;
pub(crate) type Processor<B = MemoryBackend> = OperationProcessor<B, EditionExt, EditionPolicy>;

fn protocol(what: impl ToString) -> StreamSyncError {
    StreamSyncError::Protocol(what.to_string())
}

async fn bounded<T>(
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
        let mut request = [0u8; 34];
        request[..2].copy_from_slice(&MAGIC);
        request[2..].copy_from_slice(&self.key);
        bounded(deadline, async {
            stream.write_all(&request).await?;
            stream.flush().await
        })
        .await?;
        let mut reply = [0u8; 1];
        bounded(deadline, stream.read_exact(&mut reply)).await?;
        if reply[0] != 1 {
            return Err(protocol(NOT_HELD));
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

    pub async fn hold(&self, editions: &[stickleback::edition::EditionOperation]) -> usize {
        let mut stored = 0;
        for edition in editions {
            let kept = self.processor.process(edition).await;
            stored += usize::from(kept.is_ok_and(|outcome| outcome.inserted()));
        }
        stored
    }

    pub async fn chain(&self, key: &[u8; 32]) -> Result<Option<EditionChain>, EditionError> {
        let Ok(author) = VerifyingKey::from_bytes(key) else {
            return Ok(None);
        };
        let held = self
            .store
            .get_log_entries(&author, &0u64, None, None)
            .await
            .map_err(|error| EditionError::Invalid(error.to_string()))?;
        let Some(held) = held else { return Ok(None) };
        let operations: Vec<EditionOperation> = held.into_iter().map(|(op, _)| op).collect();
        verify_edition_chain(key, &operations, EditionLimits::default()).map(Some)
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
        }
    }
}

pub struct HolderSession<B = MemoryBackend> {
    store: EditionStore<B>,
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
        if request[..2] != MAGIC {
            return Err(protocol("not a release-log request"));
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&request[2..]);
        self.serve_key(stream, key, true, limits).await
    }
}

impl<B: Backend + Clone + Send + Sync + 'static> HolderSession<B> {
    pub async fn serve_key<St>(
        self,
        mut stream: St,
        key: [u8; 32],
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
        bounded(deadline, async {
            stream.write_all(&[u8::from(held)]).await?;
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
