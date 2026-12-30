use std::time::{Duration, Instant};

use murm_i2p::{EmbeddedRouter, RouterConfig, Transit};
use transport::i2p::{I2pSession, TunnelProfile};
use truchman::Key;

#[path = "../../holder/tests/support/hidden.rs"]
mod hidden;
#[path = "../../holder/tests/support/mod.rs"]
mod support;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: reseeds from and builds tunnels on the public I2P network"]
async fn an_i2p_holder_serves_a_release_with_its_publisher_gone() {
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let router = EmbeddedRouter::start(RouterConfig::new(dir.path(), Transit::Off, false))
        .await
        .unwrap();
    println!("{:?} in {:?}", router.report(), started.elapsed());
    let session = async |publish: bool| loop {
        let made = I2pSession::create(
            router.bridge(),
            Key::Transient,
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
    };
    let sessions = async {
        [
            session(true).await,
            session(false).await,
            session(false).await,
        ]
    };
    let run = async {
        let sessions = tokio::time::timeout(Duration::from_secs(600), sessions)
            .await
            .unwrap();
        println!("three tunnels up after {:?}", started.elapsed());
        let story = hidden::hidden_holder_story(
            sessions,
            Duration::from_secs(300),
            "i2p",
            murm_resolve::i2p_adapter,
        );
        tokio::time::timeout(Duration::from_secs(900), story)
            .await
            .unwrap();
    };
    tokio::select! {
        () = run => {},
        end = router.stopped() => panic!("router ended mid-run: {end:?}"),
    }
    println!("read after {:?}", started.elapsed());
    router.shutdown().await;
}
