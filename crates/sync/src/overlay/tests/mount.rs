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

    let refused = within("gossip dial", Duration::from_secs(10), dial_gossip()).await;
    assert!(refused.is_err(), "a dropped overlay's gossip mount refuses");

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

/// iroh-gossip's ALPN, which the overlay salts and mounts.
const GOSSIP_ALPN: &[u8] = b"/iroh-gossip/1";
