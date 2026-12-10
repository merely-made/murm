// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

//! What a relay leg admits with, and what it presents when it dials.

use identity::IdentityProvider;
use insigne::delegation::SignedDelegationCertificate;
use notochord::{
    LocalNetworkPolicy, NetworkId, ProfileRef, RequestedAction, RevocationLedger,
    SecureIdentityPolicy, TrafficClass,
};

/// Everything the owner's rule needs to decide one session.
///
/// Bundled because these always travel together, and a service that serves
/// many sessions builds it once per accept loop rather than threading five
/// arguments through every call. Carrier facts are not here: they come off
/// the accepted session, never from the caller.
pub struct Admission<'a> {
    /// The owner's local policy.
    pub policy: &'a LocalNetworkPolicy,
    /// Revocations this node has folded.
    pub ledger: &'a RevocationLedger,
    /// How the channel's proved key must relate to the hello's subject. The
    /// owner selects it; nothing a peer sends can.
    pub identity: SecureIdentityPolicy,
    /// The caller's clock, in milliseconds.
    pub now_ms: u64,
    /// Live sessions already admitted under this action's rule.
    pub active_sessions: u32,
}

/// Who is dialing, and under what invitation.
///
/// The hello is issued once the channel exists, because a v2 proof signs that
/// channel's binding; a hello made in advance would have nothing to sign.
pub struct Credentials<'a, I: IdentityProvider> {
    /// The subject's custody provider; no key is kept here.
    pub identity: &'a I,
    /// The invited network.
    pub network: NetworkId,
    /// The requested profile.
    pub profile: ProfileRef,
    /// The service action asked for.
    pub action: RequestedAction,
    /// The traffic class asked for.
    pub class: TrafficClass,
    /// A fresh admission nonce.
    pub nonce: [u8; 32],
    /// The invitation chain, sent only inside the secured channel.
    pub delegations: Vec<SignedDelegationCertificate>,
}
