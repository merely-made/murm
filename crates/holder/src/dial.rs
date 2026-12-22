use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use identity::Ed25519Keypair;
use muniment::MemoryBackend;
use murm_resolve::{EditionStore, Holder, Local, key_alpn, release_alpn};
use murm_sync::sync_lane::{SyncLane, SyncLaneError};
use murm_sync::{StreamSession, StreamSync, StreamSyncError, StreamSyncLimits, StreamSyncOutcome};
use stickleback::edition::{EditionChain, EditionExt, edition_topic};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use transport::content::HeldContent;
use transport::security::SetupLimits;
use transport::{Alpn, IrohTransport, PeerID, Transport};

use crate::ack::{ACK_LEN, Ack};
use crate::deposit::{DepositSession, Deposited};
use crate::service::{ACK_REQUEST, PUSH_REQUEST, bounded};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Peer(PeerID),
    NoiseTcp(SocketAddr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HolderTarget {
    pub holder: PeerID,
    pub reach: Reach,
}

#[derive(Debug, thiserror::Error)]
pub enum DialError {
    #[error("no enabled carrier reaches this holder")]
    NoCarrier,
    #[error(transparent)]
    Lane(#[from] SyncLaneError),
    #[error("holder does not hold the log")]
    NotHeld,
    #[error("holder refused the content")]
    ContentRefused,
    #[error("holder sent no usable acknowledgement")]
    NoAck,
}

pub(crate) type Slot = Arc<Mutex<Option<Option<Ack>>>>;

pub struct AckSession {
    key: [u8; 32],
    challenge: [u8; 32],
    slot: Slot,
}

impl AckSession {
    pub(crate) fn new(key: [u8; 32], challenge: [u8; 32]) -> (Self, Slot) {
        let slot = Slot::default();
        (
            Self {
                key,
                challenge,
                slot: slot.clone(),
            },
            slot,
        )
    }
}

impl StreamSession for AckSession {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let deadline = limits.deadline();
        let mut request = vec![ACK_REQUEST, 1];
        request.extend_from_slice(&self.key);
        request.extend_from_slice(&self.challenge);
        bounded(deadline, async {
            stream.write_all(&request).await?;
            stream.flush().await
        })
        .await?;
        let mut status = [0u8; 1];
        bounded(deadline, stream.read_exact(&mut status)).await?;
        let reply = if status[0] == 1 {
            let mut bytes = [0u8; ACK_LEN];
            bounded(deadline, stream.read_exact(&mut bytes)).await?;
            Ack::decode(&bytes).ok()
        } else {
            None
        };
        *self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reply);
        Ok(StreamSyncOutcome::default())
    }
}

pub struct PushSession {
    key: [u8; 32],
    store: EditionStore,
    refused: Refusal,
}

pub(crate) type Refusal = Arc<Mutex<bool>>;

impl PushSession {
    pub(crate) async fn new(chain: &EditionChain, key: [u8; 32]) -> (Self, Refusal) {
        let offer = Holder::new(MemoryBackend::new());
        offer.hold(chain.operations()).await;
        let refused = Refusal::default();
        (
            Self {
                key,
                store: offer.store().clone(),
                refused: refused.clone(),
            },
            refused,
        )
    }
}

impl StreamSession for PushSession {
    async fn run<St>(
        self,
        mut stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let deadline = limits.deadline();
        let mut request = vec![PUSH_REQUEST, 1];
        request.extend_from_slice(&self.key);
        bounded(deadline, async {
            stream.write_all(&request).await?;
            stream.flush().await
        })
        .await?;
        let mut status = [0u8; 1];
        bounded(deadline, stream.read_exact(&mut status)).await?;
        if status[0] != 1 {
            *self
                .refused
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            return Ok(StreamSyncOutcome::default());
        }
        StreamSync::<_, u64, EditionExt, _>::new(
            edition_topic(&self.key),
            self.store,
            |_operation| std::future::ready(false),
        )
        .run(stream, limits)
        .await
    }
}

pub enum Errand {
    Ack(AckSession),
    Push(PushSession),
    Deposit(DepositSession),
}

impl StreamSession for Errand {
    async fn run<St>(
        self,
        stream: St,
        limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        match self {
            Self::Ack(session) => session.run(stream, limits).await,
            Self::Push(session) => session.run(stream, limits).await,
            Self::Deposit(session) => session.run(stream, limits).await,
        }
    }
}

pub trait Dial {
    fn name(&self) -> &'static str;
    fn handles(&self, reach: &Reach) -> bool;
    fn run<'a>(
        &'a self,
        target: &'a HolderTarget,
        key: [u8; 32],
        errand: Errand,
    ) -> Local<'a, Result<(), DialError>>;
}

pub(crate) async fn ask(
    dialer: &dyn Dial,
    target: &HolderTarget,
    key: [u8; 32],
    challenge: [u8; 32],
) -> Result<Ack, DialError> {
    let (session, slot) = AckSession::new(key, challenge);
    dialer.run(target, key, Errand::Ack(session)).await?;
    answer(&slot)
}

