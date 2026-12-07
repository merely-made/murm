// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Joining a space over Reticulum alone (murm_under_p2mere B3).
//!
//! Three nodes: a holder, a joiner, and a Reticulum transport node both reach
//! over TCP. Neither end has the other's address. The joiner gets the space
//! id and an invitation, which names the holder's Noise key and carries its
//! `rns:` route; it asks the network for a path, dials the space sync
//! service, names the space inside Noise, catches up and stays live.
//!
//! The holder announces rarely, so the joiner cannot have heard it: the path
//! comes from a path request, which the transport node answers.

#![cfg(feature = "reticulum")]

mod support;

use std::time::Duration;

use identity::Ed25519Keypair;
use murm_sync::sync_lane::{SyncLane, SyncLaneError, public_space_alpn, space_sync_alpn};
use p2panda_core::{SigningKey, Topic};
use transport::retinue::endpoint::Endpoint;
use transport::retinue::identity::PrivateIdentity;
use transport::security::SetupLimits;
use transport::{
    Alpn, NetworkStampPolicy, PeerID, ReticulumInterface, ReticulumTransport, RnsRoute, Transport,
};

use support::*;

/// What the joiner is handed: no address, only who and where by key.
struct Invitation {
    space: [u8; 32],
    holder: PeerID,
    route: String,
}

/// A transport node: it forwards announces and packets, and answers path
/// requests from what it has heard.
async fn hub(port: u16) -> Endpoint {
    let hub = Endpoint::new(PrivateIdentity::from_secret_bytes(&[9u8; 64]));
    hub.set_network_stamp_policy(NetworkStampPolicy::rns_1_6_0());
    hub.enable_routing();
    hub.listen_tcp(format!("127.0.0.1:{port}").parse().unwrap())
        .await
        .expect("hub listens");
    hub
}

async fn node(
    seed: u8,
    port: u16,
    alpns: Vec<Alpn>,
    announced: Vec<Alpn>,
    watched: Vec<Alpn>,
) -> ReticulumTransport {
    ReticulumTransport::builder(&key(seed))
        .network_stamps(NetworkStampPolicy::rns_1_6_0())
        .alpns(alpns)
        .announce_alpns(announced)
        .watch_alpns(watched)
        .interfaces(vec![ReticulumInterface::TcpClient {
            addr: format!("127.0.0.1:{port}").parse().unwrap(),
        }])
        // Rare enough that the joiner, binding later, never hears one.
        .announce_interval(Duration::from_secs(3600))
        .connect_timeout(Duration::from_secs(30))
        .bind()
        .await
        .expect("bind reticulum")
}

fn space_lane() -> SyncLane {
    SyncLane::new(space_sync_alpn(), 4, SetupLimits::default())
}

struct Sides {
    holder: Peer,
    joiner: Peer,
    ada: SigningKey,
    ada_head: Option<p2panda_core::Hash>,
}

async fn sides(space: [u8; 32]) -> Sides {
    let topic = Topic::from(space);
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let holder = Peer::new(&topic, &[&ada, &bea]);
    let joiner = Peer::new(&topic, &[&ada, &bea]);
    let ada_head = holder.author(&ada, 3).await;
    joiner.author(&bea, 2).await.unwrap();
    Sides {
        holder,
        joiner,
        ada,
        ada_head,
    }
}

