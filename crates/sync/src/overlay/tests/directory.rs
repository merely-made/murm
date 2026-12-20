use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gossip_propagates_ops_between_subscribed_peers() {
    let topic = [0x5e; 32];
    let alice = gossiping([20; 32]).await;
    let bob = gossiping([21; 32]).await;
    let (alice_id, bob_id) = (alice.local_peer_id(), bob.local_peer_id());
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_peer_directory_separates_a_known_address_from_a_live_path() {
    let topic = [0x5b; 32];
    let alice = gossiping([90; 32]).await;
    let bob = gossiping([91; 32]).await;
    let bob_id = bob.local_peer_id();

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
