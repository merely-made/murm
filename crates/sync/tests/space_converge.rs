// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A joined space converges the same way on every carrier
//! (murm_under_p2mere B4).
//!
//! Three peers in a line: Ada and Cyd each know only Bo, and Bo knows no
//! one. Ada and Cyd dial Bo; Bo syncs with both because they dialed in.
//! History each side wrote before joining reaches all three, and an
//! operation Ada publishes afterwards reaches Cyd only through Bo's relay.
//! Only the carrier changes between the tests. iroh and I2P hosts admit on
//! the carrier's own proof; Reticulum's prove a key inside the link through
//! Noise (layer_map, phase Once). One line mixes them: Ada on iroh, Bo on
//! both, Cyd on Reticulum (layer_map, phase Legs).

#![cfg(all(feature = "reticulum", feature = "i2p"))]

mod support;

use std::sync::Arc;
use std::time::Duration;

use identity::UnassociatedKeypair;
use murm_sync::sync_lane::space_sync_alpn;
use murm_sync::{IrohOverlay, JoinedSpace, PeerList, SpaceHost, SpacePeer, sync_overlay_topic};
use p2panda_core::{SigningKey, Topic};
use transport::i2p::fixture::SamFixture;
use transport::i2p::{I2pSession, Key, TunnelProfile};
use transport::i2p_transport::I2pTransport;
use transport::memory::MemoryTransport;
use transport::retinue::endpoint::Endpoint;
use transport::retinue::identity::PrivateIdentity;
use transport::security::NativeSecured;
use transport::{
    IrohTransport, NetworkStampPolicy, PeerID, ReticulumInterface, ReticulumTransport, Transport,
};

use support::*;

const LANE: &[u8] = b"murm/test/space-converge/v1";

