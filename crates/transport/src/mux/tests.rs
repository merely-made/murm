// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The mux over Noise on loopback TCP (`NoiseListener`), and over a pipe.

use std::net::SocketAddr;
use std::time::Duration;

use identity::Ed25519Keypair;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

use super::*;
use crate::noise::NoiseListener;
use crate::security::SetupLimits;
use crate::{IngressContext, PeerID};

const A: &str = "mere/mux-a/v1";
const B: &str = "mere/mux-b/v1";

fn keypair(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

fn id(seed: u8) -> PeerID {
    PeerID::from_public_key(keypair(seed).public_key())
}

async fn listener(seed: u8, alpns: &[&str]) -> NoiseListener {
    let alpns = alpns.iter().map(|alpn| Alpn::new(alpn)).collect();
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    NoiseListener::bind(keypair(seed), loopback, alpns)
        .await
        .unwrap()
}

/// Wait up to five seconds for `ready`.
async fn until(mut ready: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting");
}

/// Each dialled stream writes its index; each accepted one reads it and
/// answers with the index plus ten. Returns the accepted sessions in dial
/// order.
async fn pair_up(
    dialled: &mut [MuxStream],
    accepted: Vec<AcceptedSession<MuxStream>>,
) -> Vec<AcceptedSession<MuxStream>> {
    for (index, stream) in dialled.iter_mut().enumerate() {
        stream.write_all(&[index as u8]).await.unwrap();
        stream.flush().await.unwrap();
    }
    let mut ordered: Vec<Option<AcceptedSession<MuxStream>>> =
        (0..dialled.len()).map(|_| None).collect();
    for mut session in accepted {
        let index = session.stream.read_u8().await.unwrap();
        session.stream.write_all(&[index + 10]).await.unwrap();
        session.stream.flush().await.unwrap();
        ordered[usize::from(index)] = Some(session);
    }
    for (index, stream) in dialled.iter_mut().enumerate() {
        assert_eq!(usize::from(stream.read_u8().await.unwrap()), index + 10);
    }
    ordered.into_iter().map(Option::unwrap).collect()
}

#[tokio::test]
async fn several_alpns_share_one_tcp_connection_and_one_handshake() {
    let server = listener(1, &[A, B]).await;
    let client = listener(2, &[]).await;
    let addr = server.local_addr().unwrap();
    let (a, b) = (Alpn::new(A), Alpn::new(B));

    let mut dialled = Vec::new();
    for alpn in [&a, &b, &a] {
        let (stream, peer) = client.connect_addr(addr, alpn).await.unwrap();
        assert_eq!(peer, id(1));
        assert_eq!(stream.protocol(), alpn);
        dialled.push(stream);
    }
    let mut accepted = Vec::new();
    for alpn in [&a, &b, &a] {
        accepted.push(server.accept_alpn(alpn).await.unwrap());
    }
    let accepted = pair_up(&mut dialled, accepted).await;

    // One TCP connection entered setup on each side, and one handshake ran.
    let (served, dialed) = (server.accept_setup_stats(), client.dial_setup_stats());
    assert_eq!(
        (served.established, served.admitted, served.pending),
        (1, 1, 0)
    );
    assert_eq!(
        (dialed.established, dialed.admitted, dialed.pending),
        (1, 1, 0)
    );
    let hash = *dialled[0].handshake().handshake_hash();
    for (stream, session) in dialled.iter().zip(&accepted) {
        assert_eq!(stream.handshake().handshake_hash(), &hash);
        assert_eq!(session.stream.handshake().handshake_hash(), &hash);
        assert_eq!(stream.handshake().initiator(), id(2));
        assert_eq!(stream.handshake().responder(), id(1));
        // Each accepted stream reports what a session did before the mux.
        assert_eq!(&session.protocol, stream.protocol());
        assert_eq!(session.stream.protocol(), stream.protocol());
        assert_eq!(session.peer, Some(id(2)));
        assert_eq!(session.ingress, IngressContext::noise());
    }
}

#[tokio::test]
async fn setup_budgets_count_connections_not_streams() {
    let limits = SetupLimits {
        timeout: Duration::from_millis(500),
        ..SetupLimits::default()
    };
    let server = listener(3, &[A]).await.with_setup(1, limits);
    let client = listener(4, &[]).await;
    let (addr, a) = (server.local_addr().unwrap(), Alpn::new(A));

    // A connection that never speaks holds the only setup lease...
    let silent = TcpStream::connect(addr).await.unwrap();
    until(|| server.accept_setup_stats().pending == 1).await;
    // ...so the next is dropped unread,
    assert!(client.connect_addr(addr, &a).await.is_err());
    until(|| server.accept_setup_stats().capacity_refused == 1).await;
    // until the silent one runs out its deadline.
    until(|| server.accept_setup_stats().timed_out == 1).await;

    // Then one connection carries many streams on one lease.
    let mut dialled = Vec::new();
    for _ in 0..6 {
        dialled.push(client.connect_addr(addr, &a).await.unwrap().0);
    }
    let mut accepted = Vec::new();
    for _ in 0..6 {
        accepted.push(server.accept_alpn(&a).await.unwrap());
    }
    pair_up(&mut dialled, accepted).await;
    let served = server.accept_setup_stats();
    assert_eq!(
        (
            served.established,
            served.admitted,
            served.timed_out,
            served.capacity_refused,
            served.pending
        ),
        (2, 1, 1, 1, 0)
    );
    let dialed = client.dial_setup_stats();
    assert_eq!((dialed.established, dialed.admitted), (2, 1));
    drop(silent);
}

#[tokio::test]
async fn each_stream_goes_to_its_protocols_queue_and_an_unserved_one_is_reset() {
    let server = listener(9, &[A, B]).await;
    let client = listener(10, &[]).await;
    let addr = server.local_addr().unwrap();
    let (a, b, unserved) = (Alpn::new(A), Alpn::new(B), Alpn::new("mere/unserved/v1"));

    // A stream on B arrives first and waits in B's queue, not in A's way.
    let (mut on_b, _) = client.connect_addr(addr, &b).await.unwrap();
    on_b.write_all(b"b").await.unwrap();
    let (mut on_a, _) = client.connect_addr(addr, &a).await.unwrap();
    on_a.write_all(b"a").await.unwrap();
    let mut accepted = server.accept_alpn(&a).await.unwrap();
    assert_eq!(accepted.protocol, a);
    assert_eq!(accepted.stream.read_u8().await.unwrap(), b'a');
    let mut accepted = server.accept_alpn(&b).await.unwrap();
    assert_eq!(accepted.protocol, b);
    assert_eq!(accepted.stream.read_u8().await.unwrap(), b'b');

    assert!(matches!(
        server.accept_alpn(&unserved).await,
        Err(TransportError::AlpnNotRegistered)
    ));
    let (mut refused, _) = client.connect_addr(addr, &unserved).await.unwrap();
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(5), refused.read(&mut byte)).await;
    assert_eq!(read.unwrap().unwrap(), 0, "the reset reads as the end");
    // The connection still serves.
    let (mut again, _) = client.connect_addr(addr, &a).await.unwrap();
    again.write_all(b"c").await.unwrap();
    let mut accepted = server.accept_alpn(&a).await.unwrap();
    assert_eq!(accepted.stream.read_u8().await.unwrap(), b'c');
    assert_eq!(server.accept_setup_stats().established, 1);
}

