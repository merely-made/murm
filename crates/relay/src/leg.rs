use std::sync::Arc;

use identity::Ed25519Keypair;
use tokio::io::{AsyncRead, AsyncWrite};
use transport::security::{
    NativeSecured, ServiceSecurityPolicy, SetupError, SetupGuard, SetupLimits,
};
use transport::{Alpn, PeerID, Resolution, Transport};

use super::RelayError;
use super::channel::Secured;

type NativeFn<S> = fn(SetupGuard, S) -> Result<Secured<S>, SetupError>;

pub(crate) enum Security<'a, S> {
    Native(NativeFn<S>),
    Noise(&'a Ed25519Keypair),
}

impl<S> Clone for Security<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Security<'_, S> {}

impl<S: AsyncRead + AsyncWrite + Unpin> Security<'_, S> {
    pub(crate) fn native() -> Self
    where
        S: NativeSecured,
    {
        Self::Native(SetupGuard::native::<S>)
    }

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

pub struct RelayLeg<C: Transport> {
    carrier: Arc<C>,
    security: LegSecurity<C::Stream>,
}

impl<C: Transport> RelayLeg<C> {
    pub fn native(carrier: Arc<C>) -> Self
    where
        C::Stream: NativeSecured,
    {
        Self {
            carrier,
            security: LegSecurity::Native(SetupGuard::native::<C::Stream>),
        }
    }

    pub fn noise(carrier: Arc<C>, key: Ed25519Keypair) -> Self {
        Self {
            carrier,
            security: LegSecurity::Noise(key),
        }
    }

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

pub struct RelayLegs<E: Transport, T: Transport> {
    pub(crate) entry: RelayLeg<E>,
    pub(crate) target: RelayLeg<T>,
    allow_hidden_to_address: bool,
    one_carrier: bool,
}

impl<E: Transport, T: Transport> RelayLegs<E, T> {
    pub fn new(entry: RelayLeg<E>, target: RelayLeg<T>) -> Self {
        Self {
            entry,
            target,
            allow_hidden_to_address: false,
            one_carrier: false,
        }
    }

    #[must_use]
    pub fn allow_hidden_to_address(mut self, allow: bool) -> Self {
        self.allow_hidden_to_address = allow;
        self
    }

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

    pub(crate) fn reported(&self) -> (Option<Resolution>, Option<Resolution>) {
        (
            self.entry.carrier.carrier_context().resolution,
            self.target.carrier.carrier_context().resolution,
        )
    }
}

impl<C: Transport> RelayLegs<C, C> {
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
