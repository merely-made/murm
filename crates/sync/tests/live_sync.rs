// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Live mode over real carriers (murm_under_p2mere B2).
//!
//! Two peers catch up through the lane and stay live. Once both are live, each
//! writes an operation and pushes it through its session; both must end with
//! the other's. There is no gossip anywhere: the only path is the session.
//! The same routine runs on Reticulum over TCP, I2P through the scripted SAM
//! fixture, and iroh on its native profile.

#![cfg(all(feature = "reticulum", feature = "i2p"))]

mod support;

use std::future::Future;
use std::time::Duration;

use identity::UnassociatedKeypair;
use murm_sync::sync_lane::SyncLaneError;
use murm_sync::{LiveSender, StreamSyncOutcome};
use p2panda_core::{Hash, SigningKey, Topic};
use transport::i2p::fixture::SamFixture;
use transport::i2p::{I2pSession, Key, TunnelProfile};
use transport::i2p_transport::I2pTransport;
use transport::{Alpn, IrohTransport, ReticulumInterface, ReticulumTransport, Transport};

use support::*;

type Lane = Result<StreamSyncOutcome, SyncLaneError>;

/// The dialer (`left`) and the server (`right`), with the heads of the logs
/// each wrote before the session opened.
struct Sides {
    left: Peer,
    right: Peer,
    ada: SigningKey,
    bea: SigningKey,
    ada_head: Hash,
    bea_head: Hash,
}

async fn sides() -> Sides {
    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let left = Peer::new(&topic, &[&ada, &bea]);
    let right = Peer::new(&topic, &[&ada, &bea]);
    let ada_head = left.author(&ada, 3).await.unwrap();
    let bea_head = right.author(&bea, 2).await.unwrap();
    Sides {
        left,
        right,
        ada,
        bea,
        ada_head,
        bea_head,
    }
}

async fn counts(sides: &Sides) -> (usize, usize) {
    (sides.left.count().await, sides.right.count().await)
}

/// Run both lane ends while, once both are live, each side writes one new
/// operation and pushes it; then the dialer closes.
async fn drive(
    sides: &Sides,
    left: LiveSender<()>,
    right: LiveSender<()>,
    serving: impl Future<Output = Lane>,
    dialing: impl Future<Output = Lane>,
) {
    let writing = async {
        left.started().await.expect("dialer went live");
        right.started().await.expect("server went live");
        assert_eq!(counts(sides).await, (5, 5), "catch-up finished first");
        let from_left = sides.left.write(&sides.ada, 3, Some(sides.ada_head)).await;
        left.send(from_left).await.unwrap();
        let from_right = sides.right.write(&sides.bea, 2, Some(sides.bea_head)).await;
        right.send(from_right).await.unwrap();
        while counts(sides).await != (7, 7) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        left.close().await.unwrap();
    };
    let (served, dialed, ()) = tokio::time::timeout(Duration::from_secs(120), async {
        tokio::join!(serving, dialing, writing)
    })
    .await
    .expect("live sync timed out");
    let (served, dialed) = (done(served), done(dialed));
    assert!(served.live && dialed.live);
    assert_eq!(
        (dialed.accepted, served.accepted),
        (3, 4),
        "catch-up plus one live operation each way"
    );
}

/// The same routine through Noise on any carrier.
async fn live_over<T: Transport>(server: &T, client: &T) {
    let sides = sides().await;
    let (dialer_key, server_key) = (key(91), key(92));
    let (server_lane, dial_lane) = (lane(), lane());
    let (right_session, right_live) = sides.right.live_session();
    let (left_session, left_live) = sides.left.live_session();

    let serving = async {
        let accepted = server.accept(Alpn::new(PROTOCOL)).await.expect("accept");
        server_lane
            .serve_noise_accepted(&server_key, accepted, |_| true, right_session)
            .await
    };
    let dialing = dial_lane.dial_noise(
        client,
        server.local_peer_id(),
        &dialer_key,
        id_of(&server_key),
        left_session,
    );
    drive(&sides, left_live, right_live, serving, dialing).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reticulum_peers_trade_operations_written_after_the_session_opened() {
    let addr = "127.0.0.1:47881".parse().unwrap();
    let bind = |seed: u8, interface: ReticulumInterface| async move {
        ReticulumTransport::builder(&key(seed))
            .network_stamps(transport::NetworkStampPolicy::rns_1_6_0())
            .alpns(vec![Alpn::new(PROTOCOL)])
            .interfaces(vec![interface])
            .announce_interval(Duration::from_millis(500))
            .connect_timeout(Duration::from_secs(20))
            .bind()
            .await
            .expect("bind reticulum")
    };
    let server = bind(93, ReticulumInterface::TcpServer { bind: addr }).await;
    let client = bind(94, ReticulumInterface::TcpClient { addr }).await;
    live_over(&server, &client).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i2p_peers_trade_operations_written_after_the_session_opened() {
    let fixture = SamFixture::start().await;
    let session = |publish: bool| {
        let bridge = fixture.bridge();
        async move {
            I2pSession::create(
                bridge,
                Key::Transient,
                TunnelProfile::new(2, 2, 2, publish).unwrap(),
                Duration::from_secs(2),
            )
            .await
            .expect("sam session")
        }
    };
    let server = I2pTransport::new(
        session(true).await,
        &UnassociatedKeypair::generate(),
        vec![Alpn::new(PROTOCOL)],
    );
    let client = I2pTransport::new(
        session(false).await,
        &UnassociatedKeypair::generate(),
        vec![],
    )
    .with_connect_timeout(Duration::from_secs(5));
    client
        .add_peer_ticket(&server.ticket().unwrap())
        .expect("ticket");
    live_over(&server, &client).await;
    drop((client, server));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn iroh_peers_trade_operations_written_after_the_session_opened() {
    let build = |seed: u8| async move {
        IrohTransport::builder_from_seed_ref(&[seed; 32])
            .loopback()
            .alpns(vec![Alpn::new(PROTOCOL)])
            .bind()
            .await
            .expect("bind iroh")
    };
    let (server, client) = (build(95).await, build(96).await);
    client
        .add_peer(server.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    server
        .add_peer(client.endpoint_addr().await.unwrap())
        .await
        .unwrap();

    let sides = sides().await;
    let (server_lane, dial_lane) = (lane(), lane());
    let (right_session, right_live) = sides.right.live_session();
    let (left_session, left_live) = sides.left.live_session();
    let serving = async {
        let accepted = server.accept(Alpn::new(PROTOCOL)).await.expect("accept");
        server_lane
            .serve_native(accepted, |_| true, right_session)
            .await
    };
    let dialing = dial_lane.dial_native(&client, server.local_peer_id(), left_session);
    drive(&sides, left_live, right_live, serving, dialing).await;
}
