// SPDX-License-Identifier: MIT OR Apache-2.0

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::BoxStream;
use iroh::Endpoint;
use iroh::endpoint::{Connection, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use p2panda_core::logs::Logs;
use p2panda_core::test_utils::setup_logging;
use p2panda_core::{AnyOperation, Hash, Operation, SeqNum, Topic, VerifyingKey};
use crate::codec::{into_codec_sink, into_codec_stream};
use p2panda_store::logs::LogEntry;
use p2panda_store::logs::LogStore;
use p2panda_store::topics::TopicStore;
use p2panda_sync::FromSync;
use p2panda_sync::protocols::TopicLogSyncEvent as Event;
use p2panda_sync::test_utils::{Peer, TestTopicSyncMessage};
use p2panda_sync::traits::Protocol;
use tokio_stream::StreamExt;

use crate::LogSync;
use crate::test_utils::{TestNode, loopback_addr, test_args};

#[derive(Clone, Debug, Default)]
struct ReleaseTrackedStore {
    lifetime: Arc<()>,
}

impl ReleaseTrackedStore {
    fn live_handles(&self) -> usize {
        Arc::strong_count(&self.lifetime)
    }
}

impl LogStore<AnyOperation, VerifyingKey, u64, SeqNum, Hash> for ReleaseTrackedStore {
    type Error = Infallible;

    async fn get_latest_entry_tx(
        &self,
        _author: &VerifyingKey,
        _log_id: &u64,
    ) -> Result<Option<AnyOperation>, Self::Error> {
        Ok(None)
    }

    async fn get_log_heights(
        &self,
        _author: &VerifyingKey,
        _logs: &[u64],
    ) -> Result<Option<BTreeMap<u64, SeqNum>>, Self::Error> {
        Ok(None)
    }

    async fn get_log_size(
        &self,
        _author: &VerifyingKey,
        _log_id: &u64,
        _after: Option<SeqNum>,
        _until: Option<SeqNum>,
    ) -> Result<Option<(u32, u32)>, Self::Error> {
        Ok(None)
    }

    fn log_entries(
        &self,
        _author: &VerifyingKey,
        _log_id: &u64,
        _after: Option<SeqNum>,
        _until: Option<SeqNum>,
    ) -> Result<BoxStream<'static, Result<LogEntry<AnyOperation, u64>, Self::Error>>, Self::Error>
    {
        Ok(Box::pin(futures_util::stream::empty()))
    }

    async fn prune_entries_tx(
        &self,
        _author: &VerifyingKey,
        _log_id: &u64,
        _until: &SeqNum,
    ) -> Result<u64, Self::Error> {
        Ok(0)
    }
}

impl TopicStore<Topic, VerifyingKey, u64> for ReleaseTrackedStore {
    type Error = Infallible;

    async fn associate_tx(
        &self,
        _topic: &Topic,
        _author: &VerifyingKey,
        _data_id: &u64,
    ) -> Result<bool, Self::Error> {
        Ok(false)
    }

    async fn remove_tx(
        &self,
        _topic: &Topic,
        _author: &VerifyingKey,
        _data_id: &u64,
    ) -> Result<bool, Self::Error> {
        Ok(false)
    }

    async fn resolve(
        &self,
        _topic: &Topic,
    ) -> Result<BTreeMap<VerifyingKey, Vec<u64>>, Self::Error> {
        Ok(BTreeMap::new())
    }

    async fn resolve_topics(
        &self,
        _author: &VerifyingKey,
        _data_id: &u64,
    ) -> Result<Vec<Topic>, Self::Error> {
        Ok(Vec::new())
    }

    async fn topics(&self) -> Result<Vec<Topic>, Self::Error> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn shutdown_waits_until_topic_managers_release_the_store() {
    setup_logging();

    let node = TestNode::spawn_with_args(test_args(), None).await;
    let store = ReleaseTrackedStore::default();
    let log_sync = LogSync::<ReleaseTrackedStore, u64, ()>::builder(
        store.clone(),
        node.endpoint.clone(),
        node.gossip.clone(),
    )
    .protocol_id(b"p2panda-tests/store-release")
    .spawn()
    .await
    .unwrap();

    assert_eq!(
        store.live_handles(),
        2,
        "the top-level sync manager owns the store after spawn"
    );

    let _handle = log_sync.stream(Topic::random(), true).await.unwrap();
    assert_eq!(
        store.live_handles(),
        3,
        "the topic manager owns a second store handle while the stream is live"
    );

    log_sync.shutdown().await.unwrap();
    assert_eq!(
        store.live_handles(),
        1,
        "shutdown returns only after every actor-owned store handle is released"
    );
}

/// Dropping the stream handle asks the sync manager to close the topic, which used to drain the
/// topic manager without waiting for it. A `shutdown` racing that close then returned while the
/// topic manager still owned a store handle, so a durable backend was still locked. The leak is
/// timing dependent, so repeat the sequence many times.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_releases_topic_manager_store_immediately() {
    setup_logging();

    let node = TestNode::spawn_with_args(test_args(), None).await;
    for round in 0..300 {
        let store = ReleaseTrackedStore::default();
        let log_sync = LogSync::<ReleaseTrackedStore, u64, ()>::builder(
            store.clone(),
            node.endpoint.clone(),
            node.gossip.clone(),
        )
        .protocol_id(format!("p2panda-tests/store-release-loop-{round}").into_bytes())
        .spawn()
        .await
        .unwrap();

        let handle = log_sync.stream(Topic::random(), true).await.unwrap();
        drop(handle);

        let shutdown = |sync: LogSync<ReleaseTrackedStore, u64, ()>| async {
            sync.shutdown().await.unwrap();
            assert_eq!(
                store.live_handles(),
                1,
                "round {round}: a store handle outlived shutdown"
            );
        };
        tokio::join!(shutdown(log_sync.clone()), shutdown(log_sync));
    }
}

#[tokio::test]
async fn idle_shutdown_returns_promptly() {
    setup_logging();

    let node = TestNode::spawn_with_args(test_args(), None).await;
    let store = ReleaseTrackedStore::default();
    let log_sync = LogSync::<ReleaseTrackedStore, u64, ()>::builder(
        store.clone(),
        node.endpoint.clone(),
        node.gossip.clone(),
    )
    .protocol_id(b"p2panda-tests/idle-shutdown")
    .spawn()
    .await
    .unwrap();

    let _handle = log_sync.stream(Topic::random(), true).await.unwrap();

    let start = Instant::now();
    log_sync.shutdown().await.unwrap();
    let elapsed = start.elapsed();
    println!("idle shutdown took {elapsed:?}");

    assert_eq!(
        store.live_handles(),
        1,
        "shutdown released every store handle"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "an idle poller must not hold shutdown open: took {elapsed:?}"
    );
}

// Automatic discovery and explicit initiation can open concurrent sessions.
// Their topic-wide events may interleave; assert order within the selected
// session and still fail on lag, closure, or a missing expected event.
async fn session_event(
    subscription: &mut crate::sync::SyncSubscription<Event<()>>,
    session_id: u64,
) -> Result<FromSync<Event<()>>, tokio_stream::wrappers::errors::BroadcastStreamRecvError> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = subscription
                .next()
                .await
                .expect("sync subscription closed")?;
            if event.session_id == session_id {
                return Ok(event);
            }
        }
    })
    .await
    .expect("selected sync session did not produce its next event")
}

