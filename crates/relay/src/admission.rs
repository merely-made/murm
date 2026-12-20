use identity::IdentityProvider;
use insigne::delegation::SignedDelegationCertificate;
use notochord::{
    LocalNetworkPolicy, NetworkId, ProfileRef, RequestedAction, RevocationLedger,
    SecureIdentityPolicy, TrafficClass,
};

pub struct Admission<'a> {
    pub policy: &'a LocalNetworkPolicy,
    pub ledger: &'a RevocationLedger,
    pub identity: SecureIdentityPolicy,
    pub now_ms: u64,
    pub active_sessions: u32,
}

pub struct Credentials<'a, I: IdentityProvider> {
    pub identity: &'a I,
    pub network: NetworkId,
    pub profile: ProfileRef,
    pub action: RequestedAction,
    pub class: TrafficClass,
    pub nonce: [u8; 32],
    pub delegations: Vec<SignedDelegationCertificate>,
}
