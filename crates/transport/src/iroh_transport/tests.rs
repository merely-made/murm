// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! `IrohTransport`'s tests: the carrier half of the old combined transport's
//! suite, and what the overlay asks of the carrier.

use std::time::Duration;

use identity::{IdentityProvider, InMemoryProvider};
use iroh::endpoint::Connection;
use iroh::protocol::AcceptError;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::TransportKind;
use crate::iroh_carrier::BindIps;

pub(super) fn make_inputs(seed: u8) -> (Ed25519Keypair, PeerID) {
    let provider = InMemoryProvider::from_seed([seed; 32]);
    let kp = provider.master_keypair().clone();
    (kp, PeerID::from_public_key(provider.master_public_key()))
}

pub(super) async fn within<T>(what: &str, limit: Duration, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(limit, future)
        .await
        .unwrap_or_else(|_| panic!("{what} took over {limit:?}"))
}

async fn bound(seed: u8, alpns: &[Alpn]) -> (IrohTransport, PeerID) {
    let (kp, id) = make_inputs(seed);
    let transport = IrohTransport::builder(&kp)
        .alpns(alpns.to_vec())
        .loopback()
        .bind()
        .await
        .expect("bind");
    (transport, id)
}

/// Two loopback carriers that know each other's address.
async fn pair(seeds: (u8, u8), alpns: &[Alpn]) -> (IrohTransport, PeerID, IrohTransport, PeerID) {
    let (alice, alice_id) = bound(seeds.0, alpns).await;
    let (bob, bob_id) = bound(seeds.1, alpns).await;
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    bob.add_peer(alice.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    (alice, alice_id, bob, bob_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_seed_constructor_preserves_peer_identity() {
    let (keypair, expected_peer) = make_inputs(41);
    let transport = IrohTransport::builder_from_seed_ref(&keypair.to_seed())
        .alpns(vec![Alpn::new("mere/test/v1")])
        .loopback()
        .bind()
        .await
        .expect("bind from external identity seed");
    assert_eq!(transport.local_peer_id(), expected_peer);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paired_iroh_transports_round_trip_bytes() {
    let alpn = Alpn::new("mere/test/v1");
    let (alice, alice_id, bob, bob_id) = pair((1, 2), std::slice::from_ref(&alpn)).await;
    assert_eq!(alice.local_peer_id(), alice_id);
    let alice_task = {
        let alpn = alpn.clone();
        tokio::spawn(async move {
            let mut s = alice.connect(bob_id, alpn).await.expect("connect");
            s.write_all(b"hello over iroh").await.unwrap();
            s.flush().await.unwrap();
            let mut buf = [0u8; 7];
            s.read_exact(&mut buf).await.unwrap();
            buf
        })
    };
    let accepted = bob.accept(alpn.clone()).await.expect("bob accept");
    assert_eq!(
        accepted.peer,
        Some(alice_id),
        "the authenticated initiator, not the acceptor"
    );
    assert!(accepted.is_transport_authenticated());
    assert_eq!(accepted.protocol, alpn);
    assert_eq!(accepted.ingress.transport, TransportKind::Iroh);
    let mut stream = accepted.into_stream();
    let mut buf = [0u8; 15];
    stream.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"hello over iroh");
    stream.write_all(b"hi back").await.unwrap();
    stream.flush().await.unwrap();
    assert_eq!(&alice_task.await.unwrap(), b"hi back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_keeps_a_small_final_frame_alive_until_acknowledged() {
    let alpn = Alpn::new("mere/final-frame/v1");
    let (alice, alice_id, bob, bob_id) = pair((11, 12), std::slice::from_ref(&alpn)).await;
    let (finished_tx, finished_rx) = tokio::sync::oneshot::channel();
    let alice_task = {
        let alpn = alpn.clone();
        tokio::spawn(async move {
            let mut stream = alice.connect(bob_id, alpn).await.expect("connect");
            stream.write_all(b"request").await.unwrap();
            stream.flush().await.unwrap();
            let mut final_frame = [0; 4];
            stream
                .read_exact(&mut final_frame)
                .await
                .expect("read final frame after responder shutdown");
            let _ = finished_rx.await;
            final_frame
        })
    };
    let mut session = bob.accept(alpn).await.expect("accept");
    assert_eq!(session.peer, Some(alice_id));
    let mut request = [0; 7];
    session.stream.read_exact(&mut request).await.unwrap();
    assert_eq!(&request, b"request");
    session.stream.write_all(b"deny").await.unwrap();
    session.stream.shutdown().await.expect("finish final frame");
    let _ = finished_tx.send(());
    drop(session);
    assert_eq!(&alice_task.await.unwrap(), b"deny");
}

/// Done-condition 3: with no overlay anywhere, a ticket alone is enough to
/// dial, because the carrier's own store resolves the address.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ticket_alone_lets_a_bare_carrier_dial() {
    let alpn = Alpn::new("mere/test/v1");
    let (alice, alice_id) = bound(30, std::slice::from_ref(&alpn)).await;
    let (bob, bob_id) = bound(31, &[]).await;
    let ticket = alice.ticket().await.expect("alice ticket");
    assert!(!ticket.is_empty());
    let learned = bob.add_peer_ticket(&ticket).await.expect("parse ticket");
    assert_eq!(learned, alice_id, "the ticket round-trips alice's PeerID");
    let mut stream = within(
        "dial",
        Duration::from_secs(10),
        bob.connect(alice_id, alpn.clone()),
    )
    .await
    .expect("dial by ticket");
    stream.write_all(b"t").await.unwrap();
    stream.flush().await.unwrap();
    let mut session = alice.accept(alpn).await.unwrap();
    assert_eq!(session.peer, Some(bob_id));
    assert_eq!(session.stream.read_u8().await.unwrap(), b't');
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unregistered_alpn_accept_returns_error() {
    let (t, _) = bound(7, &[Alpn::new("mere/test/v1")]).await;
    let err = t
        .accept(Alpn::new("mere/other/v1"))
        .await
        .expect_err("must error");
    assert!(matches!(err, TransportError::AlpnNotRegistered));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loopback_bind_listens_on_loopback_only() {
    let (t, _) = bound(13, &[]).await;
    let sockets = t.bound_sockets();
    assert!(!sockets.is_empty());
    assert!(
        sockets.iter().all(|s| s.ip().is_loopback()),
        "a loopback bind holds {sockets:?}"
    );
    let addr = t.endpoint_addr().await.unwrap();
    assert!(addr.ip_addrs().all(|a| a.ip().is_loopback()), "{addr:?}");
    t.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(
    windows,
    ignore = "binds every interface: runs on the Linux host (long-runs D1)"
)]
async fn a_default_bind_listens_on_every_interface() {
    let (kp, _) = make_inputs(14);
    let t = IrohTransport::builder(&kp).bind().await.unwrap();
    let sockets = t.bound_sockets();
    assert!(
        sockets.iter().any(|s| s.ip().is_unspecified()),
        "a default bind holds {sockets:?}"
    );
    t.close().await.unwrap();
}

/// The builder's defaults are p2panda-net 0.12.2's: every interface, the default
/// network, the portmapper on except on loopback.
#[test]
fn the_builder_defaults_match_p2pandas_endpoint() {
    let builder = IrohTransport::builder_from_seed_ref(&[1; 32]);
    assert_eq!(builder.bind, BindIps::WILDCARD);
    assert_eq!(builder.network_id, DEFAULT_NETWORK_ID);
    // p2panda-net 0.12.2's private KEEP_ALIVE_INTERVAL and MAX_IDLE_TIMEOUT.
    assert_eq!(DEFAULT_KEEP_ALIVE, Duration::from_secs(5));
    assert_eq!(DEFAULT_MAX_IDLE_TIMEOUT, Duration::from_secs(10));
    assert!(matches!(
        builder::portmapper(BindIps::WILDCARD),
        iroh::endpoint::PortmapperConfig::Enabled { .. }
    ));
    assert!(matches!(
        builder::portmapper(BindIps::LOOPBACK),
        iroh::endpoint::PortmapperConfig::Disabled
    ));
}

/// Holds an accepted connection open until the peer closes it.
#[derive(Debug, Clone)]
struct HoldOpen;

impl ProtocolHandler for HoldOpen {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let _ = connection.closed().await;
        Ok(())
    }
}

/// A protocol mounted from outside, in place of `protocol_endpoint()`, is
/// served and counted at both ends, and uncounted on close (rulings 47, 48).
/// Both mounts are tried: salted and exact.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mounted_protocols_are_served_and_counted() {
    let (alice, alice_id, bob, bob_id) = pair((142, 143), &[]).await;
    bob.accept_protocol(b"mere/test/mounted/v1", HoldOpen);
    bob.accept_protocol_exact(b"stock/exact/1", HoldOpen);
    assert_eq!(alice.open_connections(bob_id), 0, "nothing open yet");
    for exact in [false, true] {
        let conn = match exact {
            false => alice.connect_raw(bob_id, b"mere/test/mounted/v1").await,
            true => alice.connect_exact(bob_id, b"stock/exact/1").await,
        }
        .expect("dial the mounted protocol");
        within("counted at both ends", Duration::from_secs(5), async {
            while !(alice.open_connections(bob_id) == 1 && bob.open_connections(alice_id) == 1) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        conn.close(0u32.into(), b"done");
        within("uncounted on close", Duration::from_secs(5), async {
            while alice.open_connections(bob_id) != 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }
    // The salted mount is not reachable by its exact name, nor the reverse.
    assert!(
        alice
            .connect_exact(bob_id, b"mere/test/mounted/v1")
            .await
            .is_err()
    );
    assert!(alice.connect_raw(bob_id, b"stock/exact/1").await.is_err());
}

/// What an overlay asks of the carrier: a dial by address and exact ALPN
/// that still reports its outcome, and a mount that can be withdrawn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_address_dial_reports_and_a_withdrawn_mount_refuses() {
    let (alice, _, bob, bob_id) = pair((144, 145), &[]).await;
    bob.accept_protocol_exact(b"overlay/exact/1", HoldOpen);
    bob.accept_protocol(b"mere/test/withdrawn/v1", HoldOpen);
    let mut outcomes = alice.outcomes();
    let addr = bob.endpoint_addr().await.unwrap();
    let conn = alice
        .connect_addr(addr.clone(), b"overlay/exact/1", None)
        .await
        .expect("dial by address");
    let outcome = outcomes.recv().await.unwrap();
    assert_eq!(
        (outcome.peer, outcome.direction, outcome.succeeded),
        (bob_id, ConnectionDirection::Outbound, true)
    );
    conn.close(0u32.into(), b"done");

    assert!(bob.stop_protocol_exact(b"overlay/exact/1"));
    assert!(!bob.stop_protocol_exact(b"overlay/exact/1"), "already gone");
    assert!(bob.stop_protocol(b"mere/test/withdrawn/v1"));
    let config = iroh::endpoint::QuicTransportConfig::builder().build();
    assert!(
        alice
            .connect_addr(addr, b"overlay/exact/1", Some(config))
            .await
            .is_err()
    );
    let outcome = outcomes.recv().await.unwrap();
    assert!(!outcome.succeeded, "a failed address dial is reported too");
    assert!(
        alice
            .connect_raw(bob_id, b"mere/test/withdrawn/v1")
            .await
            .is_err()
    );
}

/// Peers on different network ids cannot negotiate a Mere ALPN.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_network_id_cannot_connect() {
    let alpn = Alpn::new("mere/test/v1");
    let (alice, _) = bound(150, std::slice::from_ref(&alpn)).await;
    let (kp, _) = make_inputs(151);
    let bob = IrohTransport::builder(&kp)
        .alpns(vec![alpn.clone()])
        .network_id([9; 32])
        .loopback()
        .bind()
        .await
        .unwrap();
    assert_eq!(bob.network_id(), [9; 32]);
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let dial = within(
        "dial",
        Duration::from_secs(10),
        alice.connect(bob.local_peer_id(), alpn),
    );
    assert!(dial.await.is_err());
}

/// Every connection reports an outcome: the inbound side with the address
/// it observed, the outbound side on success and on failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_connection_reports_an_outcome() {
    let alpn = Alpn::new("mere/test/v1");
    let (alice, alice_id, bob, bob_id) = pair((160, 161), std::slice::from_ref(&alpn)).await;
    let (mut alice_feed, mut bob_feed) = (alice.outcomes(), bob.outcomes());
    let _stream = alice.connect(bob_id, alpn.clone()).await.unwrap();
    let out = within("outbound", Duration::from_secs(5), alice_feed.recv())
        .await
        .unwrap();
    assert_eq!(
        (out.peer, out.direction, out.succeeded),
        (bob_id, ConnectionDirection::Outbound, true)
    );
    let inbound = within("inbound", Duration::from_secs(5), bob_feed.recv())
        .await
        .unwrap();
    assert_eq!(
        (inbound.peer, inbound.direction, inbound.succeeded),
        (alice_id, ConnectionDirection::Inbound, true)
    );
    let observed = inbound
        .observed
        .clone()
        .expect("an authenticated inbound address");
    assert_eq!(observed.id.as_bytes(), &alice_id.to_bytes());
    assert!(
        observed.ip_addrs().all(|a| a.ip().is_loopback()),
        "{observed:?}"
    );

    let (_, stranger) = make_inputs(162);
    let failed = within(
        "unknown dial",
        Duration::from_secs(15),
        alice.connect(stranger, alpn),
    )
    .await;
    assert!(failed.is_err(), "no address for the stranger");
    let out = within("failed outbound", Duration::from_secs(5), alice_feed.recv())
        .await
        .unwrap();
    assert_eq!(
        (out.peer, out.direction, out.succeeded),
        (stranger, ConnectionDirection::Outbound, false)
    );
}

/// A bounded route queues to its capacity and refuses past it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bounded_route_refuses_past_capacity() {
    let alpn = Alpn::new("mere/test/bounded/v1");
    let (alice, alice_id, bob, bob_id) = pair((170, 171), &[]).await;
    let handle = bob
        .register_bounded_alpn(alpn.clone(), 1, Duration::from_secs(5))
        .unwrap();
    assert!(
        bob.register_bounded_alpn(alpn.clone(), 1, Duration::from_secs(5))
            .is_err(),
        "one route per ALPN"
    );
    let mut first = alice.connect(bob_id, alpn.clone()).await.unwrap();
    first.write_all(b"1").await.unwrap();
    first.flush().await.unwrap();
    within("queued", Duration::from_secs(5), async {
        while handle.stats().pending != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    // The refusal can arrive before the stream opens or after: either is it.
    let second = match alice.connect(bob_id, alpn.clone()).await {
        Ok(mut second) => {
            let _ = second.write_all(b"2").await;
            Some(second)
        },
        Err(TransportError::Backend(error)) if error.contains("service queue full") => None,
        Err(error) => panic!("second connect: {error:?}"),
    };
    within("refused", Duration::from_secs(5), async {
        while handle.stats().refused != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let (mut session, _arrived) = bob.accept_observed(alpn.clone()).await.unwrap();
    assert_eq!(session.peer, Some(alice_id));
    assert_eq!(session.stream.read_u8().await.unwrap(), b'1');
    drop(second);
    bob.stop_accepting(&alpn);
    assert!(matches!(
        bob.accept(alpn).await,
        Err(TransportError::AlpnNotRegistered)
    ));
}