#[tokio::test]
async fn shutdown_drains_live_sessions_and_forwards_their_final_event() {
    let topic: Topic = [93; 32].into();
    let mut bob = TestNode::spawn([92; 32], None).await;
    let mut alice = TestNode::spawn([91; 32], Some(bob.node_info())).await;
    bob.address_book
        .insert_node_info(alice.node_info())
        .await
        .unwrap();

    let bob_handle = bob.log_sync.stream(topic, true).await.unwrap();
    let alice_handle = alice.log_sync.stream(topic, true).await.unwrap();
    let mut events = alice_handle.subscribe().await.unwrap();
    alice_handle.initiate_session(bob.node_id());
    loop {
        if matches!(
            session_event(&mut events, 0).await.unwrap().event,
            Event::LiveModeStarted
        ) {
            break;
        }
    }

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        alice.log_sync.shutdown().await.unwrap();
        bob.log_sync.shutdown().await.unwrap();
    })
    .await
    .expect("two live peers must shut down without exhausting the poller timeout");

    assert!(matches!(
        session_event(&mut events, 0).await.unwrap().event,
        Event::SessionFinished { .. }
    ));
    drop(bob_handle);
}

#[tokio::test]
async fn e2e_log_sync() {
    setup_logging();

    let topic: Topic = [0; 32].into();
    let log_id = 0;

    let mut bob = TestNode::spawn([11; 32], None).await;
    let mut alice = TestNode::spawn([10; 32], Some(bob.node_info())).await;

    alice
        .client
        .create_operation(b"Hello from Alice", log_id)
        .await;
    alice
        .client
        .associate(&topic, &HashMap::from([(alice.client_id(), vec![log_id])]))
        .await;

    bob.client.create_operation(b"Hello from Bob", log_id).await;
    bob.client
        .associate(&topic, &HashMap::from([(bob.client_id(), vec![log_id])]))
        .await;

    let alice_handle = alice.log_sync.stream(topic, true).await.unwrap();
    let mut alice_subscription = alice_handle.subscribe().await.unwrap();

    let bob_handle = bob.log_sync.stream(topic, true).await.unwrap();
    let mut bob_subscription = bob_handle.subscribe().await.unwrap();

    alice_handle.initiate_session(bob.node_id());

    // NOTE: It's possible that Alice and Bob automatically start a second sync session at some
    // point during this test. For that reason we include the expected session id in all test
    // assertions.

    // Assert Alice receives the expected events.
    while let Some(event) = alice_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::SyncStarted { .. },
                ..
            })
        ) {
            break;
        };
    }

    while let Some(event) = alice_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::OperationReceived { .. },
                ..
            })
        ) {
            break;
        };
    }

    while let Some(event) = alice_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::SyncFinished { .. },
                ..
            })
        ) {
            break;
        };
    }

    while let Some(event) = alice_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::LiveModeStarted { .. },
                ..
            })
        ) {
            break;
        };
    }

    // Assert Bob receives the expected events.
    while let Some(event) = bob_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::SyncStarted { .. },
                ..
            })
        ) {
            break;
        };
    }

    while let Some(event) = bob_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::OperationReceived { .. },
                ..
            })
        ) {
            break;
        };
    }

    while let Some(event) = bob_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::SyncFinished { .. },
                ..
            })
        ) {
            break;
        };
    }

    while let Some(event) = bob_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::LiveModeStarted { .. },
                ..
            })
        ) {
            break;
        };
    }

    // Alice publishes a live message; require its exact signed operation id.
    let (header, _, body) = alice
        .client
        .create_operation(b"live message from Alice", log_id)
        .await;

    alice_handle
        .publish(Operation {
            hash: header.hash(),
            header,
            body: Some(body),
        })
        .unwrap();

    // Bob receives Alice's live message.
    while let Some(event) = bob_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::OperationReceived { .. },
                ..
            })
        ) {
            break;
        };
    }

    // Close Alice's stream to enforce stopping live session with Bob.
    alice_handle.close().await.unwrap();

    // Both peers observe a clean session close.
    while let Some(event) = bob_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::SessionFinished { .. },
                ..
            })
        ) {
            break;
        };
    }

    while let Some(event) = alice_subscription.next().await {
        if matches!(
            event,
            Ok(FromSync {
                session_id: 0,
                event: Event::SessionFinished { .. },
                ..
            })
        ) {
            break;
        };
    }
}

