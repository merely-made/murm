use std::time::{Duration, Instant};

use identity::UnassociatedKeypair;
use murm_tor::{EmbeddedTor, TorTransport, WEB_PORT};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use transport::hidden_transport::HiddenSession;
use transport::{Alpn, Transport};

#[path = "../../holder/tests/support/hidden.rs"]
mod hidden;
#[path = "../../holder/tests/support/mod.rs"]
mod support;

const ALPN: &str = "mere/tor-test/v1";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the live Tor network"]
async fn an_onion_service_is_dialled_and_keeps_its_address_over_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let holder = EmbeddedTor::open(dir.path().join("holder")).unwrap();
    let reader = EmbeddedTor::open(dir.path().join("reader")).unwrap();
    let ready = Duration::from_secs(180);
    tokio::time::timeout(ready, holder.bootstrap())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(ready, reader.bootstrap())
        .await
        .unwrap()
        .unwrap();
    println!("both clients ready after {:?}", started.elapsed());

    let session = holder.service("holder").unwrap();
    let key = UnassociatedKeypair::generate();
    let server = TorTransport::new(session.clone(), &key, vec![Alpn::new(ALPN)]);
    let ticket = server.ticket().unwrap();
    let client = TorTransport::new(reader.dialer(), &UnassociatedKeypair::generate(), vec![]);
    let peer = client.add_peer_ticket(&ticket).unwrap();
    assert_eq!(peer, server.local_peer_id());

    let payload = vec![42; 256 * 1024];
    let (mut outbound, accepted) = tokio::time::timeout(Duration::from_secs(300), async {
        tokio::join!(
            async { client.connect(peer, Alpn::new(ALPN)).await.unwrap() },
            async { server.accept(Alpn::new(ALPN)).await.unwrap() }
        )
    })
    .await
    .unwrap();
    println!("connected after {:?}", started.elapsed());
    assert_eq!(accepted.peer, Some(client.local_peer_id()));
    let mut inbound = accepted.stream;
    let sent = payload.clone();
    let send = async {
        outbound.write_all(&sent).await.unwrap();
        outbound.flush().await.unwrap();
    };
    let mut received = vec![0; payload.len()];
    let (_, read) = tokio::join!(send, inbound.read_exact(&mut received));
    read.unwrap();
    assert_eq!(received, payload);
    println!("256 KiB crossed after {:?}", started.elapsed());

    drop((outbound, inbound, client, server, session, holder));
    tokio::time::sleep(Duration::from_secs(3)).await;
    let again = EmbeddedTor::open(dir.path().join("holder")).unwrap();
    let session = again.service("holder").unwrap();
    let server = TorTransport::new(session, &key, vec![Alpn::new(ALPN)]);
    assert_eq!(server.ticket().unwrap(), ticket);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the live Tor network"]
async fn an_onion_holder_serves_a_release_with_its_publisher_gone() {
    let dir = tempfile::tempdir().unwrap();
    let [holder, publisher, reader] = ["holder", "publisher", "reader"]
        .map(|name| EmbeddedTor::open(dir.path().join(name)).unwrap());
    let sessions = [
        holder.service("holder").unwrap(),
        publisher.dialer(),
        reader.dialer(),
    ];
    let started = Instant::now();
    let story = hidden::hidden_holder_story(
        sessions,
        Duration::from_secs(240),
        "onion",
        murm_resolve::onion_adapter,
    );
    tokio::time::timeout(Duration::from_secs(600), story)
        .await
        .unwrap();
    println!("pushed, acknowledged and read in {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the live Tor network"]
async fn a_web_onion_answers_plain_http() {
    let dir = tempfile::tempdir().unwrap();
    let holder = EmbeddedTor::open(dir.path().join("holder")).unwrap();
    let reader = EmbeddedTor::open(dir.path().join("reader")).unwrap();
    let web = holder.web("web").unwrap();
    let address = web.address().unwrap();
    assert_ne!(
        address,
        holder.service("holder").unwrap().local_address().unwrap()
    );
    let serve = async {
        loop {
            let mut stream = web.accept().await.unwrap();
            let mut ask = [0; 18];
            if stream.read_exact(&mut ask).await.is_err() {
                continue;
            }
            assert_eq!(&ask, b"GET / HTTP/1.1\r\n\r\n");
            stream.write_all(b"HTTP/1.1 204 \r\n\r\n").await.unwrap();
            stream.shutdown().await.unwrap();
        }
    };
    let fetch = async {
        loop {
            if let Ok(mut stream) = reader.connect(&address, WEB_PORT).await {
                stream.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
                stream.flush().await.unwrap();
                let mut answer = Vec::new();
                let ended = stream.read_to_end(&mut answer).await;
                println!("stream ended: {ended:?}");
                return String::from_utf8(answer).unwrap();
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    };
    let answer = tokio::time::timeout(Duration::from_secs(400), async {
        tokio::select! {
            answer = fetch => answer,
            () = serve => unreachable!(),
        }
    })
    .await
    .unwrap();
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
}
