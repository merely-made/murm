use std::sync::{Arc, Mutex, PoisonError};

use muniment::Backend;
use murm_resolve::{receive_slices, send_slices};
use murm_sync::{StreamSession, StreamSyncError, StreamSyncLimits, StreamSyncOutcome};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use transport::content::HeldContent;

use crate::content::ContentStore;
use crate::service::{bounded, protocol};

pub(crate) const DEPOSIT_REQUEST: u8 = b'D';

const REFUSED: u8 = 0;
const KEPT: u8 = 1;
const SEND: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Deposited {
    Refused,
    Kept,
    Partly,
}

pub(crate) type DepositSlot = Arc<Mutex<Option<Deposited>>>;

pub struct DepositSession {
    key: [u8; 32],
    content: Arc<HeldContent>,
    slot: DepositSlot,
}

impl DepositSession {
    pub(crate) fn new(key: [u8; 32], content: Arc<HeldContent>) -> (Self, DepositSlot) {
        let slot = DepositSlot::default();
        let session = Self {
            key,
            content,
            slot: slot.clone(),
        };
        (session, slot)
    }
}

impl StreamSession for DepositSession {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let deadline = limits.deadline();
        let mut request = vec![DEPOSIT_REQUEST, 1];
        request.extend_from_slice(&self.key);
        request.extend_from_slice(&self.content.digest());
        request.extend_from_slice(&self.content.len().to_be_bytes());
        bounded(deadline, async {
            stream.write_all(&request).await?;
            stream.flush().await
        })
        .await?;
        let mut status = [0u8; 1];
        bounded(deadline, stream.read_exact(&mut status)).await?;
        if status[0] == SEND {
            let mut offset = [0u8; 8];
            bounded(deadline, stream.read_exact(&mut offset)).await?;
            let offset = u64::from_be_bytes(offset);
            send_slices(&mut stream, &self.content, offset, limits).await?;
            bounded(deadline, stream.read_exact(&mut status)).await?;
        }
        let deposited = match status[0] {
            REFUSED => Deposited::Refused,
            KEPT => Deposited::Kept,
            SEND => Deposited::Partly,
            _ => return Err(protocol("holder sent an unknown deposit reply")),
        };
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(deposited);
        Ok(StreamSyncOutcome::default())
    }
}

pub(crate) struct Offer<'a> {
    pub(crate) log: [u8; 32],
    pub(crate) chain: Option<&'a stickleback::edition::EditionChain>,
    pub(crate) budget: u64,
}

pub(crate) async fn take_deposit<B, St>(
    store: &ContentStore<B>,
    offer: Offer<'_>,
    stream: &mut St,
    limits: StreamSyncLimits,
) -> Result<StreamSyncOutcome, StreamSyncError>
where
    B: Backend,
    St: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = limits.deadline();
    let mut digest = [0u8; 32];
    let mut size = [0u8; 8];
    bounded(deadline, stream.read_exact(&mut digest)).await?;
    bounded(deadline, stream.read_exact(&mut size)).await?;
    let size = u64::from_be_bytes(size);
    let done = Ok(StreamSyncOutcome::default());
    let Some(chain) = offer.chain else {
        reply(stream, REFUSED, limits).await?;
        return done;
    };
    if store.has(&offer.log, &digest).await.map_err(protocol)? {
        reply(stream, KEPT, limits).await?;
        return done;
    }
    let room = store.room(&offer.log, chain, &digest, offer.budget).await;
    let room = room.map_err(protocol)?;
    if room == 0 || size > room {
        reply(stream, REFUSED, limits).await?;
        return done;
    }
    let mut reader = store.take_partial(&offer.log, digest, room);
    let received = async {
        bounded(deadline, async {
            stream.write_all(&[SEND]).await?;
            let offset = reader.wanted().unwrap_or(size);
            stream.write_all(&offset.to_be_bytes()).await?;
            stream.flush().await
        })
        .await?;
        receive_slices(stream, &mut reader, limits).await
    }
    .await;
    if reader.wanted().is_some() {
        store.put_partial(offer.log, reader);
        received?;
        reply(stream, SEND, limits).await?;
        return done;
    }
    let bytes = reader.finish().unwrap_or_default();
    let kept = store.keep(&offer.log, chain, bytes, offer.budget).await;
    let kept = kept.map_err(protocol)?;
    received?;
    reply(stream, if kept { KEPT } else { REFUSED }, limits).await?;
    done
}

async fn reply<St: AsyncWrite + Unpin>(
    stream: &mut St,
    status: u8,
    limits: StreamSyncLimits,
) -> Result<(), StreamSyncError> {
    bounded(limits.deadline(), async {
        stream.write_all(&[status]).await?;
        stream.flush().await
    })
    .await
}
