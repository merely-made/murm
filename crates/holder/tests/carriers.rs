use std::time::Duration;

use murm_holder::{Dial, DialError, HolderTarget, Reach, RoundError, TransportDialer, push};
use murm_resolve::{Holder, LogAddress, Resolver, TransportAdapter, release_alpn};
use murm_sync::StreamSyncOutcome;
use stickleback::edition::EditionWriter;
use transport::Transport;
use transport::memory::MemoryTransport;

#[cfg(feature = "i2p")]
#[path = "support/hidden.rs"]
mod hidden;
mod support;
use support::rounds::*;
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
        max_content_bytes: 0,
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
    use murm_resolve::i2p_adapter;
    use transport::i2p::fixture::SamFixture;
    use transport::i2p::{I2pSession, TunnelProfile};

    let fixture = SamFixture::start().await;
    let session = async |publish: bool| {
        I2pSession::create(
            fixture.bridge(),
            truchman::Key::Transient,
            TunnelProfile::new(2, 2, 2, publish).unwrap(),
            Duration::from_secs(2),
        )
        .await
        .unwrap()
    };
    let sessions = [
        session(true).await,
        session(false).await,
        session(false).await,
    ];
    let story = hidden::hidden_holder_story(sessions, Duration::from_secs(5), "i2p", i2p_adapter);
    tokio::time::timeout(PATIENCE, story)
        .await
        .expect("i2p holder timed out");
    fixture.shutdown().await;
}

#[tokio::test]
async fn carrier_signers_issue_unlinked_receipts_over_one_shared_store() {
    use identity::{Ed25519Keypair, IdentityProvider, InMemoryProvider, UnassociatedKeypair};
    use murm_holder::{ReplicationStatus, push_content, request_acks};
    use std::sync::Arc;
    use transport::content::HeldContent;

    let mut publisher = Publisher::new(2).await;
    let page = Arc::new(HeldContent::new(b"held once across carriers".to_vec()));
    publisher.publish_content(&page).await;

    let persona = InMemoryProvider::from_seed([55; 32]);
    let primary_key = key(2);
    let secondary_signer = Arc::new(Ed25519Keypair::from_seed(
        UnassociatedKeypair::generate().to_seed(),
    ));
    for other in [
        primary_key.public_key().to_bytes(),
        persona.master_public_key().to_bytes(),
        persona
            .derived_keypair(b"holder")
            .unwrap()
            .public_key()
            .to_bytes(),
    ] {
        assert_ne!(secondary_signer.public_key().to_bytes(), other);
    }

    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    let (pub_b, hold_b) = MemoryTransport::pair(id_of(&key(101)), id_of(&secondary_signer));
    let serve_b = async {
        for _ in 0..4 {
            let accepted = hold_b.accept(release_alpn()).await.unwrap();
            let _ = lane()
                .serve_noise_accepted(
                    &secondary_signer,
                    accepted,
                    |_| true,
                    holder.service().with_signer(secondary_signer.clone()),
                )
                .await;
        }
    };
    let dialer_b = TransportDialer::new("secondary", pub_b, key(102));
    let target_b = target(id_of(&secondary_signer), hold_b.local_peer_id());
    let wrong_expected = target(id_of(&primary_key), hold_b.local_peer_id());
    let push_and_verify_b = async {
        let chain = publisher
            .store
            .chain(&publisher.log())
            .await
            .unwrap()
            .unwrap();
        let rounds = push(&chain, publisher.log(), &[target_b], &[&dialer_b]).await;
        assert!(rounds[0].result.is_ok(), "{rounds:?}");
        let rounds = push_content(&page, publisher.log(), &[target_b], &[&dialer_b]).await;
        assert!(rounds[0].result.is_ok(), "{rounds:?}");
        let mut wrong_rep = publisher.replication(vec![id_of(&primary_key).to_bytes()]);
        let wrong = request_acks(&mut wrong_rep, &[wrong_expected], &[&dialer_b]).await;
        assert!(wrong[0].result.is_err());
        let mut rep_b = publisher
            .replication(vec![id_of(&secondary_signer).to_bytes()])
            .with_content();
        let rounds = request_acks(&mut rep_b, &[target_b], &[&dialer_b]).await;
        assert!(rounds[0].result.is_ok(), "{rounds:?}");
        assert_eq!(rep_b.status(), ReplicationStatus::Replicated);
    };
    tokio::join!(serve_b, push_and_verify_b);

    let (pub_a, hold_a) = MemoryTransport::pair(id_of(&key(103)), id_of(&primary_key));
    let dialer_a = TransportDialer::new("primary", pub_a, key(104));
    let targets_a = [target(id_of(&primary_key), hold_a.local_peer_id())];
    let dialers_a: [&dyn Dial; 1] = [&dialer_a];
    let mut rep_a = publisher
        .replication(vec![id_of(&primary_key).to_bytes()])
        .with_content();
    let (rounds_a, ()) = tokio::join!(
        request_acks(&mut rep_a, &targets_a, &dialers_a),
        serve_once(&holder, &hold_a, key(2), release_alpn())
    );
    assert!(rounds_a[0].result.is_ok(), "{rounds_a:?}");
    assert_eq!(rep_a.status(), ReplicationStatus::Replicated);
}