pub(crate) async fn offer(
    dialer: &dyn Dial,
    target: &HolderTarget,
    key: [u8; 32],
    chain: &EditionChain,
) -> Result<(), DialError> {
    let (session, refused) = PushSession::new(chain, key).await;
    dialer.run(target, key, Errand::Push(session)).await?;
    let refused = *refused
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if refused {
        return Err(DialError::NotHeld);
    }
    Ok(())
}

pub(crate) async fn deposit(
    dialer: &dyn Dial,
    target: &HolderTarget,
    key: [u8; 32],
    content: &Arc<HeldContent>,
) -> Result<(), DialError> {
    let rounds = content.len() / transport::content::SLICE_BYTES + 1;
    for _ in 0..rounds {
        let (session, slot) = DepositSession::new(key, content.clone());
        dialer.run(target, key, Errand::Deposit(session)).await?;
        let deposited = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        match deposited {
            Some(Deposited::Kept) => return Ok(()),
            Some(Deposited::Partly) => {},
            Some(Deposited::Refused) | None => break,
        }
    }
    Err(DialError::ContentRefused)
}

fn lane(alpn: Alpn) -> SyncLane {
    SyncLane::new(alpn, 4, SetupLimits::default())
}

fn answer(slot: &Slot) -> Result<Ack, DialError> {
    match slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        Some(Some(ack)) => Ok(ack),
        Some(None) => Err(DialError::NotHeld),
        None => Err(DialError::NoAck),
    }
}

pub struct TransportDialer<T> {
    name: &'static str,
    transport: T,
    noise_key: Ed25519Keypair,
    per_key_alpn: bool,
}

impl<T: Transport> TransportDialer<T> {
    pub fn new(name: &'static str, transport: T, noise_key: Ed25519Keypair) -> Self {
        Self {
            name,
            transport,
            noise_key,
            per_key_alpn: false,
        }
    }

    #[must_use]
    pub fn per_key_alpn(mut self) -> Self {
        self.per_key_alpn = true;
        self
    }
}

impl<T: Transport> Dial for TransportDialer<T> {
    fn name(&self) -> &'static str {
        self.name
    }

    fn handles(&self, reach: &Reach) -> bool {
        matches!(reach, Reach::Peer(_))
    }

    fn run<'a>(
        &'a self,
        target: &'a HolderTarget,
        key: [u8; 32],
        errand: Errand,
    ) -> Local<'a, Result<(), DialError>> {
        Box::pin(async move {
            let Reach::Peer(peer) = target.reach else {
                return Err(DialError::NoCarrier);
            };
            let alpn = if self.per_key_alpn {
                key_alpn(&key)
            } else {
                release_alpn()
            };
            lane(alpn)
                .dial_noise_any(
                    &self.transport,
                    peer,
                    &self.noise_key,
                    Some(target.holder),
                    errand,
                )
                .await?;
            Ok(())
        })
    }
}

pub struct NoiseTcpDialer {
    noise_key: Ed25519Keypair,
}

impl NoiseTcpDialer {
    pub fn new(noise_key: Ed25519Keypair) -> Self {
        Self { noise_key }
    }
}

impl Dial for NoiseTcpDialer {
    fn name(&self) -> &'static str {
        "noise+tcp"
    }

    fn handles(&self, reach: &Reach) -> bool {
        matches!(reach, Reach::NoiseTcp(_))
    }

    fn run<'a>(
        &'a self,
        target: &'a HolderTarget,
        _key: [u8; 32],
        errand: Errand,
    ) -> Local<'a, Result<(), DialError>> {
        Box::pin(async move {
            let Reach::NoiseTcp(addr) = target.reach else {
                return Err(DialError::NoCarrier);
            };
            lane(release_alpn())
                .dial_noise_tcp(addr, &self.noise_key, target.holder, errand)
                .await?;
            Ok(())
        })
    }
}

pub struct IrohDialer {
    carrier: Arc<IrohTransport>,
}

impl IrohDialer {
    pub fn new(carrier: Arc<IrohTransport>) -> Self {
        Self { carrier }
    }
}

impl Dial for IrohDialer {
    fn name(&self) -> &'static str {
        "iroh"
    }

    fn handles(&self, reach: &Reach) -> bool {
        matches!(reach, Reach::Peer(_))
    }

    fn run<'a>(
        &'a self,
        target: &'a HolderTarget,
        _key: [u8; 32],
        errand: Errand,
    ) -> Local<'a, Result<(), DialError>> {
        Box::pin(async move {
            let Reach::Peer(peer) = target.reach else {
                return Err(DialError::NoCarrier);
            };
            lane(release_alpn())
                .dial_native(&self.carrier, peer, errand)
                .await?;
            Ok(())
        })
    }
}
