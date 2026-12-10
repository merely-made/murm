// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

//! A relay leg: one carrier and the security its sessions run (layer_map,
//! phase Relay).
//!
//! A native leg takes the carrier's own proof (iroh, and I2P, whose
//! connection ran Noise once); a Noise leg runs Noise as the relay's key
//! inside every stream (Reticulum). The choice is made where the leg is
//! built, while the carrier's stream type is known, so the relay that holds
//! the leg never names it.

use std::sync::Arc;

use identity::Ed25519Keypair;
use tokio::io::{AsyncRead, AsyncWrite};
use transport::security::{
    NativeSecured, ServiceSecurityPolicy, SetupError, SetupGuard, SetupLimits,
};
use transport::{Alpn, PeerID, Transport};

use super::channel::Secured;

/// Native security over streams of type `S`, taken where `S: NativeSecured`.
type NativeFn<S> = fn(SetupGuard, S) -> Result<Secured<S>, SetupError>;

/// How a session on one leg is secured, borrowed for one setup.
pub(crate) enum Security<'a, S> {
    /// The carrier's own evidence, through the gate's native mode.
    Native(NativeFn<S>),
    /// Noise inside the stream, proving this key.
    Noise(&'a Ed25519Keypair),
}

impl<S> Clone for Security<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Security<'_, S> {}

impl<S: AsyncRead + AsyncWrite + Unpin> Security<'_, S> {
    /// Native security, for a carrier whose streams carry their own proof.
    pub(crate) fn native() -> Self
    where
        S: NativeSecured,
    {
        Self::Native(SetupGuard::native::<S>)
    }

    /// The owner's policy for one setup in this mode.
    pub(crate) fn policy(
        self,
        protocol: Alpn,
        expected: Option<PeerID>,
        limits: SetupLimits,
    ) -> ServiceSecurityPolicy {
        match self {
            Self::Native(_) => ServiceSecurityPolicy::native(protocol, expected, limits),
            Self::Noise(_) => ServiceSecurityPolicy::noise(protocol, expected, limits),
        }
    }

    /// Secure a stream this end opened.
    pub(crate) async fn initiate(
        self,
        guard: SetupGuard,
        stream: S,
    ) -> Result<Secured<S>, SetupError> {
        match self {
            Self::Native(secure) => secure(guard, stream),
            Self::Noise(key) => guard.noise_initiator(key, stream).await,
        }
    }

    /// Secure a stream the other end opened.
    pub(crate) async fn respond(
        self,
        guard: SetupGuard,
        stream: S,
    ) -> Result<Secured<S>, SetupError> {
        match self {
            Self::Native(secure) => secure(guard, stream),
            Self::Noise(key) => guard.noise_responder(key, stream).await,
        }
    }
}

enum LegSecurity<S> {
    Native(NativeFn<S>),
    Noise(Ed25519Keypair),
}

/// One carrier of a relay, and how its sessions are secured.
pub struct RelayLeg<C: Transport> {
    carrier: Arc<C>,
    security: LegSecurity<C::Stream>,
}

impl<C: Transport> RelayLeg<C> {
    /// A leg on the carrier's own proof: iroh's TLS exporter, or an I2P
    /// connection's Noise handshake. A carrier whose streams prove no peer
    /// does not compile here.
    pub fn native(carrier: Arc<C>) -> Self
    where
        C::Stream: NativeSecured,
    {
        Self {
            carrier,
            security: LegSecurity::Native(SetupGuard::native::<C::Stream>),
        }
    }

    /// A leg that runs Noise inside the carrier's streams, proving `key`.
    /// On a target leg the target must prove the key its
    /// [`RelayTarget::peer`](crate::RelayTarget::peer) names.
    pub fn noise(carrier: Arc<C>, key: Ed25519Keypair) -> Self {
        Self {
            carrier,
            security: LegSecurity::Noise(key),
        }
    }

    /// The leg's carrier.
    pub fn carrier(&self) -> &Arc<C> {
        &self.carrier
    }

    pub(crate) fn security(&self) -> Security<'_, C::Stream> {
        match &self.security {
            LegSecurity::Native(secure) => Security::Native(*secure),
            LegSecurity::Noise(key) => Security::Noise(key),
        }
    }
}

/// The two legs of a relay: the one its clients reach it on, and the one it
/// dials its targets on.
pub struct RelayLegs<E: Transport, T: Transport> {
    pub(crate) entry: RelayLeg<E>,
    pub(crate) target: RelayLeg<T>,
}

impl<E: Transport, T: Transport> RelayLegs<E, T> {
    /// The entry leg and the target leg.
    pub fn new(entry: RelayLeg<E>, target: RelayLeg<T>) -> Self {
        Self { entry, target }
    }
}
