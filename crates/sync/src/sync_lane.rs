// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Catch-up sync over any carrier, set up through the shared security gate.
//!
//! A [`SyncLane`] is `murm-sync`'s carrier-neutral [`StreamSession`] behind the
//! shared gate's setup discipline: one reservation from the lane's
//! [`SetupGate`] before any untrusted byte, one deadline through
//! establishment and security, and a stream whose setup budgets last until the
//! owner admits the peer. The owner picks the profile by the method called:
//! native iroh security on the iroh carrier, Noise on every other ordered
//! carrier. The space host also takes the native profile on I2P, whose
//! streams carry their connection's proof. A profile that fails is a
//! refusal; nothing retries a weaker one.
//!
//! Session bounds come from the carrier. Each session's [`IngressContext`]
//! (the accepted session's ingress, or the outbound session's context) yields
//! [`StreamSyncLimits`] through [`StreamSyncLimits::for_carrier`], and the
//! owner's [`StreamSyncOverrides`] replace any derived value. A carrier that
//! says its stream may drop or reorder bytes is refused before setup begins,
//! with [`StreamSyncError::Unreliable`]. The setup deadline follows the same
//! facts: the lane's [`SetupLimits`] timeout is raised to the rate class's
//! floor ([`setup_timeout_for`](crate::setup_timeout_for)). A dial reads the
//! carrier's [`Transport::carrier_context`] for this, because its deadline
//! starts before the carrier opens a stream, and refuses an unreliable
//! carrier without dialing.
//!
//! The lane admits on what the channel proved: it hands `allow` the
//! authenticated peer and runs the session only if that returns true. The
//! session then ingests each operation through the caller's `accept` closure
//! (see [`processor_accept`](crate::processor_accept)), so a peer admitted here still cannot
//! write an operation the domain policy refuses.
//!
//! Addresses for Noise over TCP are explicit input. `NoiseListener`
//! (`transport::noise`, under its `mux` feature) is not used here: it holds
//! one connection per peer with yamux over it, set up through gates of its
//! own, where this lane secures one TCP stream per session.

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

/// Why a lane session did not complete.
#[derive(Debug, thiserror::Error)]
pub enum SyncLaneError {
    /// The setup gate or the selected security profile refused the session.
    #[error(transparent)]
    Setup(#[from] SetupError),
    /// The carrier could not open the stream.
    #[error(transparent)]
    Carrier(#[from] TransportError),
    /// The owner's `allow` rule refused the authenticated peer.
    #[error("peer refused by the lane owner")]
    Refused,
    /// The admitted session failed.
    #[error(transparent)]
    Sync(#[from] StreamSyncError),
}

type Secured<S> = (PreparedStream<S>, SessionSecurityFacts, SetupGuard);

/// A dialled session, admitted: its stream, the bounds its carrier gives,
/// the authenticated peer and the outbound session's context.
pub(crate) type Opened<S> = (PreparedStream<S>, StreamSyncLimits, PeerID, IngressContext);

/// One sync service: its protocol, setup limits and shared setup gate.
///
/// Keep one per service and clone it into accept loops. Clones share the gate,
/// so sessions still in setup on every carrier meet one ceiling.
#[derive(Clone, Debug)]
pub struct SyncLane {
    protocol: Alpn,
    gate: SetupGate,
    limits: SetupLimits,
    overrides: StreamSyncOverrides,
}

impl SyncLane {
    /// A lane for `protocol` with at most `max_pending` sessions in setup.
    /// Session bounds are derived from each carrier's facts.
    pub fn new(protocol: Alpn, max_pending: usize, limits: SetupLimits) -> Self {
        Self {
            protocol,
            gate: SetupGate::new(max_pending),
            limits,
            overrides: StreamSyncOverrides::default(),
        }
    }

    /// Replace derived session bounds with the owner's values. Fields left
    /// `None` keep what the carrier's facts give.
    #[must_use]
    pub fn with_overrides(mut self, overrides: StreamSyncOverrides) -> Self {
        self.overrides = overrides;
        self
    }

    /// The bounds a session on `context` runs with: derived from its carrier
    /// facts, then overridden by the owner.
    ///
    /// # Errors
    /// [`StreamSyncError::Unreliable`] when the carrier says the stream may
    /// drop or reorder; [`StreamSyncError::Limits`] when an override is out of
    /// range.
    pub fn limits_for(
        &self,
        context: &IngressContext,
    ) -> Result<StreamSyncLimits, StreamSyncError> {
        self.overrides.resolve(context)
    }

    /// Counter-only setup observations, shared by every clone.
    pub fn stats(&self) -> SetupStats {
        self.gate.stats()
    }

    /// The setup limits for a session on `context`: the lane's, with the
    /// deadline the carrier's rate class or the owner's override gives.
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

    /// Serve an accepted iroh session through native iroh security.
    /// After the local session finishes, allow one lane timeout for the dialer
    /// to finish its stream and close this connection normally.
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
        // Acknowledgement of our FIN only completes the sending half. The
        // dialer can still be applying operations and closing its own sink.
        // Keep the receive half and connection alive until the dialer releases them.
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

    /// Serve an accepted session on any ordered carrier through Noise,
    /// proving `key` as this end. Its ingress facts set the session bounds.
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

    /// Serve an established stream through Noise, proving `key` as this end.
    /// `ingress` is what the caller knows about the carrier: an accepted
    /// session's ingress, or [`IngressContext::noise`] for a socket from a TCP
    /// listener the caller owns.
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

    /// Dial `server` over iroh, require that endpoint, then sync.
    pub async fn dial_native(
        &self,
        carrier: &IrohTransport,
        server: PeerID,
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError> {
        let (stream, bounds, ..) = self.open_native(carrier, server).await?;
        Ok(session.run(stream, bounds).await?)
    }

    /// Dial and admit a session on the carrier's own proof, returning the
    /// stream, its bounds, the authenticated peer and the session's context.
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

    /// Dial `server` on any [`Transport`], run Noise as `key`, require the
    /// responder to prove `expected`, then sync.
    ///
    /// `expected` comes from whoever named the peer, not from the carrier: on
    /// Reticulum the destination identity and the Noise key differ.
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

    /// [`dial_noise`](Self::dial_noise) with the responder's Noise key optional.
    ///
    /// `None` encrypts and gates the stream without naming who answers. That is
    /// right when the bytes authenticate themselves, as a release log does
    /// against its key: a holder is any peer with a copy, and the reader has no
    /// key to expect.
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

    /// Dial, secure and admit a Noise session, returning the stream, the
    /// bounds its carrier gives and the authenticated peer. `graph`, when
    /// given, goes out before the handshake: it names the graph on a carrier
    /// several graphs share (layer_map, phase Radio keys).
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
        let guard = self.gate.reserve(&self.noise_policy(expected, &context))?;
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

    /// Run Noise as `key` over a stream the caller opened (an I2P or onion
    /// stream, for instance), optionally require the responder to prove
    /// `expected`, then sync. `context` is what the caller knows about the
    /// stream's carrier; it sets the session bounds.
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

    /// Dial a Noise-over-TCP peer at an address the caller supplies, require
    /// the responder to prove `expected`, then sync.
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

/// Derive an outbound session's bounds once its carrier has reported. A
/// refusal frees the lease before any byte is written.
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

/// Lift the setup limits on an outbound stream, returning the peer it
/// authenticated.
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

/// Apply the owner's rule and lift the setup limits. A refusal poisons the
/// stream and frees the lease.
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
