// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! rust-libp2p's libp2p-noise as the reference for Murm's Noise handshake
//! (carriers_under_iroh D3, layer_map Noise).
//!
//! Each test runs one side on `transport::noise` and the other on
//! libp2p-noise, over an in-memory pipe, in both roles. libp2p-noise is driven
//! through its connection-upgrade traits, as a libp2p swarm drives it after
//! multistream-select has chosen `/noise`; no multistream-select runs here.
//!
//! What follows the handshake is Murm's: the initiator's protocol declaration
//! (a 2-byte big-endian length and the protocol name, inside the session).
//! The libp2p side writes or reads it as ordinary application bytes. Then
//! data crosses both ways, more than one Noise message each way, so each
//! side's framing and splitting is read by the other.

use futures::{AsyncReadExt as _, AsyncWriteExt as _};
use libp2p_core::upgrade::{InboundConnectionUpgrade, OutboundConnectionUpgrade};
use libp2p_identity::{Keypair, PeerId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::compat::TokioAsyncReadCompatExt;

use identity::Ed25519Keypair;
use transport::noise::{
    NOISE_PARAMS, NOISE_PROFILE_VERSION, secure_initiator_with_facts, secure_responder_with_facts,
};
use transport::{Alpn, PeerID};

/// Larger than one Noise message from either implementation: libp2p-noise
/// puts at most 64,511 plaintext bytes in a message, Murm 65,519.
const DATA_BYTES: usize = 150_000;

fn seed(byte: u8) -> [u8; 32] {
    [byte; 32]
}

/// The same Ed25519 identity, held by each implementation.
fn libp2p_keys(seed: [u8; 32]) -> Keypair {
    Keypair::ed25519_from_bytes(seed).expect("a 32-byte Ed25519 seed")
}

fn murm_keys(seed: [u8; 32]) -> Ed25519Keypair {
    Ed25519Keypair::from_seed(seed)
}

fn data(from: u8) -> Vec<u8> {
    (0..DATA_BYTES).map(|at| (at % 251) as u8 ^ from).collect()
}

/// Murm's protocol declaration, as the bytes a libp2p peer sends or reads.
fn declaration(alpn: &Alpn) -> Vec<u8> {
    let mut bytes = u16::try_from(alpn.len()).unwrap().to_be_bytes().to_vec();
    bytes.extend_from_slice(alpn.as_bytes());
    bytes
}

/// The `PeerID` Murm proves for `seed`, as the 32 raw Ed25519 key bytes
/// libp2p-noise decoded from Murm's handshake payload.
fn libp2p_view_of(seed: [u8; 32]) -> PeerId {
    libp2p_keys(seed).public().to_peer_id()
}

/// Murm's view of a libp2p identity: the Ed25519 key inside its `PeerId`.
fn murm_view_of(seed: [u8; 32]) -> PeerID {
    let public = libp2p_keys(seed)
        .public()
        .try_into_ed25519()
        .expect("an Ed25519 identity");
    PeerID::from_bytes(&public.to_bytes()).expect("a valid Ed25519 key")
}

#[test]
fn the_suite_is_libp2ps() {
    assert_eq!(NOISE_PARAMS, "Noise_XX_25519_ChaChaPoly_SHA256");
    assert_eq!(NOISE_PROFILE_VERSION, 2);
    // Both implementations hold one key from one seed.
    assert_eq!(
        murm_view_of(seed(1)).to_bytes(),
        murm_keys(seed(1)).public_key().to_bytes()
    );
}

#[tokio::test]
async fn libp2p_noise_dials_murms_responder_and_data_crosses_both_ways() {
    let (libp2p_seed, murm_seed) = (seed(11), seed(12));
    let alpn = Alpn::new("murm/conformance/noise/v1");
    let (libp2p_end, murm_end) = tokio::io::duplex(1 << 16);

    let libp2p = {
        let declared = declaration(&alpn);
        tokio::spawn(async move {
            let config = libp2p_noise::Config::new(&libp2p_keys(libp2p_seed)).unwrap();
            let (peer, mut io) = config
                .upgrade_outbound(libp2p_end.compat(), "/noise")
                .await
                .expect("libp2p-noise completes the handshake as initiator");
            io.write_all(&declared).await.unwrap();
            io.write_all(&data(1)).await.unwrap();
            io.flush().await.unwrap();
            let mut reply = vec![0u8; DATA_BYTES];
            io.read_exact(&mut reply).await.unwrap();
            (peer, reply)
        })
    };

    let (mut stream, facts) = secure_responder_with_facts(&murm_keys(murm_seed), murm_end)
        .await
        .expect("Murm completes the handshake as responder");
    assert_eq!(facts.peer(), murm_view_of(libp2p_seed));
    assert_eq!(facts.handshake().initiator(), murm_view_of(libp2p_seed));
    assert_eq!(facts.protocol(), &alpn);
    let mut received = vec![0u8; DATA_BYTES];
    stream.read_exact(&mut received).await.unwrap();
    assert_eq!(received, data(1), "libp2p-noise to Murm");
    stream.write_all(&data(2)).await.unwrap();
    stream.flush().await.unwrap();

    let (peer, reply) = libp2p.await.unwrap();
    assert_eq!(peer, libp2p_view_of(murm_seed));
    assert_eq!(reply, data(2), "Murm to libp2p-noise");
}

#[tokio::test]
async fn murms_initiator_dials_libp2p_noise_and_data_crosses_both_ways() {
    let (libp2p_seed, murm_seed) = (seed(21), seed(22));
    let alpn = Alpn::new("murm/conformance/noise/v1");
    let (libp2p_end, murm_end) = tokio::io::duplex(1 << 16);

    let libp2p = {
        let declared = declaration(&alpn);
        tokio::spawn(async move {
            let config = libp2p_noise::Config::new(&libp2p_keys(libp2p_seed)).unwrap();
            let (peer, mut io) = config
                .upgrade_inbound(libp2p_end.compat(), "/noise")
                .await
                .expect("libp2p-noise completes the handshake as responder");
            let mut read = vec![0u8; declared.len()];
            io.read_exact(&mut read).await.unwrap();
            assert_eq!(read, declared, "Murm's protocol declaration");
            let mut received = vec![0u8; DATA_BYTES];
            io.read_exact(&mut received).await.unwrap();
            io.write_all(&data(4)).await.unwrap();
            io.flush().await.unwrap();
            (peer, received)
        })
    };

    let (mut stream, facts) = secure_initiator_with_facts(&murm_keys(murm_seed), murm_end, &alpn)
        .await
        .expect("Murm completes the handshake as initiator");
    assert_eq!(facts.peer(), murm_view_of(libp2p_seed));
    assert_eq!(facts.handshake().responder(), murm_view_of(libp2p_seed));
    stream.write_all(&data(3)).await.unwrap();
    stream.flush().await.unwrap();
    let mut reply = vec![0u8; DATA_BYTES];
    stream.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, data(4), "libp2p-noise to Murm");

    let (peer, received) = libp2p.await.unwrap();
    assert_eq!(peer, libp2p_view_of(murm_seed));
    assert_eq!(received, data(3), "Murm to libp2p-noise");
}
