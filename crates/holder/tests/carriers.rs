use std::time::Duration;

use murm_holder::{
    Dial, DialError, HolderTarget, Reach, ReplicationStatus, RoundError, TransportDialer, push,
    request_acks,
};
use murm_resolve::{Holder, LogAddress, Resolver, TransportAdapter, release_alpn};
use murm_sync::StreamSyncOutcome;
use stickleback::edition::EditionWriter;
use transport::memory::MemoryTransport;
use transport::{PeerID, Transport};

mod support;
use support::*;

const PATIENCE: Duration = Duration::from_secs(90);

async fn pull_counting(
    reader_holds: &Publisher,
    server: &Publisher,
) -> (murm_resolve::Resolved, StreamSyncOutcome) {
    let (reader_t, server_t) = MemoryTransport::pair(id_of(&key(61)), id_of(&key(62)));
    let resolver = Resolver::new().with(
        TransportAdapter::new("memory", reader_t, key(63))
            .with_peers(vec![server_t.local_peer_id()]),
    );
    let address = LogAddress::new(server.log(), "index.gmi");
    let server_key = key(64);
    let serve = async {
        let accepted = server_t.accept(release_alpn()).await.unwrap();
        lane()
            .serve_noise_accepted(&server_key, accepted, |_| true, server.store.session())
            .await
    };
    let (resolved, _) = tokio::join!(
        resolver.resolve_from(&address, &[], &reader_holds.editions),
        serve
    );
    let mut resolved = resolved.unwrap();
    let outcome = resolved.attempts.remove(0).result.unwrap();
    (resolved, outcome)
}

async fn same_key(publisher: &Publisher, seeds: &[u8]) -> Publisher {
    let mut twin = Publisher {
        writer: EditionWriter::new(publisher.signer.clone()),
        signer: publisher.signer.clone(),
        editions: vec![],
        store: Holder::new(muniment::MemoryBackend::new()),
    };
    for seed in seeds {
        twin.publish(*seed).await;
    }
    twin
}

#[tokio::test]
async fn catch_up_sends_only_what_follows_the_held_head() {
    let publisher = Publisher::new(5).await;
    let held = same_key(&publisher, &[]).await;
    let held = Publisher {
        editions: publisher.editions[..3].to_vec(),
        ..held
    };
    let (resolved, outcome) = pull_counting(&held, &publisher).await;
    assert_eq!(outcome.received, 2);
    assert_eq!(resolved.chain.editions().len(), 5);

    let current = Publisher {
        editions: publisher.editions.clone(),
        ..held
    };
    let (resolved, outcome) = pull_counting(&current, &publisher).await;
    assert_eq!(outcome.received, 0);
    assert_eq!(resolved.chain.editions().len(), 5);
}

#[tokio::test]
async fn a_log_without_the_held_head_is_sent_whole() {
    let held = Publisher::new(3).await;
    let rival = same_key(&held, &[41, 42, 43, 44]).await;
    let (resolved, outcome) = pull_counting(&held, &rival).await;
    assert_eq!(outcome.received, 4);
    assert_eq!(resolved.chain.head().id.0, rival.head().0);
}

async fn serve_once<T: Transport>(
    node: &murm_holder::HolderNode,
    transport: &T,
    noise: identity::Ed25519Keypair,
    alpn: transport::Alpn,
) {
    let served = async {
        let accepted = transport.accept(alpn.clone()).await.unwrap();
        murm_sync::sync_lane::SyncLane::new(alpn, 4, transport::security::SetupLimits::default())
            .serve_noise_accepted(&noise, accepted, |_| true, node.service())
            .await
    };
    let _ = tokio::time::timeout(PATIENCE, served).await;
}

async fn push_memory(
    node: &murm_holder::HolderNode,
    publisher: &Publisher,
) -> Result<(), RoundError> {
    let (publisher_t, holder_t) = MemoryTransport::pair(id_of(&key(71)), id_of(&key(72)));
    let targets = [HolderTarget {
        holder: id_of(&key(2)),
        reach: Reach::Peer(holder_t.local_peer_id()),
    }];
    let dialer = TransportDialer::new("memory", publisher_t, key(73));
    let dialers: [&dyn Dial; 1] = [&dialer];
    let chain = publisher
        .store
        .chain(&publisher.log())
        .await
        .unwrap()
        .unwrap();
    let (mut rounds, ()) = tokio::join!(
        push(&chain, publisher.log(), &targets, &dialers),
        serve_once(node, &holder_t, key(2), release_alpn())
    );
    rounds.remove(0).result
}

