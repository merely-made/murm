// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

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

/// A registered logical target; never a client-supplied arbitrary address.
#[derive(Clone, Copy, Debug)]
pub struct RelayTarget {
    /// Target ID in this pool's policy.
    pub id: [u8; 32],
    /// Host-authorized carrier route for that target.
    pub peer: PeerID,
}

/// A client's fixed-size routing request, carried inside the secure session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelayRequest {
    /// Exact community pool.
    pub pool: [u8; 32],
    /// Registered target ID.
    pub target: [u8; 32],
}

/// Host authorization snapshot, refreshed while the flow is active.
#[derive(Clone, Copy, Debug)]
pub struct RelayGrant {
    /// Changes whenever any authority/route/limit affecting this grant changes.
    pub revision: [u8; 32],
    /// Current pool contribution's concurrent-flow ceiling.
    pub max_sessions: usize,
    /// Combined byte ceiling, intersected with the worker's own flow limit.
    pub max_bytes: u64,
    /// Combined forwarding rate allowed by the current contribution/use policy.
    pub bytes_per_second: u64,
    /// Monotonic authority/contribution/availability deadline.
    pub expires: Instant,
}

/// A reusable secure channel and its bounded Notochord admission gate.
///
/// `connect`, `accept` and `open` run over iroh, on its own proof; the `_on`
/// forms run on any [`RelayLeg`], secured as the leg is.
#[derive(Clone)]
pub struct RelayChannel {
    protocol: Alpn,
    gate: SetupGate,
    limits: SetupLimits,
}

impl RelayChannel {
    /// Create one channel per service; clones share pending setup capacity.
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

    /// Dial, secure and admit, keeping the setup lease and the outbound
    /// session's context.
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

    /// Dial and admit on one leg, returning the stream and the outbound
    /// session's context.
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

    /// Connect and complete secure admission to a registered recipient host
    /// over iroh.
    ///
    /// # Errors
    /// `Setup` on carrier, security or setup-budget failure; `Unauthorized` when refused.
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

    /// [`connect`](Self::connect) on any leg, secured as the leg is: on its
    /// carrier's own proof, or with Noise as the leg's key, the recipient
    /// proving `peer`.
    ///
    /// # Errors
    /// As [`Self::connect`].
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

    /// Accept an independently admitted recipient channel over iroh; the
    /// target still authenticates the final requester through the inner
    /// encrypted session.
    ///
    /// # Errors
    /// `Setup` on security or setup-budget failure; `Unauthorized` when the rule refuses.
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

    /// [`accept`](Self::accept) a session that arrived on `leg`, secured as
    /// the leg is.
    ///
    /// # Errors
    /// As [`Self::accept`].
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

    /// Open a relay stream over iroh. No application bytes are sent until
    /// its route is accepted.
    ///
    /// # Errors
    /// As [`Self::connect`], and `Unauthorized` when the relay refuses the route.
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

    /// [`open`](Self::open) on any leg, secured as the leg is; with Noise the
    /// relay must prove `peer`.
    ///
    /// # Errors
    /// As [`Self::open`].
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

/// A worker for one pool, with a carrier for the leg its clients reach it on
/// and one for the leg it dials its targets on (layer_map, phase Relay). It
/// opens no endpoint and spawns no tasks.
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
    /// Register the complete allow-list and inject the host's shared
    /// resources, with one carrier for both legs, on its own proof.
    ///
    /// # Errors
    /// `InvalidLimits` for invalid flow limits or an empty, duplicate or over-256 target list.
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
    /// Register the complete allow-list and inject the host's shared
    /// resources, with a leg for each side. What each leg's carrier reports
    /// the other side learns must pass the legs' rule.
    ///
    /// # Errors
    /// `InvalidLimits` for invalid flow limits or an empty, duplicate or
    /// over-256 target list; `HiddenToAddress` when one leg would hide this
    /// host from its peers and the other show them its address, or either
    /// could, and the owner has not allowed it.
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

    /// Admit, resolve a registered target and forward opaque bytes. The owner
    /// must refresh the authorization view; failure/expiry cancels active work.
    ///
    /// The legs' rule is read again for each flow: before the target is
    /// dialled, from the entry session's context and the target carrier's
    /// report, and after, from the target session's context. A session that
    /// reports nothing is read as its carrier reports.
    ///
    /// # Errors
    /// Refuses failed setup, unavailable authority/target, exhausted limits,
    /// a flow whose sessions break the legs' rule (`HiddenToAddress`) and
    /// interrupted forwarding.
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