/// Serve one space sync session for `space`, then dial it from the joiner;
/// once both are live, the holder writes one more operation and pushes it.
async fn join_and_converge(
    holder: &ReticulumTransport,
    joiner: &ReticulumTransport,
    server: PeerID,
    expected: Option<PeerID>,
    space: [u8; 32],
    holder_key: &Ed25519Keypair,
) {
    let sides = sides(space).await;
    let (serve_lane, dial_lane) = (space_lane(), space_lane());
    let (holder_session, holder_live) = sides.holder.live_session();
    let (joiner_session, joiner_live) = sides.joiner.live_session();
    let mut holder_session = Some(holder_session);

    let serving = async {
        let accepted = holder.accept(space_sync_alpn()).await.expect("accept");
        serve_lane
            .serve_space(holder_key, accepted, |_, named| {
                (named == space).then(|| holder_session.take()).flatten()
            })
            .await
    };
    let joiner_key = key(101);
    let dialing =
        dial_lane.dial_space(joiner, server, &joiner_key, expected, space, joiner_session);
    let writing = async {
        holder_live.started().await.expect("holder went live");
        joiner_live.started().await.expect("joiner went live");
        let late = sides.holder.write(&sides.ada, 3, sides.ada_head).await;
        holder_live.send(late).await.unwrap();
        while sides.joiner.count().await != 6 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        joiner_live.close().await.unwrap();
    };
    let (served, dialed, ()) = tokio::time::timeout(Duration::from_secs(120), async {
        tokio::join!(serving, dialing, writing)
    })
    .await
    .expect("space join timed out");
    let (served, dialed) = (done(served), done(dialed));
    assert!(served.live && dialed.live);
    assert_eq!(
        (sides.holder.count().await, sides.joiner.count().await),
        (6, 6)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reticulum_only_host_joins_from_an_invitation() {
    let _hub = hub(47_891).await;
    let holder_key = key(102);
    let holder = node(103, 47_891, vec![space_sync_alpn()], vec![], vec![]).await;
    let space = *Topic::random().as_bytes();
    let invitation = Invitation {
        space,
        holder: id_of(&holder_key),
        route: holder.route().to_string(),
    };

    let joiner = node(104, 47_891, vec![space_sync_alpn()], vec![], vec![]).await;
    let route: RnsRoute = invitation.route.parse().expect("route parses");
    let server = joiner.add_route(&route).expect("route accepted");
    assert!(
        joiner.announced_peers(&space_sync_alpn()).is_empty(),
        "the joiner has not heard the holder announce"
    );

    join_and_converge(
        &holder,
        &joiner,
        server,
        Some(invitation.holder),
        invitation.space,
        &holder_key,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_space_the_holder_does_not_serve_is_refused() {
    let _hub = hub(47_892).await;
    let holder_key = key(105);
    let holder = node(106, 47_892, vec![space_sync_alpn()], vec![], vec![]).await;
    let joiner = node(107, 47_892, vec![], vec![], vec![]).await;
    let server = joiner.add_route(&holder.route()).unwrap();
    let topic = Topic::random();
    let (served, joined) = (Peer::new(&topic, &[]), Peer::new(&topic, &[]));
    let (serve_lane, dial_lane) = (space_lane(), space_lane());
    let mut session = Some(served.session());
    let held = [1u8; 32];

    let serving = async {
        let accepted = holder.accept(space_sync_alpn()).await.expect("accept");
        serve_lane
            .serve_space(&holder_key, accepted, |_, named| {
                (named == held).then(|| session.take()).flatten()
            })
            .await
    };
    let joiner_key = key(108);
    let dialing = dial_lane.dial_space(
        &joiner,
        server,
        &joiner_key,
        Some(id_of(&holder_key)),
        [2u8; 32],
        joined.session(),
    );
    let (served, dialed) = tokio::time::timeout(Duration::from_secs(90), async {
        tokio::join!(serving, dialing)
    })
    .await
    .expect("refusal timed out");
    assert!(matches!(served, Err(SyncLaneError::Refused)), "{served:?}");
    assert!(dialed.is_err(), "the dialer sees a closed stream");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_public_space_is_found_by_its_announce() {
    let _hub = hub(47_893).await;
    let space = *Topic::random().as_bytes();
    let public = public_space_alpn(&space);
    let holder_key = key(109);
    let holder = node(
        110,
        47_893,
        vec![space_sync_alpn()],
        vec![public.clone()],
        vec![],
    )
    .await;
    let joiner = node(111, 47_893, vec![], vec![], vec![public.clone()]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    holder.announce_now();

    let server = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(peer) = joiner.announced_peers(&public).first() {
                return *peer;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("heard the public space's announce");
    assert_eq!(server, holder.local_peer_id());

    join_and_converge(&holder, &joiner, server, None, space, &holder_key).await;
}