#[cfg(all(feature = "p2panda", feature = "i2p"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn iroh_and_i2p_legs_share_held_releases_without_sharing_any_key() {
    use identity::{Ed25519Keypair, IdentityProvider, InMemoryProvider, UnassociatedKeypair};
    use murm_holder::{IrohDialer, ReplicationStatus, push_content, request_acks};
    use murm_resolve::{Hint, P2pandaAdapter, i2p_adapter};
    use murm_sync::IrohOverlay;
    use std::sync::Arc;
    use transport::IrohTransport;
    use transport::content::HeldContent;
    use transport::i2p::fixture::SamFixture;
    use transport::i2p::{I2pSession, TunnelProfile, anonymous_i2p_key};
    use transport::i2p_transport::I2pTransport;

    let mut publisher = Publisher::new(2).await;
    let page = Arc::new(HeldContent::new(b"iroh and i2p share one store".to_vec()));
    publisher.publish_content(&page).await;

    let persona = InMemoryProvider::from_seed([66; 32]);
    let iroh_seed = [2u8; 32];
    let iroh_key = Ed25519Keypair::from_seed(iroh_seed);
    let i2p_unassociated = UnassociatedKeypair::generate();
    let i2p_signer = Arc::new(Ed25519Keypair::from_seed(i2p_unassociated.to_seed()));
    let i2p_dest = anonymous_i2p_key(&i2p_unassociated);
    let i2p_dest_raw = truchman::base64_decode(i2p_dest.expose_base64()).unwrap();

    for forbidden in [
        iroh_seed,
        iroh_key.public_key().to_bytes(),
        persona.master_public_key().to_bytes(),
        persona
            .derived_keypair(b"release-holder")
            .unwrap()
            .public_key()
            .to_bytes(),
    ] {
        assert_ne!(i2p_signer.public_key().to_bytes(), forbidden);
        assert_ne!(i2p_unassociated.to_seed(), forbidden);
        assert!(!i2p_dest_raw.windows(32).any(|w| w == forbidden));
    }
    assert!(
        !i2p_dest_raw
            .windows(32)
            .any(|w| w == i2p_signer.public_key().to_bytes())
    );

    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();

    let bind_iroh = |seed: u8| async move {
        Arc::new(
            IrohTransport::builder_from_seed_ref(&[seed; 32])
                .loopback()
                .alpns(vec![release_alpn()])
                .bind()
                .await
                .unwrap(),
        )
    };
    let (holder_iroh_t, reader_iroh_t, pub_iroh_t) =
        (bind_iroh(2).await, bind_iroh(84).await, bind_iroh(85).await);
    let holder_iroh_o = IrohOverlay::builder()
        .mount(holder_iroh_t.clone())
        .await
        .unwrap();
    let reader_iroh_o = IrohOverlay::builder().mount(reader_iroh_t).await.unwrap();
    let pub_iroh_o = IrohOverlay::builder()
        .mount(pub_iroh_t.clone())
        .await
        .unwrap();
    let holder_iroh_addr = holder_iroh_o.endpoint_addr().await.unwrap();
    reader_iroh_o
        .add_peer(holder_iroh_addr.clone())
        .await
        .unwrap();
    pub_iroh_o.add_peer(holder_iroh_addr).await.unwrap();
    let holder_iroh_peer = holder_iroh_o.local_peer_id();

    let fixture = SamFixture::start().await;
    let holder_i2p_s = I2pSession::create(
        fixture.bridge(),
        truchman::Key::Persistent(i2p_dest),
        TunnelProfile::new(2, 2, 2, true).unwrap(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    let pub_i2p_s = I2pSession::create(
        fixture.bridge(),
        truchman::Key::Transient,
        TunnelProfile::new(2, 2, 2, false).unwrap(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    let reader_i2p_s = I2pSession::create(
        fixture.bridge(),
        truchman::Key::Transient,
        TunnelProfile::new(2, 2, 2, false).unwrap(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();

    let holder_i2p_t =
        I2pTransport::new(holder_i2p_s, &i2p_unassociated, vec![release_alpn()])
            .with_connect_timeout(Duration::from_secs(5));
    let i2p_ticket = holder_i2p_t.ticket().unwrap();
    assert!(!i2p_ticket.contains(&hex(&holder_iroh_peer.to_bytes())));

    let serve_iroh = async {
        loop {
            let accepted = holder_iroh_o.accept(release_alpn()).await.unwrap();
            let _ = lane()
                .serve_native(accepted, |_| true, holder.service())
                .await;
        }
    };
    let serve_i2p = async {
        loop {
            let accepted = holder_i2p_t.accept(release_alpn()).await.unwrap();
            let _ = lane()
                .serve_noise_accepted(
                    &i2p_signer,
                    accepted,
                    |_| true,
                    holder.service().with_signer(i2p_signer.clone()),
                )
                .await;
        }
    };
    let story = async {
        let pub_i2p_t = I2pTransport::new(pub_i2p_s, &UnassociatedKeypair::generate(), vec![])
            .with_connect_timeout(Duration::from_secs(5));
        let holder_i2p_peer = pub_i2p_t.add_peer_ticket(&i2p_ticket).unwrap();
        assert_ne!(holder_i2p_peer, holder_iroh_peer);
        let i2p_dialer = TransportDialer::new("i2p", pub_i2p_t, key(111));
        let i2p_target = target(holder_i2p_peer, holder_i2p_peer);

        pushed_then_acknowledged(&holder, &publisher, i2p_target, &i2p_dialer).await;
        let rounds = push_content(&page, publisher.log(), &[i2p_target], &[&i2p_dialer]).await;
        assert!(rounds[0].result.is_ok(), "{rounds:?}");
        drop(i2p_dialer);

        // Acknowledgment on the iroh leg signs as the iroh identity without re-pushing.
        let iroh_dialer = IrohDialer::new(pub_iroh_t);
        let iroh_target = target(holder_iroh_peer, holder_iroh_peer);
        let mut iroh_rep = publisher
            .replication(vec![holder_iroh_peer.to_bytes()])
            .with_content();
        let ack_rounds = request_acks(&mut iroh_rep, &[iroh_target], &[&iroh_dialer]).await;
        assert!(ack_rounds[0].result.is_ok(), "{ack_rounds:?}");
        assert_eq!(iroh_rep.status(), ReplicationStatus::Replicated);
        drop((iroh_dialer, pub_iroh_o));

        let address = LogAddress::new(publisher.log(), "index.gmi");
        let iroh_resolver = Resolver::new().with(P2pandaAdapter::new(reader_iroh_o));
        let from_iroh = iroh_resolver
            .resolve(&address, &[Hint::Peer(holder_iroh_peer)])
            .await
            .unwrap();
        assert_eq!(from_iroh.chain.head().id.0, publisher.head().0);

        let reader_i2p_t =
            I2pTransport::new(reader_i2p_s, &UnassociatedKeypair::generate(), vec![])
                .with_connect_timeout(Duration::from_secs(5));
        let i2p_resolver = Resolver::new().with(i2p_adapter(reader_i2p_t, key(112)));
        let i2p_hint = [Hint::parse(&format!("i2p:{i2p_ticket}")).unwrap()];
        let from_i2p = i2p_resolver.resolve(&address, &i2p_hint).await.unwrap();
        assert_eq!(from_i2p.chain.head().id.0, publisher.head().0);
        let fetched = i2p_resolver
            .content(publisher.log(), page.digest(), &i2p_hint, 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(fetched, page.bytes());
    };
    tokio::select! {
        () = serve_iroh => unreachable!(),
        () = serve_i2p => unreachable!(),
        done = tokio::time::timeout(PATIENCE, story) => done.expect("dual-carrier holder timed out"),
    }
    fixture.shutdown().await;
}
