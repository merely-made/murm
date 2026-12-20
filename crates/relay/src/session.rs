use super::leg::{RelayLeg, RelayLegs, Security};
use super::{DeviceBudget, FlowLimits, RECIPIENT_PROTOCOL, RELAY_PROTOCOL, RelayError};
use super::{budget::PoolBudget, channel};
use crate::{Admission, Credentials};
use identity::IdentityProvider;
use notochord::AdmittedPrincipal;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;
use transport::security::{NativeSecured, PreparedStream, SetupGate, SetupGuard, SetupLimits};
use transport::{
    AcceptedSession, Alpn, IngressContext, IrohStream, IrohTransport, PeerID, Transport,
};

#[derive(Clone, Copy, Debug)]
pub struct RelayTarget {
    pub id: [u8; 32],
    pub peer: PeerID,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelayRequest {
    pub pool: [u8; 32],
    pub target: [u8; 32],
}

#[derive(Clone, Copy, Debug)]
pub struct RelayGrant {
    pub revision: [u8; 32],
    pub max_sessions: usize,
    pub max_bytes: u64,
    pub bytes_per_second: u64,
    pub expires: Instant,
}

#[derive(Clone)]
pub struct RelayChannel {
    protocol: Alpn,
    gate: SetupGate,
    limits: SetupLimits,
}

impl RelayChannel {
    pub fn new(protocol: &[u8], max_pending: usize, limits: SetupLimits) -> Self {
        Self {
            protocol: Alpn::from_bytes(protocol.to_vec()),
            gate: SetupGate::new(max_pending),
            limits,
        }
    }

    fn shared(protocol: &[u8], gate: SetupGate, limits: SetupLimits) -> Self {
        Self {
            protocol: Alpn::from_bytes(protocol.to_vec()),
            gate,
            limits,
        }
    }

    async fn connect_pending<C: Transport, I: IdentityProvider>(
        &self,
        carrier: &C,
        security: Security<'_, C::Stream>,
        peer: PeerID,
        credentials: Credentials<'_, I>,
    ) -> Result<(PreparedStream<C::Stream>, SetupGuard, IngressContext), RelayError> {
        let policy = security.policy(self.protocol.clone(), Some(peer), self.limits.clone());
        let guard = self.gate.reserve(&policy).map_err(|_| RelayError::Setup)?;
        let outbound = guard
            .run(carrier.connect_session(peer, self.protocol.clone()))
            .await
            .map_err(|_| RelayError::Setup)?
            .map_err(|_| RelayError::Setup)?;
        let binding = outbound.proof_binding();
        let context = outbound.context;
        let secured = security
            .initiate(guard, outbound.stream)
            .await
            .map_err(|_| RelayError::Setup)?;
        let (stream, guard) = channel::initiate(secured, binding, credentials).await?;
        Ok((stream, guard, context))
    }

    pub(crate) async fn connect_leg<C: Transport, I: IdentityProvider>(
        &self,
        leg: &RelayLeg<C>,
        peer: PeerID,
        credentials: Credentials<'_, I>,
    ) -> Result<(PreparedStream<C::Stream>, IngressContext), RelayError> {
        let (stream, guard, context) = self
            .connect_pending(&**leg.carrier(), leg.security(), peer, credentials)
            .await?;
        guard.admitted().map_err(|_| RelayError::Setup)?;
        Ok((stream, context))
    }

    pub async fn connect<I: IdentityProvider>(
        &self,
        carrier: &IrohTransport,
        peer: PeerID,
        credentials: Credentials<'_, I>,
    ) -> Result<PreparedStream<IrohStream>, RelayError> {
        let (stream, guard, _) = self
            .connect_pending(carrier, Security::native(), peer, credentials)
            .await?;
        guard.admitted().map_err(|_| RelayError::Setup)?;
        Ok(stream)
    }

    pub async fn connect_on<C: Transport, I: IdentityProvider>(
        &self,
        leg: &RelayLeg<C>,
        peer: PeerID,
        credentials: Credentials<'_, I>,
    ) -> Result<PreparedStream<C::Stream>, RelayError> {
        Ok(self.connect_leg(leg, peer, credentials).await?.0)
    }

    pub(crate) async fn accept_pending<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        security: Security<'_, S>,
        accepted: AcceptedSession<S>,
        admission: Admission<'_>,
    ) -> Result<(PreparedStream<S>, AdmittedPrincipal, SetupGuard), RelayError> {
        let (stream, facts) = accepted.into_session();
        let policy = security.policy(self.protocol.clone(), None, self.limits.clone());
        let guard = self.gate.reserve(&policy).map_err(|_| RelayError::Setup)?;
        let secured = security
            .respond(guard, stream)
            .await
            .map_err(|_| RelayError::Setup)?;
        channel::admit(secured, &facts, admission).await
    }

    pub async fn accept(
        &self,
        accepted: AcceptedSession<IrohStream>,
        admission: Admission<'_>,
    ) -> Result<(PreparedStream<IrohStream>, AdmittedPrincipal), RelayError> {
        let (stream, principal, guard) = self
            .accept_pending(Security::native(), accepted, admission)
            .await?;
        guard.admitted().map_err(|_| RelayError::Setup)?;
        Ok((stream, principal))
    }

    pub async fn accept_on<C: Transport>(
        &self,
        leg: &RelayLeg<C>,
        accepted: AcceptedSession<C::Stream>,
        admission: Admission<'_>,
    ) -> Result<(PreparedStream<C::Stream>, AdmittedPrincipal), RelayError> {
        let (stream, principal, guard) = self
            .accept_pending(leg.security(), accepted, admission)
            .await?;
        guard.admitted().map_err(|_| RelayError::Setup)?;
        Ok((stream, principal))
    }