#[tokio::test]
async fn a_push_lands_only_where_it_was_agreed_and_within_bounds() {
    let mut publisher = Publisher::new(2).await;
    let holder = node(2);
    assert!(matches!(
        push_memory(&holder, &publisher).await,
        Err(RoundError::Dial(DialError::NotHeld))
    ));
    assert_eq!(holder.head(&publisher.log()).await.unwrap(), None);

    let bounded = murm_holder::Retention {
        max_editions: 3,
        hold_until_ms: u64::MAX,
    };
    holder.agree(publisher.log(), bounded).unwrap();
    push_memory(&holder, &publisher).await.unwrap();
    assert_eq!(
        holder.head(&publisher.log()).await.unwrap(),
        Some(publisher.head())
    );
    publisher.publish(3).await;
    push_memory(&holder, &publisher).await.unwrap();
    let kept = publisher.head();
    assert_eq!(holder.head(&publisher.log()).await.unwrap(), Some(kept));

    publisher.publish(4).await;
    let _ = push_memory(&holder, &publisher).await;
    assert_eq!(holder.head(&publisher.log()).await.unwrap(), Some(kept));

    let rival = same_key(&publisher, &[41, 42, 43, 44, 45]).await;
    let _ = push_memory(&holder, &rival).await;
    assert_eq!(holder.head(&publisher.log()).await.unwrap(), Some(kept));
}

async fn pushed_then_acknowledged(
    holder: &murm_holder::HolderNode,
    publisher: &Publisher,
    target: HolderTarget,
    dialer: &dyn Dial,
) {
    let mut replication = publisher.replication(vec![target.holder.to_bytes()]);
    let pending = matches!(replication.status(), ReplicationStatus::Pending { .. });
    assert!(pending);
    let chain = publisher
        .store
        .chain(&publisher.log())
        .await
        .unwrap()
        .unwrap();
    let rounds = push(&chain, publisher.log(), &[target], &[dialer]).await;
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
    let pending = matches!(replication.status(), ReplicationStatus::Pending { .. });
    assert!(pending);
    let rounds = request_acks(&mut replication, &[target], &[dialer]).await;
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
    assert_eq!(replication.status(), ReplicationStatus::Replicated);
    assert_eq!(
        holder.head(&publisher.log()).await.unwrap(),
        Some(publisher.head())
    );
}

fn target(holder: PeerID, peer: PeerID) -> HolderTarget {
    HolderTarget {
        holder,
        reach: Reach::Peer(peer),
    }
}

#[cfg(feature = "p2panda")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn iroh_holder_keeps_a_log_readable_after_the_publisher_stops() {
    use murm_holder::IrohDialer;
    use murm_resolve::{Hint, P2pandaAdapter};
    use murm_sync::IrohOverlay;
    use std::sync::Arc;
    use transport::IrohTransport;

    let publisher = Publisher::new(3).await;
    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    let bind = |seed: u8| async move {
        Arc::new(
            IrohTransport::builder_from_seed_ref(&[seed; 32])
                .loopback()
                .alpns(vec![release_alpn()])
                .bind()
                .await
                .unwrap(),
        )
    };
    let (publisher_t, holder_t, reader_t) = (bind(81).await, bind(2).await, bind(83).await);
    let mount = |carrier| async move { IrohOverlay::builder().mount(carrier).await.unwrap() };
    let publisher_o = mount(publisher_t.clone()).await;
    let holder_o = mount(holder_t.clone()).await;
    let reader_o = mount(reader_t).await;
    let holder_addr = holder_o.endpoint_addr().await.unwrap();
    publisher_o.add_peer(holder_addr.clone()).await.unwrap();
    reader_o.add_peer(holder_addr).await.unwrap();
    let holder_peer = holder_o.local_peer_id();

    let serve = async {
        loop {
            let accepted = holder_o.accept(release_alpn()).await.unwrap();
            let _ = lane()
                .serve_native(accepted, |_| true, holder.service())
                .await;
        }
    };
    let story = async {
        let dialer = IrohDialer::new(publisher_t);
        pushed_then_acknowledged(
            &holder,
            &publisher,
            target(holder_peer, holder_peer),
            &dialer,
        )
        .await;
        drop((dialer, publisher_o));
        let resolver = Resolver::new().with(P2pandaAdapter::new(reader_o));
        let address = LogAddress::new(publisher.log(), "index.gmi");
        let read = resolver
            .resolve(&address, &[Hint::Peer(holder_peer)])
            .await
            .unwrap();
        assert_eq!(read.chain.head().id.0, publisher.head().0);
    };
    tokio::select! {
        () = async { serve.await } => unreachable!(),
        done = tokio::time::timeout(PATIENCE, story) => done.expect("iroh holder timed out"),
    }
}

