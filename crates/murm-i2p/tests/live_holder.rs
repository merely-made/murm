use std::sync::Arc;
use std::time::{Duration, Instant};

use identity::{Ed25519Keypair, UnassociatedKeypair};
use murm_holder::{ReplicationStatus, TransportDialer, push_content, request_acks};
use murm_i2p::{EmbeddedRouter, RouterConfig, Transit};
use murm_resolve::{Hint, LogAddress, Resolver, i2p_adapter, release_alpn};
use transport::Transport;
use transport::content::HeldContent;
use transport::i2p::{I2pSession, TunnelProfile, anonymous_i2p_key};
use transport::i2p_transport::I2pTransport;
use truchman::{Bridge, Key};

#[path = "../../holder/tests/support/mod.rs"]
mod support;

async fn open_session(bridge: Bridge, key: Key, publish: bool, started: Instant) -> I2pSession {
    loop {
        let made = I2pSession::create(
            bridge,
            key.clone(),
            TunnelProfile::new(2, 2, 2, publish).unwrap(),
            Duration::from_secs(300),
        );
        match made.await {
            Ok(session) => break session,
            Err(error) => {
                println!("session after {:?}: {error}", started.elapsed());
                tokio::time::sleep(Duration::from_secs(5)).await;
            },
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: reseeds from and builds tunnels on the public I2P network"]
async fn an_i2p_holder_serves_a_release_with_its_publisher_gone() {
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();

    let mut publisher = support::Publisher::new(3).await;
    let page: Vec<u8> = (0..1_300_000).map(|at| (at % 253) as u8).collect();
    let page = Arc::new(HeldContent::new(page));
    publisher.publish_content(&page).await;

    let holder = support::node(2);
    holder
        .agree(publisher.log(), support::forever())
        .unwrap();
    let holder_key = UnassociatedKeypair::generate();
    let holder_signer = Arc::new(Ed25519Keypair::from_seed(holder_key.to_seed()));
    assert_ne!(
        holder_signer.public_key().to_bytes(),
        support::key(2).public_key().to_bytes()
    );

    let router = EmbeddedRouter::start(RouterConfig::new(dir.path(), Transit::Off, false))
        .await
        .unwrap();
    println!("first start: {:?} in {:?}", router.report(), started.elapsed());

    let (first_address, first_ticket) = {
        let push_phase = async {
            let (holder_session, publisher_session) = tokio::time::timeout(
                Duration::from_secs(600),
                async {
                    tokio::join!(
                        open_session(
                            router.bridge(),
                            Key::Persistent(anonymous_i2p_key(&holder_key)),
                            true,
                            started,
                        ),
                        open_session(router.bridge(), Key::Transient, false, started),
                    )
                },
            )
            .await
            .unwrap();

            let address = holder_session.address().unwrap();
            let holder_t = I2pTransport::new(holder_session, &holder_key, vec![release_alpn()])
                .with_connect_timeout(Duration::from_secs(300));
            let ticket = holder_t.ticket().unwrap();
            println!(
                "push tunnels up after {:?} at {}",
                started.elapsed(),
                address.as_str()
            );

            let publisher_t =
                I2pTransport::new(publisher_session, &UnassociatedKeypair::generate(), vec![])
                    .with_connect_timeout(Duration::from_secs(300));
            let holder_peer = publisher_t.add_peer_ticket(&ticket).unwrap();
            assert_ne!(holder_peer, support::id_of(&support::key(2)));

            let serve = async {
                loop {
                    let accepted = holder_t.accept(release_alpn()).await.unwrap();
                    let _ = support::lane()
                        .serve_noise_accepted(
                            &holder_signer,
                            accepted,
                            |_| true,
                            holder.service().with_signer(holder_signer.clone()),
                        )
                        .await;
                }
            };
            let push_work = async {
                let dialer = TransportDialer::new("i2p", publisher_t, support::key(95));
                let to = support::rounds::target(holder_peer, holder_peer);
                support::rounds::pushed_then_acknowledged(&holder, &publisher, to, &dialer).await;
                let rounds = push_content(&page, publisher.log(), &[to], &[&dialer]).await;
                assert!(rounds[0].result.is_ok(), "{rounds:?}");
                let mut with_content = publisher
                    .replication(vec![holder_peer.to_bytes()])
                    .with_content();
                let acks = request_acks(&mut with_content, &[to], &[&dialer]).await;
                assert!(acks[0].result.is_ok(), "{acks:?}");
                assert_eq!(with_content.status(), ReplicationStatus::Replicated);
            };
            tokio::select! {
                () = serve => unreachable!(),
                done = tokio::time::timeout(Duration::from_secs(900), push_work) => done.unwrap(),
            }
            (address, ticket)
        };
        tokio::select! {
            out = push_phase => out,
            end = router.stopped() => panic!("first router ended mid-push: {end:?}"),
        }
    };
    println!(
        "pushed and acknowledged after {:?}; restarting router",
        started.elapsed()
    );
    router.shutdown().await;

    let router = EmbeddedRouter::start(RouterConfig::new(dir.path(), Transit::Off, false))
        .await
        .unwrap();
    println!("restarted: {:?} at {:?}", router.report(), started.elapsed());

    let read_phase = async {
        let (holder_session, reader_session) = tokio::time::timeout(
            Duration::from_secs(600),
            async {
                tokio::join!(
                    open_session(
                        router.bridge(),
                        Key::Persistent(anonymous_i2p_key(&holder_key)),
                        true,
                        started,
                    ),
                    open_session(router.bridge(), Key::Transient, false, started),
                )
            },
        )
        .await
        .unwrap();

        let second_address = holder_session.address().unwrap();
        assert_eq!(
            second_address, first_address,
            "anonymous_i2p_key destination stayed identical across router restart"
        );
        let holder_t = I2pTransport::new(holder_session, &holder_key, vec![release_alpn()])
            .with_connect_timeout(Duration::from_secs(360));
        let second_ticket = holder_t.ticket().unwrap();
        assert_eq!(second_ticket, first_ticket);
        println!(
            "read tunnels up after {:?} at {}",
            started.elapsed(),
            second_address.as_str()
        );

        let serve = async {
            loop {
                let accepted = holder_t.accept(release_alpn()).await.unwrap();
                let _ = support::lane()
                    .serve_noise_accepted(
                        &holder_signer,
                        accepted,
                        |_| true,
                        holder.service().with_signer(holder_signer.clone()),
                    )
                    .await;
            }
        };
        let read_work = async {
            let reader_t =
                I2pTransport::new(reader_session, &UnassociatedKeypair::generate(), vec![])
                    .with_connect_timeout(Duration::from_secs(360));
            let resolver = Resolver::new().with(i2p_adapter(reader_t, support::key(96)));
            let hint = Hint::parse(&format!("i2p:{first_ticket}")).unwrap();
            let address = LogAddress::new(publisher.log(), "index.gmi");
            let hints = [hint];
            let read = resolver.resolve(&address, &hints).await.unwrap();
            assert_eq!(read.via.0, "i2p");
            assert_eq!(read.chain.head().id.0, publisher.head().0);
            let digest = read.selected.body.content.digest();
            let bytes = resolver
                .content(publisher.log(), digest, &hints, 2 * 1024 * 1024)
                .await
                .unwrap();
            assert_eq!(bytes, page.bytes());
            assert!(resolver.resolve(&address, &[]).await.is_err());
        };
        tokio::select! {
            () = serve => unreachable!(),
            done = tokio::time::timeout(Duration::from_secs(900), read_work) => done.unwrap(),
        }
    };
    tokio::select! {
        () = read_phase => {},
        end = router.stopped() => panic!("restarted router ended mid-read: {end:?}"),
    }
    println!("read after {:?}", started.elapsed());
    router.shutdown().await;
}
