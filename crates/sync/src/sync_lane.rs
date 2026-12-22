use std::net::SocketAddr;

use identity::Ed25519Keypair;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use transport::security::{
    NativeSecured, PreparedStream, ServiceSecurityPolicy, SessionSecurityFacts, SetupError,
    SetupGate, SetupGuard, SetupLimits, SetupStats,
};
use transport::{
    AcceptedSession, Alpn, IngressContext, IrohStream, IrohTransport, PeerID, Transport,
    TransportError,
};

mod spaces;

pub(crate) use self::spaces::Named;
pub use self::spaces::{SPACE_SYNC_PROTOCOL, public_space_alpn, space_sync_alpn};

use crate::{
    StreamSession, StreamSyncError, StreamSyncLimits, StreamSyncOutcome, StreamSyncOverrides,
};

#[derive(Debug, thiserror::Error)]
pub enum SyncLaneError {
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error(transparent)]
    Carrier(#[from] TransportError),
    #[error("peer refused by the lane owner")]
    Refused,
    #[error(transparent)]
    Sync(#[from] StreamSyncError),
}

type Secured<S> = (PreparedStream<S>, SessionSecurityFacts, SetupGuard);

pub(crate) type Opened<S> = (PreparedStream<S>, StreamSyncLimits, PeerID, IngressContext);

#[derive(Clone, Debug)]
pub struct SyncLane {
    protocol: Alpn,
    gate: SetupGate,
    limits: SetupLimits,
    overrides: StreamSyncOverrides,
}

impl SyncLane {
    pub fn new(protocol: Alpn, max_pending: usize, limits: SetupLimits) -> Self {
        Self {
            protocol,
            gate: SetupGate::new(max_pending),
            limits,
            overrides: StreamSyncOverrides::default(),
        }
    }

    #[must_use]
    pub fn with_overrides(mut self, overrides: StreamSyncOverrides) -> Self {
        self.overrides = overrides;
        self
    }

    pub fn limits_for(
        &self,
        context: &IngressContext,
    ) -> Result<StreamSyncLimits, StreamSyncError> {
        self.overrides.resolve(context)
    }

    pub fn stats(&self) -> SetupStats {
        self.gate.stats()
    }

    pub fn setup_for(&self, context: &IngressContext) -> SetupLimits {
        SetupLimits {
            timeout: self.overrides.setup_timeout(context, self.limits.timeout),
            ..self.limits.clone()
        }
    }

    fn noise_policy(
        &self,
        expected: Option<PeerID>,
        context: &IngressContext,
    ) -> ServiceSecurityPolicy {
        ServiceSecurityPolicy::noise(self.protocol.clone(), expected, self.setup_for(context))
    }

    pub async fn serve_native(
        &self,
        accepted: AcceptedSession<IrohStream>,
        allow: impl FnOnce(PeerID) -> bool,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError> {
        let bounds = self.limits_for(&accepted.ingress)?;
        let setup = self.setup_for(&accepted.ingress);
        let close_wait = setup.timeout;
        let policy = ServiceSecurityPolicy::native(self.protocol.clone(), None, setup);
        let connection = accepted.stream.connection().clone();
        let secured = self.gate.reserve(&policy)?.native(accepted.into_stream())?;
        let mut stream = admit(secured, allow)?;
        let outcome = session.run(&mut stream, bounds).await?;
        let close = tokio::time::timeout(close_wait, connection.closed())
            .await
            .map_err(|_| StreamSyncError::Deadline)?;
        match close {
            iroh::endpoint::ConnectionError::ApplicationClosed(reason)
                if reason.error_code.into_inner() == 0 =>
            {
                Ok(outcome)
            },
            other => Err(TransportError::Io(other.into()).into()),
        }
    }

    pub async fn serve_noise_accepted<S>(
        &self,
        key: &Ed25519Keypair,
        accepted: AcceptedSession<S>,
        allow: impl FnOnce(PeerID) -> bool,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let ingress = accepted.ingress;
        self.serve_noise(key, accepted.into_stream(), &ingress, allow, session)
            .await
    }

    pub async fn serve_noise<S>(
        &self,
        key: &Ed25519Keypair,
        stream: S,
        ingress: &IngressContext,
        allow: impl FnOnce(PeerID) -> bool,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let bounds = self.limits_for(ingress)?;
        let secured = self
            .gate
            .noise_responder(key, stream, &self.noise_policy(None, ingress))
            .await?;
        Ok(session.run(admit(secured, allow)?, bounds).await?)
    }

    pub async fn dial_native(
        &self,
        carrier: &IrohTransport,
        server: PeerID,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError> {
        let (stream, bounds, ..) = self.open_native(carrier, server).await?;
        Ok(session.run(stream, bounds).await?)
    }

    async fn open_native<T>(
        &self,
        carrier: &T,
        server: PeerID,
    ) -> Result<Opened<T::Stream>, SyncLaneError>
    where
        T: Transport,
        T::Stream: NativeSecured,
    {
        let context = carrier.carrier_context();
        self.limits_for(&context)?;
        let policy = ServiceSecurityPolicy::native(
            self.protocol.clone(),
            Some(server),
            self.setup_for(&context),
        );
        let guard = self.gate.reserve(&policy)?;
        let outbound = guard
            .run(carrier.connect_session(server, self.protocol.clone()))
            .await??;
        let (bounds, guard) = bounds_or_refuse(self.limits_for(&outbound.context), guard)?;
        let secured = guard.native(outbound.stream)?;
        let (stream, peer) = admit_peer(secured)?;
        Ok((stream, bounds, peer, outbound.context))
    }

    pub async fn dial_noise<T: Transport>(
        &self,
        carrier: &T,
        server: PeerID,
        key: &Ed25519Keypair,
        expected: PeerID,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError> {
        self.dial_noise_any(carrier, server, key, Some(expected), session)
            .await
    }

    pub async fn dial_noise_any<T: Transport>(
        &self,
        carrier: &T,
        server: PeerID,
        key: &Ed25519Keypair,
        expected: Option<PeerID>,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError> {
        let (stream, bounds, ..) = self
            .open_noise(carrier, server, key, expected, None)
            .await?;
        Ok(session.run(stream, bounds).await?)
    }

    async fn open_noise<T: Transport>(
        &self,
        carrier: &T,
        server: PeerID,
        key: &Ed25519Keypair,
        expected: Option<PeerID>,
        graph: Option<&[u8; 32]>,
    ) -> Result<Opened<T::Stream>, SyncLaneError> {
        let context = carrier.carrier_context();
        self.limits_for(&context)?;
        let policy = ServiceSecurityPolicy::noise(
            self.protocol.clone(),
            expected,
            SetupLimits {
                timeout: self.overrides.dial_timeout(&context, self.limits.timeout),
                ..self.limits.clone()
            },
        );
        let guard = self.gate.reserve(&policy)?;
        let mut outbound = guard
            .run(carrier.connect_session(server, self.protocol.clone()))
            .await??;
        let (bounds, guard) = bounds_or_refuse(self.limits_for(&outbound.context), guard)?;
        if let Some(frame) = graph {
            let stream = &mut outbound.stream;
            let sent = guard
                .run(async move {
                    stream.write_all(frame).await?;
                    stream.flush().await
                })
                .await?;
            if let Err(error) = sent {
                guard.refused();
                return Err(TransportError::Io(error).into());
            }
        }
        let secured = guard.noise_initiator(key, outbound.stream).await?;
        let (stream, peer) = admit_peer(secured)?;
        Ok((stream, bounds, peer, outbound.context))
    }

    pub async fn dial_noise_stream<S>(
        &self,
        stream: S,
        context: &IngressContext,
        key: &Ed25519Keypair,
        expected: Option<PeerID>,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let bounds = self.limits_for(context)?;
        let guard = self.gate.reserve(&self.noise_policy(expected, context))?;
        let secured = guard.noise_initiator(key, stream).await?;
        Ok(session.run(admit(secured, |_| true)?, bounds).await?)
    }

    pub async fn dial_noise_tcp(
        &self,
        addr: SocketAddr,
        key: &Ed25519Keypair,
        expected: PeerID,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError> {
        let context = IngressContext::noise();
        let bounds = self.limits_for(&context)?;
        let guard = self
            .gate
            .reserve(&self.noise_policy(Some(expected), &context))?;
        let tcp = guard
            .run(TcpStream::connect(addr))
            .await?
            .map_err(|error| TransportError::Backend(format!("connect: {error}")))?;
        let secured = guard.noise_initiator(key, tcp).await?;
        Ok(session.run(admit(secured, |_| true)?, bounds).await?)
    }
}

fn bounds_or_refuse(
    bounds: Result<StreamSyncLimits, StreamSyncError>,
    guard: SetupGuard,
) -> Result<(StreamSyncLimits, SetupGuard), SyncLaneError> {
    match bounds {
        Ok(bounds) => Ok((bounds, guard)),
        Err(error) => {
            guard.refused();
            Err(error.into())
        },
    }
}

fn admit_peer<S>(
    (stream, facts, guard): Secured<S>,
) -> Result<(PreparedStream<S>, PeerID), SyncLaneError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(peer) = facts.peer() else {
        guard.refused();
        return Err(SetupError::Security.into());
    };
    guard.admitted()?;
    Ok((stream, peer))
}

fn admit<S>(
    (stream, facts, guard): Secured<S>,
    allow: impl FnOnce(PeerID) -> bool,
) -> Result<PreparedStream<S>, SyncLaneError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(peer) = facts.peer() else {
        guard.refused();
        return Err(SetupError::Security.into());
    };
    if !allow(peer) {
        guard.refused();
        return Err(SyncLaneError::Refused);
    }
    guard.admitted()?;
    Ok(stream)
}
