// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The live rule against iroh's path: gossip decides on a subscribed
//! overlay, the carrier's open-connection count decides off it.

use tokio::io::AsyncWriteExt;
use transport::Alpn;

use super::*;

/// Both sides dialling at once must not read as a dead link while it delivers.
///
/// iroh then marks every address of the peer inactive for seconds at a time
/// while gossip keeps carrying traffic. The gap comes in about a quarter of
/// pairs, so pairs are made until the control, the same directory with iroh's
/// path deciding, has read the delivering link dead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_sides_dialling_at_once_stays_connected_while_the_link_delivers() {
    // 48 pairs: 3x a 16-pair run that never tripped, 5x the worst trip seen
    // (ruling 37).
    const PAIRS: u16 = 48;
    const WINDOW: Duration = Duration::from_secs(7);
    // Per pair, so no key or topic is shared with another pair or test.
    let numbered = |tag: u8, pair: u16, side: u8| {
        let mut bytes = [tag; 32];
        bytes[..2].copy_from_slice(&pair.to_le_bytes());
        bytes[2] = side;
        bytes
    };
    let mut control = None;
    for pair in 0..PAIRS {
        let topic = numbered(0xd0, pair, 0);
        let seeds = (numbered(0xd1, pair, 0), numbered(0xd1, pair, 1));
        let (alice, alice_handle, bob, bob_handle) = joined_pair(seeds, topic, true).await;
        let (alice_id, bob_id) = (alice.local_peer_id(), bob.local_peer_id());
        let to_bob = Traffic::start(alice_id, &alice_handle, &bob_handle);
        let to_alice = Traffic::start(bob_id, &bob_handle, &alice_handle);
        let joined = std::time::Instant::now();
        while !(to_bob.delivering() && to_alice.delivering()) {
            assert!(
                joined.elapsed() < Duration::from_secs(20),
                "pair {pair}: no delivery both ways in 20 s (to bob {}, to alice {})",
                to_bob.delivering(),
                to_alice.delivering()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let delivering = std::time::Instant::now();
        while delivering.elapsed() < WINDOW {
            let at = delivering.elapsed();
            assert!(
                to_bob.delivering() && to_alice.delivering(),
                "pair {pair}: the link stopped delivering at {at:?}"
            );
            for (me, other) in [(&alice, bob_id), (&bob, alice_id)] {
                assert!(
                    reads_connected(me, other, topic, LiveRule::Live).await,
                    "pair {pair}: a delivering link read not connected at {at:?}"
                );
                if control.is_none() && !reads_connected(me, other, topic, LiveRule::Path).await {
                    control = Some((pair, at));
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        println!("pair {pair}: connected throughout {WINDOW:?}; control so far {control:?}");
        drop((to_bob, to_alice, alice_handle, bob_handle));
        close_quietly(&alice, "alice").await;
        close_quietly(&bob, "bob").await;
        if control.is_some() {
            break;
        }
    }
    let (pair, at) = control.unwrap_or_else(|| {
        panic!("iroh's path never read a delivering link dead in {PAIRS} pairs: this run proves nothing")
    });
    println!("control: pair {pair}'s path read the delivering link dead {at:?} in");
}

/// A peer that closes reads not connected as soon as gossip reports it down,
/// though iroh keeps its path active for about a minute. One-way dial, so the
/// path is honestly active before the close.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_peer_reads_not_connected_once_its_neighbour_goes_down() {
    let topic = [0xe1; 32];
    let (alice, alice_handle, bob, bob_handle) =
        joined_pair(([240; 32], [241; 32]), topic, false).await;
    let bob_id = bob.local_peer_id();
    let to_bob = Traffic::start(alice.local_peer_id(), &alice_handle, &bob_handle);
    within(
        "connected by gossip and path",
        Duration::from_secs(20),
        async {
            while !(to_bob.delivering()
                && reads_connected(&alice, bob_id, topic, LiveRule::Live).await
                && reads_connected(&alice, bob_id, topic, LiveRule::Path).await)
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        },
    )
    .await;
    let listed = alice.peers_for_topic(topic).await.unwrap();
    assert!(
        listed.iter().all(|peer| peer.on_overlay),
        "subscribed, so gossip decides: {listed:?}"
    );

    drop((to_bob, bob_handle));
    let stopped = std::time::Instant::now();
    within("close", Duration::from_secs(10), bob.close())
        .await
        .unwrap();
    let closed = stopped.elapsed();
    drop(bob);
    let not_connected = within("not connected", Duration::from_secs(10), async {
        while reads_connected(&alice, bob_id, topic, LiveRule::Live).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stopped.elapsed()
    })
    .await;
    let neighbour = reads_connected(&alice, bob_id, topic, LiveRule::NoCount).await;
    let path = reads_connected(&alice, bob_id, topic, LiveRule::Path).await;
    println!(
        "stopped peer: close returned in {closed:?}; not connected {not_connected:?} \
         after close began; still a neighbour {neighbour}; path still active {path}"
    );
    assert!(
        !neighbour,
        "not connected because gossip reports the peer down"
    );
    assert!(
        not_connected < Duration::from_secs(2),
        "a closed peer reads not connected within a second or so: {not_connected:?}"
    );
    assert!(
        path,
        "the control: iroh still holds the closed peer's path active"
    );
    drop(alice_handle);
    close_quietly(&alice, "alice").await;
}

/// Gossip opens its own connections, and the carrier counts them (rulings
/// 47, 48). The carrier half, a protocol mounted from outside, is
/// `mere-transport`'s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_gossip_opens_are_counted() {
    let topic = [0x8e; 32];
    let (alice, alice_handle, bob, bob_handle) =
        joined_pair(([146; 32], [147; 32]), topic, false).await;
    let bob_id = bob.local_peer_id();
    let to_bob = Traffic::start(alice.local_peer_id(), &alice_handle, &bob_handle);
    within("gossip delivers", Duration::from_secs(20), async {
        while !to_bob.delivering() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        alice.carrier().open_connections(bob_id) >= 1,
        "gossip's connection is counted, and no other is open"
    );
    drop((to_bob, alice_handle, bob_handle));
    close_quietly(&alice, "alice").await;
    close_quietly(&bob, "bob").await;
}

/// Off the overlay, a peer that closes reads not connected within a second.
/// The control is iroh's path, still active then, so the count decided.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_off_the_overlay_that_closes_reads_not_connected_within_a_second() {
    let alpn = Alpn::new("mere/test/held/v1");
    let topic = [0x8d; 32];
    let alice = mounted([148; 32], IrohOverlay::builder()).await;
    let (builder, bob_id) = carrier_builder([149; 32]);
    let bob = builder
        .alpns(vec![alpn.clone()])
        .loopback()
        .bind()
        .await
        .unwrap();
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    alice.set_topics(bob_id, &[topic]).await.unwrap();
    let mut stream = alice.connect(bob_id, alpn).await.unwrap();
    stream.write_all(b"held").await.unwrap();
    stream.flush().await.unwrap();
    within("connected by both rules", Duration::from_secs(10), async {
        while !(reads_connected(&alice, bob_id, topic, LiveRule::Live).await
            && reads_connected(&alice, bob_id, topic, LiveRule::Path).await)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let listed = alice.peers_for_topic(topic).await.unwrap();
    assert!(
        listed.iter().all(|peer| !peer.on_overlay),
        "not subscribed, so the count decides: {listed:?}"
    );

    let closing = std::time::Instant::now();
    let (closed, not_connected) = tokio::join!(
        within("close", Duration::from_secs(10), bob.close()),
        within("not connected", Duration::from_secs(5), async {
            while reads_connected(&alice, bob_id, topic, LiveRule::Live).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            closing.elapsed()
        }),
    );
    closed.unwrap();
    drop(bob);
    let path = reads_connected(&alice, bob_id, topic, LiveRule::Path).await;
    println!(
        "closed peer off the overlay: not connected {not_connected:?}; path still active {path}"
    );
    assert!(
        not_connected < Duration::from_secs(1),
        "a closed peer reads not connected within a second: {not_connected:?}"
    );
    assert!(
        path,
        "the control: iroh still lists the closed peer's path active, so the count decided"
    );
    drop(stream);
    close_quietly(&alice, "alice").await;
}
