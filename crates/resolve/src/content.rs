use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use murm_sync::{StreamSession, StreamSyncError, StreamSyncLimits, StreamSyncOutcome};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use transport::content::{ContentReader, HeldContent, SLICE_BYTES};

use crate::wire::{NOT_HELD, VERSION, bounded, protocol};

pub const CONTENT_REQUEST: u8 = b'G';

const MAX_SLICE_FRAME: u32 = SLICE_BYTES as u32 + 64 * 1024;
const HEAD: usize = 1 + 1 + 32;

pub type SharedReader = Arc<Mutex<Option<ContentReader>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentAsk {
    pub digest: [u8; 32],
    pub offset: u64,
}

impl ContentAsk {
    pub async fn read<St: AsyncRead + Unpin>(
        stream: &mut St,
        deadline: Duration,
    ) -> Result<Self, StreamSyncError> {
        let mut digest = [0u8; 32];
        let mut offset = [0u8; 8];
        bounded(deadline, stream.read_exact(&mut digest)).await?;
        bounded(deadline, stream.read_exact(&mut offset)).await?;
        Ok(Self {
            digest,
            offset: u64::from_be_bytes(offset),
        })
    }
}

pub async fn send_slices<St: AsyncWrite + Unpin>(
    stream: &mut St,
    held: &HeldContent,
    mut offset: u64,
    limits: StreamSyncLimits,
) -> Result<(), StreamSyncError> {
    let mut sent = 0;
    while let Some(slice) = held.slice(offset) {
        let len = u32::try_from(slice.len()).map_err(protocol)?;
        if sent != 0 && sent + u64::from(len) > limits.max_session_bytes() {
            break;
        }
        bounded(limits.deadline(), async {
            stream.write_all(&len.to_be_bytes()).await?;
            stream.write_all(&slice).await?;
            stream.flush().await
        })
        .await?;
        sent += u64::from(len);
        offset += SLICE_BYTES;
    }
    bounded(limits.deadline(), async {
        stream.write_all(&[0; 4]).await?;
        stream.flush().await
    })
    .await
}

pub async fn receive_slices<St: AsyncRead + Unpin>(
    stream: &mut St,
    reader: &mut ContentReader,
    limits: StreamSyncLimits,
) -> Result<(), StreamSyncError> {
    loop {
        let mut len = [0u8; 4];
        bounded(limits.deadline(), stream.read_exact(&mut len)).await?;
        let len = u32::from_be_bytes(len);
        if len == 0 {
            return Ok(());
        }
        if len > MAX_SLICE_FRAME || reader.wanted().is_none() {
            return Err(protocol("content slice is out of bounds"));
        }
        let mut slice = vec![0u8; len as usize];
        bounded(limits.deadline(), stream.read_exact(&mut slice)).await?;
        reader.accept(&slice).map_err(protocol)?;
    }
}

pub async fn serve_content<St: AsyncWrite + Unpin>(
    stream: &mut St,
    held: Option<&HeldContent>,
    offset: u64,
    limits: StreamSyncLimits,
) -> Result<StreamSyncOutcome, StreamSyncError> {
    bounded(limits.deadline(), async {
        stream.write_all(&[u8::from(held.is_some())]).await?;
        stream.flush().await
    })
    .await?;
    if let Some(held) = held {
        send_slices(stream, held, offset, limits).await?;
    }
    Ok(StreamSyncOutcome::default())
}

pub struct ContentSession {
    key: [u8; 32],
    reader: SharedReader,
}

impl ContentSession {
    pub fn new(key: [u8; 32], reader: SharedReader) -> Self {
        Self { key, reader }
    }
}

pub fn lock_reader(reader: &SharedReader) -> std::sync::MutexGuard<'_, Option<ContentReader>> {
    reader.lock().unwrap_or_else(PoisonError::into_inner)
}

impl StreamSession for ContentSession {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let Some(mut reader) = lock_reader(&self.reader).take() else {
            return Err(protocol("content is already being read"));
        };
        let read = async {
            let Some(offset) = reader.wanted() else {
                return Ok(());
            };
            let mut request = Vec::with_capacity(HEAD + 40);
            request.extend_from_slice(&[CONTENT_REQUEST, VERSION]);
            request.extend_from_slice(&self.key);
            request.extend_from_slice(reader.digest());
            request.extend_from_slice(&offset.to_be_bytes());
            bounded(limits.deadline(), async {
                stream.write_all(&request).await?;
                stream.flush().await
            })
            .await?;
            let mut held = [0u8; 1];
            bounded(limits.deadline(), stream.read_exact(&mut held)).await?;
            if held[0] != 1 {
                return Err(protocol(NOT_HELD));
            }
            receive_slices(&mut stream, &mut reader, limits).await
        }
        .await;
        *lock_reader(&self.reader) = Some(reader);
        read.map(|()| StreamSyncOutcome::default())
    }
}