#[tokio::test]
async fn late_manager_syncs_over_an_active_gossip_overlay() {
    setup_logging();

    let topic: Topic = [7; 32].into();
    let log_id = 0;
    let mut bob = TestNode::spawn([21; 32], None).await;
    let mut alice = TestNode::spawn([20; 32], Some(bob.node_info())).await;

    alice
        .client
        .create_operation(b"existing Alice operation", log_id)
        .await;
    alice
        .client
        .associate(&topic, &HashMap::from([(alice.client_id(), vec![log_id])]))
        .await;
    bob.client
        .create_operation(b"existing Bob operation", log_id)
        .await;
    bob.client
        .associate(&topic, &HashMap::from([(bob.client_id(), vec![log_id])]))
        .await;

    // These original streams establish and retain the shared gossip overlay.
    let alice_handle = alice.log_sync.stream(topic, true).await.unwrap();
    let mut alice_events = alice_handle.subscribe().await.unwrap();
    let bob_handle = bob.log_sync.stream(topic, true).await.unwrap();
    let mut bob_events = bob_handle.subscribe().await.unwrap();
    alice_handle.initiate_session(bob.node_id());

    // Drain the initial sync sequence so the live operation is an explicit
    // proof that both peers are already neighbours before either late manager.
    let established = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        for _ in 0..4 {
            session_event(&mut alice_events, 0).await.unwrap();
            session_event(&mut bob_events, 0).await.unwrap();
        }
        let (header, _, body) = alice
            .client
            .create_operation(b"existing-overlay live operation", log_id)
            .await;
        let live_hash = header.hash();
        alice_handle
            .publish(Operation {
                hash: header.hash(),
                header,
                body: Some(body),
            })
            .unwrap();
        std::assert_matches!(
            session_event(&mut bob_events, 0).await,
            Ok(FromSync {
                event: Event::OperationReceived { operation, .. },
                ..
            }) if operation.hash == live_hash
        );
    })
    .await;
    assert!(
        established.is_ok(),
        "original peers did not establish a live shared overlay"
    );
    let protocol_id = b"p2panda-tests/recreated-manager";
    let (late_header, _, _) = bob
        .client
        .create_operation(b"late manager catch-up", log_id)
        .await;
    let late_hash = late_header.hash();
    let alice_late: LogSync<_, u64, ()> = LogSync::builder(
        alice.client.store.clone(),
        alice.endpoint.clone(),
        alice.gossip.clone(),
    )
    .protocol_id(protocol_id)
    .spawn()
    .await
    .unwrap();
    let bob_late: LogSync<_, u64, ()> = LogSync::builder(
        bob.client.store.clone(),
        bob.endpoint.clone(),
        bob.gossip.clone(),
    )
    .protocol_id(protocol_id)
    .spawn()
    .await
    .unwrap();
    let alice_late_handle = alice_late.stream(topic, true).await.unwrap();
    let _bob_late_handle = bob_late.stream(topic, true).await.unwrap();
    let mut late_events = alice_late_handle.subscribe().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let event = late_events
                .next()
                .await
                .expect("late event stream closed")
                .expect("late event stream failed");
            if matches!(event, FromSync { event: Event::OperationReceived { operation, .. }, .. }
                if operation.hash == late_hash)
            {
                break;
            }
        }
    })
    .await
    .expect("late manager must discover existing neighbours without a new neighbour event");
    drop(late_events);

    // Model a local lane being dropped and immediately reopened on the same
    // endpoint while its remote peer and shared gossip overlay stay alive.
    drop(alice_late_handle);
    drop(alice_late);
    let (late_header, _, _) = bob
        .client
        .create_operation(b"same ALPN catch-up", log_id)
        .await;
    let late_hash = late_header.hash();
    let alice_recreated: LogSync<_, u64, ()> = LogSync::builder(
        alice.client.store.clone(),
        alice.endpoint.clone(),
        alice.gossip.clone(),
    )
    .protocol_id(protocol_id)
    .spawn()
    .await
    .unwrap();
    let recreated_handle = alice_recreated.stream(topic, true).await.unwrap();
    let mut recreated_events = recreated_handle.subscribe().await.unwrap();
    let received = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let event = recreated_events.next().await.expect("recreated event stream closed").expect("recreated event stream failed");
            if matches!(event, FromSync { event: Event::OperationReceived { operation, .. }, .. } if operation.hash == late_hash) { break; }
        }
    }).await;
    assert!(
        received.is_ok(),
        "recreated same-ALPN manager never received the missed operation"
    );
    drop(alice_handle);
    drop(bob_handle);
}
#[tokio::test]
async fn e2e_three_party_sync() {
    setup_logging();

    let topic: Topic = [0; 32].into();
    let log_id = 0;

    let mut bob = TestNode::spawn([30; 32], None).await;
    let mut alice = TestNode::spawn([31; 32], Some(bob.node_info())).await;
    let mut carol = TestNode::spawn([32; 32], Some(alice.node_info())).await;

    alice
        .client
        .create_operation(b"Hello from Alice", log_id)
        .await;
    alice
        .client
        .associate(&topic, &HashMap::from([(alice.client_id(), vec![log_id])]))
        .await;

    bob.client.create_operation(b"Hello from Bob", log_id).await;
    bob.client
        .associate(&topic, &HashMap::from([(bob.client_id(), vec![log_id])]))
        .await;

    carol
        .client
        .create_operation(b"Hello from Carol", log_id)
        .await;
    carol
        .client
        .associate(&topic, &HashMap::from([(carol.client_id(), vec![log_id])]))
        .await;

    let alice_handle = alice.log_sync.stream(topic, true).await.unwrap();
    let mut alice_subscription = alice_handle.subscribe().await.unwrap();

    let bob_handle = bob.log_sync.stream(topic, true).await.unwrap();
    let mut bob_subscription = bob_handle.subscribe().await.unwrap();

    alice_handle.initiate_session(bob.node_id());

    // Assert Alice receives the expected events.
    let bob_id = bob.node_id();
    let event = alice_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            session_id: 0,
            remote,
            event: Event::SyncStarted { .. },
        }) if remote == bob_id
    );
    let event = alice_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::OperationReceived { .. },
            ..
        })
    );
    let event = alice_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::SyncFinished { .. },
            ..
        })
    );
    let event = alice_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::LiveModeStarted,
            ..
        })
    );

    // Assert Bob receives the expected events.
    let alice_id = alice.node_id();
    let event = bob_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            session_id: 0,
            remote,
            event: Event::SyncStarted { .. },
        }) if remote == alice_id
    );
    let event = bob_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::OperationReceived { .. },
            ..
        })
    );
    let event = bob_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::SyncFinished { .. },
            ..
        })
    );
    let event = bob_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::LiveModeStarted,
            ..
        })
    );

    // Alice publishes a live mode message.
    let (header, _, body) = alice
        .client
        .create_operation(b"live message from Alice", log_id)
        .await;
    alice_handle
        .publish(Operation {
            hash: header.hash(),
            header,
            body: Some(body),
        })
        .unwrap();

    // Bob receives Alice's live message.
    let event = bob_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::OperationReceived { .. },
            ..
        })
    );

    // Carol creates her stream and initiates sync with Alice.
    let carol_handle = carol.log_sync.stream(topic, true).await.unwrap();
    let mut carol_subscription = carol_handle.subscribe().await.unwrap();

    carol_handle.initiate_session(alice.node_id());

    let event = carol_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            session_id: 0,
            event: Event::SyncStarted { .. },
            ..
        })
    );
    let event = carol_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::OperationReceived { .. },
            ..
        })
    );
    let event = carol_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::OperationReceived { .. },
            ..
        })
    );
    let event = carol_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::SyncFinished { .. },
            ..
        })
    );
    let event = carol_subscription.next().await.unwrap();
    std::assert_matches!(
        event,
        Ok(FromSync {
            event: Event::LiveModeStarted,
            ..
        })
    );
}