#[cfg(feature = "reticulum")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reticulum_holder_takes_a_push_acknowledges_and_serves_a_reader() {
    use transport::{NetworkStampPolicy, ReticulumInterface, ReticulumTransport, StampCost};

    let publisher = Publisher::new(3).await;
    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    let alpn = murm_resolve::key_alpn(&publisher.log());
    let stamps = || NetworkStampPolicy {
        enforce: true,
        destination_cost: StampCost::from_integer(8),
        destination_value: StampCost::from_integer(8),
        ..Default::default()
    };
    let addr: std::net::SocketAddr = "127.0.0.1:47871".parse().unwrap();
    let holder_carrier = key(91);
    let holder_t = ReticulumTransport::builder(&holder_carrier)
        .network_stamps(stamps())
        .alpns(vec![alpn.clone()])
        .interfaces(vec![ReticulumInterface::TcpServer { bind: addr }])
        .announce_interval(Duration::from_millis(500))
        .bind()
        .await
        .unwrap();
    let client_key = key(92);
    let client_t = ReticulumTransport::builder(&client_key)
        .network_stamps(stamps())
        .watch_alpns(vec![alpn.clone()])
        .interfaces(vec![ReticulumInterface::TcpClient { addr }])
        .announce_interval(Duration::from_millis(500))
        .connect_timeout(Duration::from_secs(20))
        .bind()
        .await
        .unwrap();
    let client_t = std::sync::Arc::new(client_t);
    let holder_peer = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(peer) = client_t.announced_peers(&alpn).first() {
                break *peer;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the holder announced");

    let serve = async {
        loop {
            serve_once(&holder, &holder_t, key(2), alpn.clone()).await;
        }
    };
    let story = async {
        let dialer = TransportDialer::new("reticulum", client_t.clone(), key(93)).per_key_alpn();
        pushed_then_acknowledged(
            &holder,
            &publisher,
            target(id_of(&key(2)), holder_peer),
            &dialer,
        )
        .await;
        let resolver = Resolver::new().with(
            TransportAdapter::new("reticulum", client_t, key(94))
                .announced(|transport, alpn| transport.announced_peers(alpn)),
        );
        let address = LogAddress::new(publisher.log(), "index.gmi");
        let read = resolver.resolve(&address, &[]).await.unwrap();
        assert_eq!(read.chain.head().id.0, publisher.head().0);
    };
    tokio::select! {
        () = async { serve.await } => unreachable!(),
        done = tokio::time::timeout(PATIENCE, story) => done.expect("reticulum holder timed out"),
    }
}

#[cfg(feature = "i2p")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_i2p_holder_serves_a_release_under_keys_no_persona_shares() {
    use identity::UnassociatedKeypair;
    use murm_resolve::{Hint, i2p_adapter};
    use transport::i2p::fixture::SamFixture;
    use transport::i2p::{I2pSession, TunnelProfile};
    use transport::i2p_transport::I2pTransport;

    let publisher = Publisher::new(3).await;
    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    let fixture = SamFixture::start().await;
    let carrier = async |publish: bool, alpns: Vec<transport::Alpn>| {
        let session = I2pSession::create(
            fixture.bridge(),
            truchman::Key::Transient,
            TunnelProfile::new(2, 2, 2, publish).unwrap(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        I2pTransport::new(session, &UnassociatedKeypair::generate(), alpns)
            .with_connect_timeout(Duration::from_secs(5))
    };
    let holder_t = carrier(true, vec![release_alpn()]).await;
    let ticket = holder_t.ticket().unwrap();
    let publisher_t = carrier(false, vec![]).await;
    let holder_peer = publisher_t.add_peer_ticket(&ticket).unwrap();

    let serve = async {
        loop {
            serve_once(&holder, &holder_t, key(2), release_alpn()).await;
        }
    };
    let story = async {
        let dialer = TransportDialer::new("i2p", publisher_t, key(95));
        pushed_then_acknowledged(
            &holder,
            &publisher,
            target(id_of(&key(2)), holder_peer),
            &dialer,
        )
        .await;
        drop(dialer);
        let resolver = Resolver::new().with(i2p_adapter(carrier(false, vec![]).await, key(96)));
        let hint = Hint::parse(&format!("i2p:{ticket}")).unwrap();
        let address = LogAddress::new(publisher.log(), "index.gmi");
        let read = resolver.resolve(&address, &[hint]).await.unwrap();
        assert_eq!(read.via.0, "i2p");
        assert_eq!(read.chain.head().id.0, publisher.head().0);
        assert!(resolver.resolve(&address, &[]).await.is_err());
    };
    tokio::select! {
        () = async { serve.await } => unreachable!(),
        done = tokio::time::timeout(PATIENCE, story) => done.expect("i2p holder timed out"),
    }
    fixture.shutdown().await;
}
