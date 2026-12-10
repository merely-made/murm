// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

//! A pool, its rule, identities and limits shared by the relay's carrier
//! tests, and the two ends of a client's stream to a recipient: an outer
//! session through the relay, and Noise end to end inside it.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::time::Duration;

use identity::{IdentityProvider, InMemoryProvider};
use murm_relay::{
    Admission, Credentials, DeviceBudget, DeviceLimits, FlowLimits, RECIPIENT_PROTOCOL, RelayGrant,
};
use notochord::{
    LocalNetworkPolicy, NetworkId, ProfileRef, RequestedAction, RevocationLedger,
    SecureIdentityPolicy, ServiceAccess, ServiceRule, TrafficClass,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;
use transport::security::{PreparedStream, ServiceSecurityPolicy, SetupGate, SetupLimits};
use transport::{Alpn, PeerID};

pub const POOL: [u8; 32] = [41; 32];
pub const TARGET: [u8; 32] = [61; 32];
const PATH: &str = "/services/murm/relay";
const PROFILE: &str = "murm.relay.bridge";

pub fn identity(seed: u8) -> InMemoryProvider {
    InMemoryProvider::from_seed([seed; 32])
}

pub fn root(seed: u8) -> [u8; 32] {
    identity(seed).master_public_key().to_bytes()
}

pub fn id(seed: u8) -> PeerID {
    PeerID::from_bytes(&root(seed)).unwrap()
}

pub fn alpn(bytes: &[u8]) -> Alpn {
    Alpn::from_bytes(bytes.to_vec())
}

/// The pool's rule. A leg whose carrier proves no peer (Reticulum) admits
/// on the secure channel alone, so it cannot require a carrier identity.
pub fn policy(require_transport_identity: bool) -> LocalNetworkPolicy {
    let mut policy = LocalNetworkPolicy::closed(NetworkId(POOL));
    policy.accepted_profiles = vec![ProfileRef {
        id: PROFILE.into(),
        revision: 1,
    }];
    policy.services = BTreeMap::from([(
        PATH.into(),
        ServiceRule::new(
            ServiceAccess::Public,
            "mere.network",
            ["connect"],
            require_transport_identity,
            Some(16),
        ),
    )]);
    policy
}

pub fn credentials(provider: &InMemoryProvider) -> Credentials<'_, InMemoryProvider> {
    Credentials {
        identity: provider,
        network: NetworkId(POOL),
        profile: ProfileRef {
            id: PROFILE.into(),
            revision: 1,
        },
        action: RequestedAction {
            domain: "mere.network".into(),
            path: PATH.into(),
            action: "connect".into(),
        },
        class: TrafficClass::Interactive,
        nonce: identity::Ed25519Keypair::generate().public_key().to_bytes(),
        delegations: vec![],
    }
}

pub fn admission<'a>(
    policy: &'a LocalNetworkPolicy,
    ledger: &'a RevocationLedger,
) -> Admission<'a> {
    Admission {
        policy,
        ledger,
        identity: SecureIdentityPolicy::MatchCarrierWhenPresent,
        now_ms: 10,
        active_sessions: 0,
    }
}

pub fn budget() -> DeviceBudget {
    DeviceBudget::new(DeviceLimits {
        max_pending: 8,
        max_sessions: 2,
        max_bytes: 1_048_576,
        bytes_per_second: 1_048_576,
    })
    .unwrap()
}

pub fn flow() -> FlowLimits {
    FlowLimits {
        max_sessions: 2,
        max_bytes: 65_536,
        bytes_per_second: 65_536,
        buffer_bytes: 1024,
        lifetime: Duration::from_secs(60),
        authority_interval: Duration::from_millis(50),
    }
}

/// Setup limits wide enough for a Reticulum dial on the target leg, which
/// runs inside the entry session's setup.
pub fn setup() -> SetupLimits {
    SetupLimits {
        timeout: Duration::from_secs(30),
        ..SetupLimits::default()
    }
}

pub fn grant() -> RelayGrant {
    RelayGrant {
        revision: [1; 32],
        max_sessions: 2,
        max_bytes: 65_536,
        bytes_per_second: 65_536,
        expires: Instant::now() + Duration::from_secs(60),
    }
}

/// Run Noise end to end as the client inside the relayed stream, expecting
/// the recipient to prove `recipient`'s key.
pub async fn inner_initiator<S: AsyncRead + AsyncWrite + Unpin>(
    outer: S,
    client: u8,
    recipient: u8,
) -> PreparedStream<S> {
    let policy = ServiceSecurityPolicy::noise(
        alpn(RECIPIENT_PROTOCOL),
        Some(id(recipient)),
        SetupLimits::default(),
    );
    let (stream, _, guard) = SetupGate::new(1)
        .noise_initiator(identity(client).master_keypair(), outer, &policy)
        .await
        .expect("end-to-end Noise as the client");
    guard.admitted().unwrap();
    stream
}

/// Run Noise end to end as the recipient, expecting `client`'s key, then
/// echo every byte until the client closes.
pub async fn echo<S: AsyncRead + AsyncWrite + Unpin>(outer: S, recipient: u8, client: u8) {
    let policy = ServiceSecurityPolicy::noise(
        alpn(RECIPIENT_PROTOCOL),
        Some(id(client)),
        SetupLimits::default(),
    );
    let Ok((mut stream, _, guard)) = SetupGate::new(1)
        .noise_responder(identity(recipient).master_keypair(), outer, &policy)
        .await
    else {
        return;
    };
    if guard.admitted().is_err() {
        return;
    }
    let mut buffer = [0; 1024];
    while let Ok(count) = stream.read(&mut buffer).await {
        if count == 0
            || stream.write_all(&buffer[..count]).await.is_err()
            || stream.flush().await.is_err()
        {
            break;
        }
    }
    let _ = stream.shutdown().await;
}

/// Write `payload` and read it back.
pub async fn round_trip<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, payload: &[u8]) {
    stream.write_all(payload).await.unwrap();
    stream.flush().await.unwrap();
    let mut received = vec![0; payload.len()];
    stream.read_exact(&mut received).await.unwrap();
    assert_eq!(received, payload);
}