#[tokio::test]
async fn racing_connects_to_one_address_make_one_connection() {
    let server = listener(11, &[A]).await;
    let client = listener(12, &[]).await;
    let (addr, a) = (server.local_addr().unwrap(), Alpn::new(A));
    let (first, second, third) = tokio::join!(
        client.connect_addr(addr, &a),
        client.connect_addr(addr, &a),
        client.connect_addr(addr, &a)
    );
    let hashes = [first, second, third].map(|dial| *dial.unwrap().0.handshake().handshake_hash());
    assert!(hashes.iter().all(|hash| hash == &hashes[0]));
    assert_eq!(client.dial_setup_stats().established, 1);
    assert_eq!(server.accept_setup_stats().established, 1);
}

#[tokio::test]
async fn an_idle_connection_closes_and_the_next_connect_dials_again() {
    let server = listener(13, &[A]).await;
    let client = listener(14, &[]).await;
    client.mux().set_idle(Duration::from_millis(200));
    let (addr, a) = (server.local_addr().unwrap(), Alpn::new(A));

    let (held, _) = client.connect_addr(addr, &a).await.unwrap();
    // A stream alive keeps the connection past its idle time.
    sleep(Duration::from_millis(400)).await;
    let (second, _) = client.connect_addr(addr, &a).await.unwrap();
    assert_eq!(second.handshake(), held.handshake());
    assert_eq!(client.dial_setup_stats().established, 1);

    drop((held, second));
    sleep(Duration::from_millis(600)).await;
    client.connect_addr(addr, &a).await.unwrap();
    assert_eq!(client.dial_setup_stats().established, 2);
}

