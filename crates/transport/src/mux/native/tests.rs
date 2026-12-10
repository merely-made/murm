// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A mux stream's native evidence, over two muxes on a pipe.

use std::sync::Arc;
use std::time::Duration;

use identity::Ed25519Keypair;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::super::connection::Handle;
use super::super::{Mux, MuxStream, Queues, queues};
use super::*;
use crate::security::{ServiceSecurityPolicy, SetupError, SetupGate, SetupLimits};
use crate::{AcceptedSession, Alpn, IngressContext, PeerID, RateClass};

const A: &str = "mere/mux-native-a/v1";
const B: &str = "mere/mux-native-b/v1";

fn keypair(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

fn id(seed: u8) -> PeerID {
    PeerID::from_public_key(keypair(seed).public_key())
}

/// One side of a piped connection: its mux and the queue it accepts `A` on.
struct Side {
    mux: Arc<Mux>,
    queues: Queues,
}

fn side(seed: u8) -> Side {
    let (inbound, queues) = queues(vec![Alpn::new(A)], IngressContext::noise());
    let mux = Mux::new(
        Arc::new(keypair(seed)),
        inbound,
        Some(RateClass::Constrained),
        SetupLimits::default(),
    );
    Side { mux, queues }
}

/// `dialler` dials `acceptor` over a pipe.
async fn connect(dialler: &Side, acceptor: &Side, expected: PeerID) -> Handle {
    let (left, right) = tokio::io::duplex(64 * 1024);
    assert!(Mux::admit(&Arc::downgrade(&acceptor.mux), right));
    dialler
        .mux
        .dial(std::future::ready(Ok(left)), Some(expected))
        .await
        .unwrap()
}

/// The far end of `opened`, which `peer` accepts: a byte each way pairs them.
async fn far_end(opened: &mut MuxStream, peer: &Side, mark: u8) -> AcceptedSession<MuxStream> {
    opened.write_all(&[mark]).await.unwrap();
    opened.flush().await.unwrap();
    let mut accepted = peer.queues.accept(&Alpn::new(A)).await.unwrap();
    assert_eq!(accepted.stream.read_u8().await.unwrap(), mark);
    accepted
}

/// A stream the acceptor opens back on the connection `dialler` made, once
/// the acceptor holds it, and its far end.
async fn open_back(acceptor: &Side, dialler: &Side) -> (MuxStream, AcceptedSession<MuxStream>) {
    for _ in 0..500 {
        if let Some(mut back) = acceptor.mux.reuse(id(40), &Alpn::new(A)).await.unwrap() {
            let far = far_end(&mut back, dialler, 3).await;
            return (back, far);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the acceptor holds the connection");
}

/// The binding spelled out apart from the code that makes it.
fn expected(hash: &[u8; 32], id: u32, protocol: &str) -> [u8; 32] {
    let mut input = Vec::new();
    input.extend_from_slice(&65u16.to_be_bytes());
    input.extend_from_slice(b"mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519/yamux-stream");
    input.extend_from_slice(&1u16.to_be_bytes());
    input.extend_from_slice(hash);
    input.extend_from_slice(&id.to_be_bytes());
    input.extend_from_slice(&(protocol.len() as u16).to_be_bytes());
    input.extend_from_slice(protocol.as_bytes());
    Sha256::digest(&input).into()
}

/// Layer map phase Once, done-condition 3: a stream's native facts carry its
/// connection's handshake hash, bound to the stream, with the stream's
/// opener as initiator; Notochord accepts a hello on the stream it was
/// signed for and on no other.
#[tokio::test]
async fn a_streams_native_facts_bind_its_connections_handshake_hash_and_the_stream() {
    let (dialler, acceptor) = (side(40), side(41));
    let handle = connect(&dialler, &acceptor, id(41)).await;
    let alpn = Alpn::new(A);
    let mut out = Vec::new();
    let mut inn = Vec::new();
    for mark in [1, 2] {
        let mut opened = dialler.mux.stream(&handle, &alpn).await.unwrap();
        inn.push(far_end(&mut opened, &acceptor, mark).await);
        out.push(opened);
    }
    let (back, back_far) = open_back(&acceptor, &dialler).await;

    let hash = *out[0].handshake().handshake_hash();
    assert_eq!(back.handshake().handshake_hash(), &hash, "one connection");
    let mut bindings = Vec::new();
    for (near, far) in out.iter().zip(&inn) {
        let (near_facts, far_facts) = (
            near.native_channel_facts().unwrap(),
            far.stream.native_channel_facts().unwrap(),
        );
        assert_eq!(near_facts.binding(), far_facts.binding());
        assert_eq!(
            near_facts.binding(),
            &expected(&hash, near.yamux_id(), A),
            "the binding is the connection's hash bound to this stream"
        );
        assert_eq!(near_facts.profile(), MUX_STREAM_PROFILE);
        for facts in [&near_facts, &far_facts] {
            assert_eq!((facts.initiator(), facts.responder()), (id(40), id(41)));
        }
        assert_eq!((near_facts.peer(), far_facts.peer()), (id(41), id(40)));
        bindings.push(*near_facts.binding());
    }
    // The stream the acceptor opened names it as the initiator, on both ends,
    // as the dialler's acceptance record names it as the peer.
    let (back_facts, back_far_facts) = (
        back.native_channel_facts().unwrap(),
        back_far.stream.native_channel_facts().unwrap(),
    );
    assert_eq!(back_far.peer, Some(id(41)));
    for facts in [&back_facts, &back_far_facts] {
        assert_eq!((facts.initiator(), facts.responder()), (id(41), id(40)));
    }
    assert_eq!(back_facts.binding(), back_far_facts.binding());
    assert_eq!(back_facts.binding(), &expected(&hash, back.yamux_id(), A));
    bindings.push(*back_facts.binding());
    assert!(bindings.iter().all(|binding| binding != &hash));
    assert!(bindings[0] != bindings[1] && bindings[1] != bindings[2] && bindings[0] != bindings[2]);

    // The first stream of another connection has the same id and protocol,
    // and another binding: the handshake hash is in it.
    let (other_dialler, other_acceptor) = (side(40), side(41));
    let other = connect(&other_dialler, &other_acceptor, id(41)).await;
    let first = other_dialler.mux.stream(&other, &alpn).await.unwrap();
    assert_eq!(first.yamux_id(), out[0].yamux_id());
    assert_ne!(
        first.native_channel_facts().unwrap().binding(),
        &bindings[0]
    );

    // The gate admits each stream on those facts, and nothing else.
    let gate = SetupGate::new(8);
    let policy = |protocol: &str, peer| {
        ServiceSecurityPolicy::native(Alpn::new(protocol), peer, SetupLimits::default())
    };
    let wrong_protocol = gate.reserve(&policy(B, None)).unwrap().native(first);
    assert!(matches!(
        wrong_protocol,
        Err(SetupError::PeerOrProtocolMismatch)
    ));
    let mut secured = Vec::new();
    let pairs = out.into_iter().zip(inn).chain([(back, back_far)]);
    for (index, (near, far)) in pairs.enumerate() {
        // Who holds each end: the dialler opened the first two.
        let (near_id, far_id) = if index < 2 {
            (id(40), id(41))
        } else {
            (id(41), id(40))
        };
        assert_eq!(near.peer(), far_id);
        // The near end proved the far one: expecting any other is refused.
        let wrong_peer = gate
            .reserve(&policy(A, Some(near_id)))
            .unwrap()
            .native(near);
        assert!(matches!(
            wrong_peer,
            Err(SetupError::PeerOrProtocolMismatch)
        ));
        #[cfg(feature = "notochord")]
        let carrier = far.session_facts();
        let (_, far_security, guard) = gate
            .reserve(&policy(A, Some(near_id)))
            .unwrap()
            .native(far.stream)
            .unwrap();
        assert_eq!(far_security.peer(), Some(near_id));
        guard.admitted().unwrap();
        #[cfg(feature = "notochord")]
        secured.push((carrier, far_security));
        #[cfg(not(feature = "notochord"))]
        secured.push(far_security);
    }
    assert_eq!(gate.pending(), 0);

    #[cfg(feature = "notochord")]
    a_hello_verifies_on_its_own_stream_only(&secured, &bindings[0]);
    #[cfg(not(feature = "notochord"))]
    assert_eq!(secured.len(), 3);
}

/// Notochord binds each admitted stream's channel, with the carrier's
/// initiator as the secure one, and a hello signed for the first stream
/// verifies on it and not on the second, on the same connection.
#[cfg(feature = "notochord")]
fn a_hello_verifies_on_its_own_stream_only(
    secured: &[(
        notochord::SessionFacts,
        crate::security::SessionSecurityFacts,
    )],
    binding: &[u8; 32],
) {
    use identity::InMemoryProvider;
    use notochord::{
        NetworkId, ProfileRef, ProofBinding, RequestedAction, SessionHello, TrafficClass,
    };
    let bound: Vec<_> = secured
        .iter()
        .map(|(carrier, security)| {
            let channel = security.secure_channel_facts().unwrap();
            assert_eq!(channel.profile, MUX_STREAM_PROFILE);
            assert_eq!(channel.version, MUX_STREAM_PROFILE_VERSION);
            assert!(channel.is_valid());
            assert_eq!(
                carrier.authenticated_initiator,
                Some(channel.initiator),
                "the carrier's initiator is the secure initiator"
            );
            carrier.secure_proof_binding(&channel)
        })
        .collect();
    assert_eq!(bound[0].secure_channel.handshake_hash, binding.to_vec());
    let signed = ProofBinding::initiator(A.as_bytes(), Some(id(40).to_bytes()), None)
        .with_secure_channel(bound[0].secure_channel.clone());
    let hello = SessionHello::issue_secure(
        &InMemoryProvider::from_seed([40; 32]),
        NetworkId([3; 32]),
        ProfileRef {
            id: "mere.base".into(),
            revision: 1,
        },
        RequestedAction {
            domain: "mere.network".into(),
            path: "/test".into(),
            action: "read".into(),
        },
        TrafficClass::Interactive,
        [4; 32],
        &signed,
        vec![],
    )
    .unwrap();
    assert!(hello.verify_secure_proof(&bound[0]), "its own stream");
    assert!(
        !hello.verify_secure_proof(&bound[1]),
        "another stream on the same connection"
    );
}