    pub async fn open<I: IdentityProvider>(
        &self,
        carrier: &IrohTransport,
        peer: PeerID,
        credentials: Credentials<'_, I>,
        request: RelayRequest,
    ) -> Result<PreparedStream<IrohStream>, RelayError> {
        self.open_with(carrier, Security::native(), peer, credentials, request)
            .await
    }

    pub async fn open_on<C: Transport, I: IdentityProvider>(
        &self,
        leg: &RelayLeg<C>,
        peer: PeerID,
        credentials: Credentials<'_, I>,
        request: RelayRequest,
    ) -> Result<PreparedStream<C::Stream>, RelayError> {
        self.open_with(&**leg.carrier(), leg.security(), peer, credentials, request)
            .await
    }

    async fn open_with<C: Transport, I: IdentityProvider>(
        &self,
        carrier: &C,
        security: Security<'_, C::Stream>,
        peer: PeerID,
        credentials: Credentials<'_, I>,
        request: RelayRequest,
    ) -> Result<PreparedStream<C::Stream>, RelayError> {
        let (mut stream, guard, _) = self
            .connect_pending(carrier, security, peer, credentials)
            .await?;
        channel::request(&mut stream, &guard, request).await?;
        guard.admitted().map_err(|_| RelayError::Setup)?;
        Ok(stream)
    }
}

pub struct RelayService<E: Transport = IrohTransport, T: Transport = IrohTransport> {
    pool: [u8; 32],
    targets: BTreeMap<[u8; 32], PeerID>,
    legs: RelayLegs<E, T>,
    budget: PoolBudget,
    entry: RelayChannel,
    target_channel: RelayChannel,
}

impl<C: Transport> RelayService<C, C>
where
    C::Stream: NativeSecured,
{
    pub fn new(
        pool: [u8; 32],
        targets: Vec<RelayTarget>,
        carrier: Arc<C>,
        device: DeviceBudget,
        flow: FlowLimits,
        setup: SetupLimits,
    ) -> Result<Self, RelayError> {
        Self::bridge(pool, targets, RelayLegs::one(carrier), device, flow, setup)
    }
}

impl<E: Transport, T: Transport> RelayService<E, T> {
    pub fn bridge(
        pool: [u8; 32],
        targets: Vec<RelayTarget>,
        legs: RelayLegs<E, T>,
        device: DeviceBudget,
        flow: FlowLimits,
        setup: SetupLimits,
    ) -> Result<Self, RelayError> {
        flow.validate()?;
        let count = targets.len();
        let targets: BTreeMap<_, _> = targets.into_iter().map(|t| (t.id, t.peer)).collect();
        if targets.len() != count || count == 0 || count > 256 {
            return Err(RelayError::InvalidLimits);
        }
        let (entry, target) = legs.reported();
        legs.check(entry, target)?;
        Ok(Self {
            pool,
            targets,
            legs,
            entry: RelayChannel::shared(RELAY_PROTOCOL, device.setup(), setup.clone()),
            target_channel: RelayChannel::shared(RECIPIENT_PROTOCOL, device.setup(), setup),
            budget: PoolBudget::new(device, flow)?,
        })
    }

    pub async fn serve<I, F>(
        &self,
        accepted: AcceptedSession<E::Stream>,
        admission: Admission<'_>,
        target_credentials: Credentials<'_, I>,
        authorize: F,
    ) -> Result<(), RelayError>
    where
        I: IdentityProvider,
        F: Fn(&AdmittedPrincipal, &RelayRequest) -> Option<RelayGrant>,
    {
        let (entry_reported, target_reported) = self.legs.reported();
        let entry_learns = accepted.ingress.resolution.or(entry_reported);
        self.legs.check(entry_learns, target_reported)?;
        let (mut inbound, principal, guard) = self
            .entry
            .accept_pending(self.legs.entry.security(), accepted, admission)
            .await?;
        let request = channel::read_request(&mut inbound, &guard).await?;
        if request.pool != self.pool {
            return Err(RelayError::Unauthorized);
        }
        let target = self
            .targets
            .get(&request.target)
            .ok_or(RelayError::Unauthorized)?;
        let granted = authorize(&principal, &request)
            .filter(|g| g.expires > Instant::now())
            .ok_or(RelayError::Unauthorized)?;
        let active = self.budget.reserve(granted)?;
        let reservation = &active.forwarding;
        let flow_deadline = granted
            .expires
            .min(reservation.started + reservation.limits.lifetime);
        let (outbound, target_context) = tokio::time::timeout_at(
            flow_deadline,
            guard.run(self.target_channel.connect_leg(
                &self.legs.target,
                *target,
                target_credentials,
            )),
        )
        .await
        .map_err(|_| RelayError::Unauthorized)?
        .map_err(|_| RelayError::Setup)??;
        self.legs.check(
            entry_learns,
            target_context.resolution.or_else(|| self.legs.reported().1),
        )?;
        let current = authorize(&principal, &request).ok_or(RelayError::Unauthorized)?;
        if current.revision != granted.revision
            || current.max_sessions < granted.max_sessions
            || current.expires <= Instant::now()
            || Instant::now() >= flow_deadline
            || current.max_bytes < granted.max_bytes
            || current.bytes_per_second < granted.bytes_per_second
        {
            return Err(RelayError::Unauthorized);
        }
        channel::ready(&mut inbound, &guard).await?;
        guard.admitted().map_err(|_| RelayError::Setup)?;
        super::pump::forward(inbound, outbound, reservation, granted, || {
            authorize(&principal, &request)
        })
        .await
    }
}