#[tokio::test]
async fn hosts_that_dial_each_other_keep_the_connection_the_smaller_peer_dialled() {
    let x = listener(20, &[A]).await;
    let y = listener(21, &[A]).await;
    let (x_addr, y_addr, a) = (
        x.local_addr().unwrap(),
        y.local_addr().unwrap(),
        Alpn::new(A),
    );
    let (to_y, to_x) = tokio::join!(x.connect_addr(y_addr, &a), y.connect_addr(x_addr, &a));
    let (to_y, to_x) = (to_y.unwrap().0, to_x.unwrap().0);
    assert_ne!(
        to_y.handshake().handshake_hash(),
        to_x.handshake().handshake_hash(),
        "each side dialled a connection of its own"
    );

    let smaller = if id(20).to_bytes() < id(21).to_bytes() {
        id(20)
    } else {
        id(21)
    };
    // Once each side has taken the other's connection in, both open new
    // streams on the one the smaller peer dialled.
    let mut agreed = None;
    for _ in 0..200 {
        let (from_x, _) = x.connect_addr(y_addr, &a).await.unwrap();
        let (from_y, _) = y.connect_addr(x_addr, &a).await.unwrap();
        // Each side's facts name its own role, so compare the hash.
        if from_x.handshake().handshake_hash() == from_y.handshake().handshake_hash() {
            agreed = Some(from_x.handshake().initiator());
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(agreed, Some(smaller));
}

#[tokio::test]
async fn a_full_connection_refuses_the_next_open_and_stays_up() {
    let (left, right) = tokio::io::duplex(64 * 1024);
    let rate = Some(RateClass::Constrained);
    let limits = SetupLimits::default();
    let dialler = Mux::new(
        Arc::new(keypair(30)),
        queues(vec![], IngressContext::noise()).0,
        rate,
        limits.clone(),
    );
    let acceptor = Mux::new(
        Arc::new(keypair(31)),
        queues(vec![], IngressContext::noise()).0,
        rate,
        limits,
    );
    assert!(Mux::admit(&Arc::downgrade(&acceptor), right));
    let handle = dialler
        .dial(std::future::ready(Ok(left)), Some(id(31)))
        .await
        .unwrap();

    let (_, cap) = settings(rate);
    assert_eq!((cap, settings(None).1), (24, 384));
    let alpn = Alpn::new(A);
    let mut streams = Vec::new();
    for _ in 0..cap {
        streams.push(dialler.stream(&handle, &alpn).await.unwrap());
    }
    let refused = dialler.stream(&handle, &alpn).await.unwrap_err();
    assert!(refused.to_string().contains("as many streams"), "{refused}");
    // The refusal is Murm's own: yamux never saw the open, and the
    // connection takes a stream again once one goes.
    streams.pop();
    let again = dialler.stream(&handle, &alpn).await.unwrap();
    assert_eq!(again.handshake(), streams[0].handshake());
    assert!(!handle.shared.is_closed());
}
