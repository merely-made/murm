// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Gossip between tagged peers, and the peer directory's two facts.

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gossip_propagates_ops_between_subscribed_peers() {
    let topic = [0x5e; 32];
    let alice = gossiping([20; 32]).await;
    let bob = gossiping([21; 32]).await;
    let (alice_id, bob_id) = (alice.local_peer_id(), bob.local_peer_id());
    // Explicit bootstrap; discovery does this in production.
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    alice.set_topics(bob_id, &[topic]).await.unwrap();
    bob.add_peer(alice.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    bob.set_topics(alice_id, &[topic]).await.unwrap();
    let alice_handle = alice.subscribe(topic).await.expect("alice subscribe");
    let bob_handle = bob.subscribe(topic).await.expect("bob subscribe");
    delivered(
        &alice_handle,
        &bob_handle,
        b"a synced space operation",
        "bob receiving alice's broadcast",
    )
    .await;
}

/// A known address is not a live path, and the peer directory must say which
/// it has: the distinction that hid a dead link for hours on 2026-08-03.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_peer_directory_separates_a_known_address_from_a_live_path() {
    let topic = [0x5b; 32];
    let alice = gossiping([90; 32]).await;
    let bob = gossiping([91; 32]).await;
    let bob_id = bob.local_peer_id();

    // Alice learns where Bob lives, and does not speak to him.
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    alice.set_topics(bob_id, &[topic]).await.unwrap();
    let known = alice
        .peers_for_topic(topic)
        .await
        .expect("directory")
        .into_iter()
        .find(|peer| peer.peer == bob_id)
        .expect("a peer with a registered address is in the directory");
    assert!(known.reachable, "his address is known");
    assert!(!known.connected, "nothing has been sent yet");

    // Talk over gossip; only Alice tags, so only Alice dials, and Bob joins
    // first because gossip drops a join for a topic not yet subscribed.
    bob.add_peer(alice.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let bob_handle = bob.subscribe(topic).await.expect("bob subscribe");
    let alice_handle = alice.subscribe(topic).await.expect("alice subscribe");
    delivered(
        &alice_handle,
        &bob_handle,
        b"traffic that forms a real path",
        "a message over the overlay",
    )
    .await;
    within("reads connected", Duration::from_secs(20), async {
        loop {
            let directory = alice.peers_for_topic(topic).await.expect("directory");
            if directory
                .iter()
                .any(|peer| peer.peer == bob_id && peer.connected)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await;

    // The cached-address rung: a connected peer's addresses serialize to a
    // ticket that round-trips and names the same peer.
    let carrier = alice.carrier();
    let ticket = carrier
        .peer_ticket(bob_id)
        .await
        .expect("ticket query")
        .expect("a connected peer has addresses to serialize");
    let parsed = alice
        .add_peer_ticket(&ticket)
        .await
        .expect("the cached hint round-trips through the ticket codec");
    assert_eq!(parsed, bob_id);
    let paths = carrier.peer_paths(bob_id).await.expect("path query");
    let active: Vec<_> = paths.iter().filter(|path| path.active).collect();
    assert!(
        active
            .iter()
            .any(|path| matches!(path.addr, transport::PeerAddr::Direct(_))),
        "a connected peer reports its active direct path: {paths:?}"
    );
    let (named, carried) = transport::decode_peer_ticket(&ticket).expect("decode the hint");
    assert_eq!(named, bob_id);
    for path in &active {
        assert!(carried.contains(&path.addr), "{path:?} not in {carried:?}");
    }
}

/// Pairing plan D1b: a peer tagged by id before any address is known is joined
/// once its address arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_tagged_before_its_address_is_joined_once_the_address_arrives() {
    let topic = [0x6c; 32];
    let alice = gossiping([120; 32]).await;
    let bob = gossiping([121; 32]).await;
    let bob_id = bob.local_peer_id();

    alice.set_topics(bob_id, &[topic]).await.unwrap();
    let listed = alice
        .peers_for_topic(topic)
        .await
        .expect("directory")
        .into_iter()
        .find(|peer| peer.peer == bob_id)
        .expect("a peer tagged by id is listed before any address is known");
    assert!(!listed.reachable && !listed.connected, "{listed:?}");

    let alice_handle = alice.subscribe(topic).await.expect("alice subscribe");
    let bob_handle = bob.subscribe(topic).await.expect("bob subscribe");
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    delivered(
        &alice_handle,
        &bob_handle,
        b"joined after the address arrived",
        "alice joining bob once his address arrived",
    )
    .await;
}
