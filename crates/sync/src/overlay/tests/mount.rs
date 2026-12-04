// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The mount: what starts on a bound carrier, what the carrier and the
//! overlay agree on, and what dropping the overlay leaves.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use transport::Alpn;
use transport::iroh_transport::network::salted_alpn;

use super::*;
use crate::overlay::{DiscoveryConfig, MdnsDiscoveryMode};

#[test]
fn the_carrier_salts_alpns_as_the_overlay_does() {
    assert_eq!(
        transport::iroh_transport::DEFAULT_NETWORK_ID,
        murm_overlay::DEFAULT_NETWORK_ID
    );
    let networks = [murm_overlay::DEFAULT_NETWORK_ID, [0; 32], [0xab; 32]];
    let alpns: [&[u8]; 4] = [b"", b"mere/test/v1", GOSSIP_ALPN, b"/iroh-bytes/4"];
    for network in networks {
        for alpn in alpns {
            assert_eq!(
                salted_alpn(alpn, &network),
                murm_overlay::hash_protocol_id_with_network_id(alpn, network),
                "{:?} on {network:?}",
                String::from_utf8_lossy(alpn)
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(
    windows,
    ignore = "opens an mDNS socket on every interface: runs on the Linux host (long-runs D5 (4))"
)]
async fn mounts_with_mdns_discovery() {
    let overlay = mounted(
        [9; 32],
        IrohOverlay::builder().mdns(MdnsDiscoveryMode::Active),
    )
    .await;
    assert!(overlay.endpoint_addr().await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounts_with_random_walk_discovery() {
    let overlay = mounted([11; 32], IrohOverlay::builder().discovery()).await;
    assert!(overlay.endpoint_addr().await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(
    windows,
    ignore = "opens an mDNS socket on every interface: runs on the Linux host (long-runs D5 (4))"
)]
async fn mounts_with_mdns_and_random_walk_together() {
    let config = DiscoveryConfig {
        random_walkers_count: 4,
        ..DiscoveryConfig::default()
    };
    let overlay = mounted(
        [12; 32],
        IrohOverlay::builder()
            .mdns(MdnsDiscoveryMode::Active)
            .discovery_config(config),
    )
    .await;
    assert!(overlay.endpoint_addr().await.is_ok());
}

/// Dropping the overlay stops gossip and leaves the carrier's endpoint open:
/// the same carrier still accepts its own protocol, and the peer's dial of the
/// gossip ALPN, accepted before the drop, is refused after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_the_overlay_leaves_the_carrier_up() {
    let alpn = Alpn::new("mere/test/after-overlay/v1");
    let topic = [0x3d; 32];
    let (builder, _) = carrier_builder([60; 32]);
    let carrier = Arc::new(
        builder
            .loopback()
            .alpns(vec![alpn.clone()])
            .bind()
            .await
            .expect("bind alice"),
    );
    let alice = IrohOverlay::builder()
        .gossip()
        .mount(Arc::clone(&carrier))
        .await
        .expect("mount alice");
    let bob = gossiping([61; 32]).await;
    let (alice_id, bob_id) = (alice.local_peer_id(), bob.local_peer_id());
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    alice.set_topics(bob_id, &[topic]).await.unwrap();
    bob.add_peer(alice.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let bob_handle = bob.subscribe(topic).await.unwrap();
    let alice_handle = alice.subscribe(topic).await.unwrap();
    delivered(&alice_handle, &bob_handle, b"before the drop", "gossip").await;

    // The control: Alice's carrier accepts the gossip ALPN while mounted.
    let gossip_wire = salted_alpn(GOSSIP_ALPN, &carrier.network_id());
    let dial_gossip = || bob.carrier().connect_exact(alice_id, &gossip_wire);
    let before = within("gossip dial", Duration::from_secs(10), dial_gossip()).await;
    before
        .expect("the mounted gossip ALPN accepts")
        .close(0u32.into(), b"control");

    drop(alice_handle);
    drop(alice);
    assert!(
        !carrier.endpoint().is_closed(),
        "the endpoint is still open"
    );

    // The overlay's actors hold clones of the mount until they stop, shortly
    // after the drop.
    within("gossip refusal", Duration::from_secs(10), async {
        while dial_gossip().await.is_ok() {}
    })
    .await;

    // The carrier's own protocol still accepts and carries bytes both ways.
    let listener = Arc::clone(&carrier);
    let serve = tokio::spawn({
        let alpn = alpn.clone();
        async move {
            let mut accepted = listener.accept(alpn).await.expect("accept");
            let mut buf = [0u8; 5];
            accepted.stream.read_exact(&mut buf).await.expect("read");
            accepted.stream.write_all(&buf).await.expect("echo");
            accepted.stream.flush().await.expect("flush");
            // Hold the stream until Bob is done reading.
            let _ = accepted.stream.read(&mut [0u8; 1]).await;
            buf
        }
    });
    let echoed = within("echo after the drop", Duration::from_secs(20), async {
        let mut stream = bob.carrier().connect(alice_id, alpn.clone()).await?;
        stream.write_all(b"still").await.expect("write");
        stream.flush().await.expect("flush");
        let mut back = [0u8; 5];
        stream.read_exact(&mut back).await.expect("read back");
        stream.shutdown().await.expect("shutdown");
        Ok::<_, transport::TransportError>(back)
    })
    .await
    .expect("bob reaches alice's carrier after her overlay dropped");
    assert_eq!(&echoed, b"still");
    assert_eq!(&serve.await.unwrap(), b"still");
    assert_eq!(
        Arc::strong_count(&carrier),
        1,
        "the overlay let go of its share of the carrier"
    );
    drop(bob_handle);
    carrier.close().await.unwrap();
    close_quietly(&bob, "bob").await;
}

/// A clone of the first overlay's mount outlives it, into a second overlay on
/// the same carrier. Dropping the clone leaves the second one's gossip mounted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_clone_leaves_the_next_overlays_protocols() {
    let (builder, _) = carrier_builder([72; 32]);
    let carrier = Arc::new(builder.loopback().bind().await.expect("bind alice"));
    let bob = gossiping([73; 32]).await;
    let mount = || IrohOverlay::builder().gossip().mount(Arc::clone(&carrier));
    let first = mount().await.expect("first mount");
    let held = first.handle().clone();
    drop(first);
    // Long enough for the first overlay's actors to stop: `held` is then the
    // last clone, and dropping it is the withdrawal.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let second = mount().await.expect("second mount");
    bob.add_peer(second.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let gossip_wire = salted_alpn(GOSSIP_ALPN, &carrier.network_id());
    let dial = || {
        bob.carrier()
            .connect_exact(second.local_peer_id(), &gossip_wire)
    };
    dial().await.expect("the second mount accepts");
    drop(held);
    dial().await.expect("the second mount still accepts");
}

/// iroh-gossip's ALPN, which the overlay salts and mounts.
const GOSSIP_ALPN: &[u8] = b"/iroh-gossip/1";

/// Alice mounted with `capacity` observed addresses; Bob, a bare carrier she
/// has no address for, dials her once on a Mere ALPN. Then Alice dials Bob
/// back by id on that ALPN and they exchange a byte.
async fn dial_back(seeds: (u8, u8), capacity: usize) -> Result<(), String> {
    let alpn = Alpn::new("mere/test/dial-back/v1");
    let (builder, _) = carrier_builder([seeds.0; 32]);
    let carrier = builder.loopback().alpns(vec![alpn.clone()]).bind();
    let carrier = Arc::new(
        within("bind alice", Duration::from_secs(10), carrier)
            .await
            .unwrap(),
    );
    let alice = IrohOverlay::builder()
        .observed_address_capacity(capacity)
        .mount(carrier)
        .await
        .unwrap();
    let (builder, bob_id) = carrier_builder([seeds.1; 32]);
    let bob = builder
        .loopback()
        .alpns(vec![alpn.clone()])
        .bind()
        .await
        .unwrap();
    bob.add_peer(alice.endpoint_addr().await.unwrap())
        .await
        .unwrap();

    let mut inbound = bob
        .connect(alice.local_peer_id(), alpn.clone())
        .await
        .unwrap();
    inbound.write_all(b"i").await.unwrap();
    inbound.flush().await.unwrap();
    let mut accepted = alice.accept(alpn.clone()).await.unwrap();
    assert_eq!(accepted.peer, Some(bob_id), "authenticated inbound");
    assert_eq!(accepted.stream.read_u8().await.unwrap(), b'i');

    let serve = async {
        let mut back = bob.accept(alpn.clone()).await.map_err(|e| e.to_string())?;
        back.stream.read_u8().await.map_err(|e| e.to_string())
    };
    let dial = async {
        // The observed address reaches the cache through the outcome feed.
        let mut last = String::new();
        for _ in 0..25 {
            match alice.connect(bob_id, alpn.clone()).await {
                Ok(mut stream) => {
                    stream.write_all(b"b").await.map_err(|e| e.to_string())?;
                    stream.flush().await.map_err(|e| e.to_string())?;
                    return Ok(stream);
                },
                Err(error) => last = error.to_string(),
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err(last)
    };
    let outcome = tokio::select! {
        dialled = dial => dialled.map(|_| ()),
        served = serve => served.map(|byte| assert_eq!(byte, b'b')),
    };
    drop((inbound, accepted));
    close_quietly(&alice, "alice").await;
    let _ = bob.close().await;
    outcome
}

/// A peer known only from an authenticated inbound connection is dialled
/// back on a Mere ALPN, as the old endpoint actor resolved: the address book,
/// then observed addresses. The control turns the observed addresses off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_seen_only_inbound_is_dialled_back() {
    dial_back(
        (62, 63),
        murm_overlay::iroh_endpoint::DEFAULT_OBSERVED_ADDRESS_CAPACITY,
    )
    .await
    .expect("dial back through the observed address");
    let refused = dial_back((64, 65), 0).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.contains("does not have any iroh address info")),
        "the control: with no observed addresses there is nothing to dial: {refused:?}"
    );
}

/// The overlay's signer signs with the carrier's key, and signs nothing once
/// the carrier is gone (decision 2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_signer_fails_once_the_carrier_is_gone() {
    let (builder, _) = carrier_builder([66; 32]);
    let carrier = Arc::new(builder.loopback().bind().await.unwrap());
    let signer = crate::overlay::IrohCarrier(Arc::clone(&carrier)).signer();
    let signature = signer(b"record").expect("signs while the carrier is up");
    let key = p2panda_core::VerifyingKey::from_bytes(&carrier.local_peer_id().to_bytes()).unwrap();
    assert!(key.verify(b"record", &signature), "the carrier's own key");
    carrier.close().await.unwrap();
    drop(carrier);
    assert!(signer(b"record").is_none(), "no carrier, no signature");
}