#[tokio::test]
async fn unsubscribe_from_gossip_after_drop() {
    setup_logging();

    let sync_topic: Topic = [0; 32].into();

    let alice = TestNode::spawn([73; 32], None).await;
    let alice_handle = alice.log_sync.stream(sync_topic, true).await.unwrap();

    let mut watcher = alice
        .address_book
        .watch_node_topics(alice.node_id(), false)
        .await
        .unwrap();

    while let Some(event) = watcher.recv().await {
        if !event.value.contains(&sync_topic) && event.value.len() == 1 {
            break;
        }
    }

    drop(alice_handle);

    while let Some(event) = watcher.recv().await {
        if event.value.is_empty() {
            break;
        }
    }
}

const ALPN: &[u8] = b"iroh/smol/0";

#[derive(Debug, Clone, Default)]
struct TestProtocol {}

impl ProtocolHandler for TestProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let _ = connection.accept_bi().await;
        // No need to do anything else here as we expect the connection to immediately close.
        Ok(())
    }

    async fn shutdown(&self) {}
}

#[tokio::test]
async fn panic_on_sink_closure_after_error_regression() {
    // This is a regression test for an issue where chaining adaptors on the message sink in
    // TopicLogSync was causing a panic under certain error conditions:
    // https://github.com/p2panda/p2panda/issues/970
    //
    // The issue could only be reproduced when using an actual QUIC stream as the underlying
    // transport. Here we use a connection between two iroh endpoints.
    setup_logging();

    let topic = Topic::random();
    let mut peer = Peer::new(0).await;
    peer.associate(&topic, &Logs::default()).await;

    let (session, _events_rx, _live_tx) = peer.topic_sync_protocol(topic.clone(), true);

    let acceptor = Endpoint::bind(presets::Minimal).await.unwrap();
    let acceptor_router = Router::builder(acceptor)
        .accept(ALPN, TestProtocol::default())
        .spawn();
    let addr = loopback_addr(acceptor_router.endpoint());

    let initiator = Endpoint::bind(presets::Minimal).await.unwrap();
    let connection = initiator.connect(addr, ALPN).await.unwrap();
    let (tx, rx) = connection.open_bi().await.unwrap();
    let mut tx = into_codec_sink::<TestTopicSyncMessage, _>(tx);
    let mut rx = into_codec_stream::<TestTopicSyncMessage, _>(rx);

    let handle = tokio::spawn(async move { session.run(&mut tx, &mut rx).await });

    // Unexpectedly closing the connection here on the "initiator" side causes the initial sync
    // protocol (before live-mode) to end with an error. After the error is correctly handled
    // sink.close() is called and _this_ causes a panic in the underlying message sink due to the
    // way it was wrapped in both a .with() and .sink_map_err() adaptor. The panic is caused
    // because both these wrappers end up calling poll_close() and doing this after the sink is
    // already in a closed state causes an error. The fix is to introduce a custom Sink wrapper
    // instead of chaining adaptors.
    connection.close(0u32.into(), b"testing");
    let result = handle.await.unwrap();
    assert!(result.is_err());
    acceptor_router.shutdown().await.unwrap();
    initiator.close().await;
}
