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
use transport::{Alpn, PeerID, Resolution, Transport};

use super::RelayError;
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
/// dials its targets on, with what its owner allows between them.
pub struct RelayLegs<E: Transport, T: Transport> {
    pub(crate) entry: RelayLeg<E>,
    pub(crate) target: RelayLeg<T>,
    allow_hidden_to_address: bool,
    one_carrier: bool,
}

impl<E: Transport, T: Transport> RelayLegs<E, T> {
    /// The entry leg and the target leg. A leg whose peers learn nothing
    /// that links to this host does not bridge to one whose peers learn its
    /// address until [`allow_hidden_to_address`](Self::allow_hidden_to_address).
    pub fn new(entry: RelayLeg<E>, target: RelayLeg<T>) -> Self {
        Self {
            entry,
            target,
            allow_hidden_to_address: false,
            one_carrier: false,
        }
    }

    /// The owner's setting: whether a leg that hides this host from its
    /// peers may bridge to one that shows them its address. Off by default.
    #[must_use]
    pub fn allow_hidden_to_address(mut self, allow: bool) -> Self {
        self.allow_hidden_to_address = allow;
        self
    }

    /// Refuse unless the owner allows it, when what the entry leg's peers
    /// learn and what the target leg's learn could link a hidden face of
    /// this host to its address. One carrier on both legs has one face.
    pub(crate) fn check(
        &self,
        entry: Option<Resolution>,
        target: Option<Resolution>,
    ) -> Result<(), RelayError> {
        if self.one_carrier || self.allow_hidden_to_address || !hidden_to_address(entry, target) {
            Ok(())
        } else {
            Err(RelayError::HiddenToAddress)
        }
    }

    /// What each leg's carrier reports before any session.
    pub(crate) fn reported(&self) -> (Option<Resolution>, Option<Resolution>) {
        (
            self.entry.carrier.carrier_context().resolution,
            self.target.carrier.carrier_context().resolution,
        )
    }
}

impl<C: Transport> RelayLegs<C, C> {
    /// One carrier, on its own proof, for both legs.
    pub(crate) fn one(carrier: Arc<C>) -> Self
    where
        C::Stream: NativeSecured,
    {
        Self {
            one_carrier: true,
            ..Self::new(
                RelayLeg::native(Arc::clone(&carrier)),
                RelayLeg::native(carrier),
            )
        }
    }
}

/// Whether one leg may hide this host from its peers while the other may
/// show its address. An unknown value may be either, so it never passes as
/// the value that would: two unknowns, or an unknown beside `Hidden` or
/// `NetworkAddress`, count as linking. `MeshPseudonym` links to nothing.
pub(crate) fn hidden_to_address(entry: Option<Resolution>, target: Option<Resolution>) -> bool {
    let may_hide = |side: Option<Resolution>| matches!(side, None | Some(Resolution::Hidden));
    let may_show =
        |side: Option<Resolution>| matches!(side, None | Some(Resolution::NetworkAddress));
    (may_hide(entry) && may_show(target)) || (may_hide(target) && may_show(entry))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Resolution::{Hidden, MeshPseudonym, NetworkAddress};

    #[test]
    fn a_hidden_leg_does_not_bridge_to_an_address_and_unknown_passes_as_neither() {
        let values = [
            None,
            Some(NetworkAddress),
            Some(MeshPseudonym),
            Some(Hidden),
        ];
        for entry in values {
            for target in values {
                // What some value of each unknown could make of the pair.
                let could = |side: Option<Resolution>| match side {
                    Some(value) => vec![value],
                    None => vec![NetworkAddress, MeshPseudonym, Hidden],
                };
                let expected = could(entry).iter().any(|e| {
                    could(target).iter().any(|t| {
                        matches!((e, t), (Hidden, NetworkAddress) | (NetworkAddress, Hidden))
                    })
                });
                assert_eq!(
                    hidden_to_address(entry, target),
                    expected,
                    "{entry:?} {target:?}"
                );
                assert_eq!(hidden_to_address(target, entry), expected, "symmetric");
            }
        }
        assert!(hidden_to_address(Some(Hidden), Some(NetworkAddress)));
        assert!(hidden_to_address(None, None));
        assert!(!hidden_to_address(Some(Hidden), Some(Hidden)));
        assert!(!hidden_to_address(
            Some(NetworkAddress),
            Some(NetworkAddress)
        ));
        assert!(!hidden_to_address(Some(Hidden), Some(MeshPseudonym)));
        assert!(!hidden_to_address(None, Some(MeshPseudonym)));
    }
}