/// Ada, Bo and Cyd on `hosts`, in a line through Bo, whose session key is
/// `bo`.
async fn line_converges(hosts: [SpaceHost; 3], bo: SpacePeer) {
    let topic = Topic::random();
    let (ada_key, cyd_key) = (SigningKey::generate(), SigningKey::generate());
    let peers = [
        Peer::new(&topic, &[&ada_key, &cyd_key]),
        Peer::new(&topic, &[&ada_key, &cyd_key]),
        Peer::new(&topic, &[&ada_key, &cyd_key]),
    ];
    let ada_head = peers[0].author(&ada_key, 3).await;
    peers[2].author(&cyd_key, 2).await.unwrap();

    let to_bo = PeerList::new();
    to_bo.add(bo);
    let nobody = PeerList::new();
    let mut joined = Vec::new();
    for (index, (host, peer)) in hosts.iter().zip(&peers).enumerate() {
        let source = if index == 1 { &nobody } else { &to_bo };
        let space = JoinedSpace::<()>::join::<_, u64, _, _>(
            host,
            source,
            LANE,
            peer.store.clone(),
            topic,
            accept(peer),
        )
        .await
        .expect("join");
        joined.push(space);
    }
    let refs: Vec<&Peer> = peers.iter().collect();
    wait_for(&refs, 5, "catch-up").await;

    let late = peers[0].write(&ada_key, 3, ada_head).await;
    joined[0].publish(late).unwrap();
    wait_for(&refs, 6, "relay through Bo").await;
    assert!(joined[2].ops_received() >= 4, "Cyd counted what reached it");
    assert!(
        joined
            .iter()
            .all(|space| space.sync_status().sync_rounds >= 1)
    );

    tokio::time::timeout(Duration::from_secs(20), async {
        for space in joined {
            space.leave_and_wait().await.unwrap();
        }
    })
    .await
    .expect("spaces released their stores");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_line_converges_over_iroh() {
    let mut carriers = Vec::new();
    for seed in [61u8, 62, 63] {
        carriers.push(Arc::new(
            IrohTransport::builder_from_seed_ref(&[seed; 32])
                .loopback()
                .alpns(vec![space_sync_alpn()])
                .bind()
                .await
                .expect("bind iroh"),
        ));
    }
    let bo_addr = carriers[1].endpoint_addr().await.unwrap();
    for index in [0, 2] {
        carriers[index].add_peer(bo_addr.clone()).await.unwrap();
    }
    let bo = SpacePeer::new(carriers[1].local_peer_id());
    let hosts = carriers.iter().map(|c| SpaceHost::native(Arc::clone(c)));
    line_converges(hosts.collect::<Vec<_>>().try_into().unwrap(), bo).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_line_converges_over_reticulum() {
    let port = 47_895;
    let hub = Endpoint::new(PrivateIdentity::from_secret_bytes(&[8u8; 64]));
    hub.set_network_stamp_policy(NetworkStampPolicy::rns_1_6_0());
    hub.enable_routing();
    hub.listen_tcp(format!("127.0.0.1:{port}").parse().unwrap())
        .await
        .expect("hub listens");
    let mut hosts = Vec::new();
    let mut ids = Vec::new();
    for seed in [64u8, 65, 66] {
        let carrier = ReticulumTransport::builder(&key(seed))
            .network_stamps(NetworkStampPolicy::rns_1_6_0())
            .alpns(vec![space_sync_alpn()])
            .interfaces(vec![ReticulumInterface::TcpClient {
                addr: format!("127.0.0.1:{port}").parse().unwrap(),
            }])
            .announce_interval(Duration::from_secs(1))
            .connect_timeout(Duration::from_secs(30))
            .bind()
            .await
            .expect("bind reticulum");
        ids.push(carrier.local_peer_id());
        // The Mere convention: the transport identity is the session key.
        hosts.push(SpaceHost::noise(Arc::new(carrier), key(seed)));
    }
    line_converges(hosts.try_into().unwrap(), SpacePeer::new(ids[1])).await;
    drop(hub);
}

/// Ada on iroh alone, Bo on iroh and Reticulum, Cyd on Reticulum alone
/// (layer_map, phase Legs). Bo is one host proving one key on both
/// carriers, so what reaches it from Ada on iroh is relayed to Cyd on
/// Reticulum.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_line_converges_over_iroh_then_both_then_reticulum() {
    let port = 47_897;
    let hub = Endpoint::new(PrivateIdentity::from_secret_bytes(&[9u8; 64]));
    hub.set_network_stamp_policy(NetworkStampPolicy::rns_1_6_0());
    hub.enable_routing();
    hub.listen_tcp(format!("127.0.0.1:{port}").parse().unwrap())
        .await
        .expect("hub listens");
    let iroh = |seed: u8| async move {
        Arc::new(
            IrohTransport::builder(&key(seed))
                .loopback()
                .alpns(vec![space_sync_alpn()])
                .bind()
                .await
                .expect("bind iroh"),
        )
    };
    let reticulum = |seed: u8| async move {
        Arc::new(
            ReticulumTransport::builder(&key(seed))
                .network_stamps(NetworkStampPolicy::rns_1_6_0())
                .alpns(vec![space_sync_alpn()])
                .interfaces(vec![ReticulumInterface::TcpClient {
                    addr: format!("127.0.0.1:{port}").parse().unwrap(),
                }])
                .announce_interval(Duration::from_secs(1))
                .connect_timeout(Duration::from_secs(30))
                .bind()
                .await
                .expect("bind reticulum"),
        )
    };
    let (ada, bo_iroh) = (iroh(81).await, iroh(82).await);
    let (bo_reticulum, cyd) = (reticulum(82).await, reticulum(83).await);
    ada.add_peer(bo_iroh.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    // Both of Bo's carriers were built from Bo's key, so they share its id.
    assert_eq!(bo_iroh.local_peer_id(), bo_reticulum.local_peer_id());
    let bo = SpaceHost::builder()
        .native(Arc::clone(&bo_iroh))
        .noise(Arc::clone(&bo_reticulum), key(82))
        .build()
        .expect("one key on both carriers");
    let hosts = [SpaceHost::native(ada), bo, SpaceHost::noise(cyd, key(83))];
    line_converges(hosts, SpacePeer::new(bo_iroh.local_peer_id())).await;
    drop(hub);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_line_converges_over_i2p() {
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
    let bo = I2pTransport::new(
        session(true).await,
        &UnassociatedKeypair::generate(),
        vec![space_sync_alpn()],
    );
    let ticket = bo.ticket().unwrap();
    let mut dialers = Vec::new();
    for _ in 0..2 {
        let dialer = I2pTransport::new(
            session(false).await,
            &UnassociatedKeypair::generate(),
            vec![],
        )
        .with_connect_timeout(Duration::from_secs(5));
        dialer.add_peer_ticket(&ticket).expect("ticket");
        dialers.push(dialer);
    }
    // On the native path the carrier key is the session key; the
    // destination stays a route.
    let bo_peer = SpacePeer::new(bo.local_peer_id());
    let [ada, cyd]: [I2pTransport; 2] = dialers.try_into().ok().unwrap();
    let carriers = [Arc::new(ada), Arc::new(bo), Arc::new(cyd)];
    let hosts = carriers
        .each_ref()
        .map(|carrier| SpaceHost::native(Arc::clone(carrier)));
    line_converges(hosts, bo_peer).await;

    // One Noise handshake per connection: Bo set up the two connections Ada
    // and Cyd dialled, and each of them one. The native host runs none
    // inside a session (`SetupGuard::native` reads no byte).
    let [ada, bo, cyd] = &carriers;
    let accepted = bo.accept_setup_stats();
    assert_eq!((accepted.established, accepted.admitted), (2, 2));
    for dialer in [ada, cyd] {
        let dialled = dialer.dial_setup_stats();
        assert_eq!((dialled.established, dialled.admitted), (1, 1));
    }
    fixture.shutdown().await;
}

/// Compiles only for a carrier whose streams carry no proof of their own:
/// where that bound holds, the second impl makes `probe` ambiguous.
trait ProvesNoPeer<Marker> {
    fn probe() {}
}
impl<C> ProvesNoPeer<()> for C {}
struct Proves;
impl<C> ProvesNoPeer<Proves> for C
where
    C: Transport,
    C::Stream: NativeSecured,
{
}

/// Reticulum reports no proved peer, so `SpaceHost::native` does not take
/// it: the check is the compiler's. It still serves through Noise, as the
/// Reticulum line above does.
#[test]
fn a_carrier_that_proves_no_peer_cannot_take_the_native_path() {
    <ReticulumTransport as ProvesNoPeer<_>>::probe();
    <MemoryTransport as ProvesNoPeer<_>>::probe();
    // The carriers whose streams prove their peer do.
    let _: fn(Arc<I2pTransport>) -> SpaceHost = SpaceHost::native;
    let _: fn(Arc<IrohTransport>) -> SpaceHost = SpaceHost::native;
    let _ = |carrier: Arc<ReticulumTransport>| SpaceHost::noise(carrier, key(1));
}

/// Two peers that each list the other dial at once; both keep the session
/// the smaller id dialed, and stay live on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peers_that_dial_each_other_keep_one_session() {
    let mut carriers = Vec::new();
    for seed in [72u8, 73] {
        carriers.push(Arc::new(
            IrohTransport::builder_from_seed_ref(&[seed; 32])
                .loopback()
                .alpns(vec![space_sync_alpn()])
                .bind()
                .await
                .expect("bind iroh"),
        ));
    }
    for (from, to) in [(0, 1), (1, 0)] {
        let addr = carriers[to].endpoint_addr().await.unwrap();
        carriers[from].add_peer(addr).await.unwrap();
    }
    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let sides = [
        Peer::new(&topic, &[&ada, &bea]),
        Peer::new(&topic, &[&ada, &bea]),
    ];
    let ada_head = sides[0].author(&ada, 3).await;
    sides[1].author(&bea, 2).await;
    let mut joined = Vec::new();
    for (index, side) in sides.iter().enumerate() {
        let other = PeerList::new();
        other.add(SpacePeer::new(carriers[1 - index].local_peer_id()));
        let host = SpaceHost::native(Arc::clone(&carriers[index]));
        joined.push(
            JoinedSpace::<()>::join::<_, u64, _, _>(
                &host,
                &other,
                LANE,
                side.store.clone(),
                topic,
                accept(side),
            )
            .await
            .expect("join"),
        );
    }
    let refs: Vec<&Peer> = sides.iter().collect();
    wait_for(&refs, 5, "mutual catch-up").await;
    // Past the redial interval: a losing session that kept redialing would
    // churn here, and the live one must still carry a new operation.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let late = sides[0].write(&ada, 3, ada_head).await;
    joined[0].publish(late).unwrap();
    wait_for(&refs, 6, "live after the tie-break").await;
    assert_eq!(
        joined[1].sync_status().sync_rounds,
        1,
        "one session, caught up once"
    );
    for space in joined {
        space.leave_and_wait().await.unwrap();
    }
}

/// The overlay's own host, with gossip neighbours as the peer source: what
/// a Mere node runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gossip_neighbours_converge_through_the_overlay_host() {
    let topic = Topic::random();
    let mount = |seed: u8| async move {
        let carrier = Arc::new(
            IrohTransport::builder_from_seed_ref(&[seed; 32])
                .loopback()
                .bind()
                .await
                .expect("bind iroh"),
        );
        IrohOverlay::builder()
            .gossip()
            .mount(carrier)
            .await
            .expect("mount")
    };
    let (left, right) = (mount(70).await, mount(71).await);
    left.add_peer(right.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    right
        .add_peer(left.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let overlay = sync_overlay_topic(*topic.as_bytes());
    left.set_topics(right.local_peer_id(), &[overlay])
        .await
        .unwrap();
    right
        .set_topics(left.local_peer_id(), &[overlay])
        .await
        .unwrap();

    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let sides = [
        Peer::new(&topic, &[&ada, &bea]),
        Peer::new(&topic, &[&ada, &bea]),
    ];
    sides[0].author(&ada, 3).await;
    sides[1].author(&bea, 2).await;
    let mut joined = Vec::new();
    for (overlay, side) in [&left, &right].into_iter().zip(&sides) {
        let (host, peers) = overlay.space_parts().expect("gossip is on");
        joined.push(
            JoinedSpace::<()>::join::<_, u64, _, _>(
                &host,
                &peers,
                LANE,
                side.store.clone(),
                topic,
                accept(side),
            )
            .await
            .expect("join"),
        );
    }
    let refs: Vec<&Peer> = sides.iter().collect();
    wait_for(&refs, 5, "gossip catch-up").await;
    for space in joined {
        space.leave_and_wait().await.unwrap();
    }
    let _: PeerID = left.local_peer_id();
}
