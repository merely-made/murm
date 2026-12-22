use std::time::Duration;

use iroh::test_utils::run_relay_server;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::tests::{make_inputs, within};
use super::*;
use crate::peer_route::PeerAddr;

const ALPN: &str = "mere/relay-only-test/v1";

#[tokio::test(flavor = "multi_thread")]
async fn relay_only_peers_never_learn_each_others_address() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let bind = async |seed: u8| {
        let (key, _) = make_inputs(seed);
        IrohTransport::builder(&key)
            .alpns(vec![Alpn::new(ALPN)])
            .relay_url(relay.clone())
            .relay_only()
            .trust_any_relay()
            .bind()
            .await
            .unwrap()
    };
    let (holder, publisher) = (bind(81).await, bind(82).await);
    let mut seen = holder.outcomes();
    assert!(holder.bound_sockets().is_empty() && publisher.bound_sockets().is_empty());
    let addr = holder.endpoint_addr().await.unwrap();
    assert_eq!(addr.ip_addrs().count(), 0);
    assert_eq!(addr.relay_urls().count(), 1);
    publisher.add_peer(addr).await.unwrap();
    let exchange = async {
        let (near, far) = tokio::join!(
            async {
                let peer = holder.local_peer_id();
                let mut near = publisher.connect(peer, Alpn::new(ALPN)).await.unwrap();
                near.write_all(&[7; 4096]).await.unwrap();
                near.flush().await.unwrap();
                near
            },
            async { holder.accept(Alpn::new(ALPN)).await.unwrap() }
        );
        let mut far = far.stream;
        let mut got = [0; 4096];
        far.read_exact(&mut got).await.unwrap();
        assert_eq!(got, [7; 4096]);
        tokio::time::sleep(Duration::from_secs(2)).await;
        for (end, peer) in [
            (&holder, publisher.local_peer_id()),
            (&publisher, holder.local_peer_id()),
        ] {
            let paths = end.peer_paths(peer).await.unwrap();
            assert!(!paths.is_empty());
            for path in paths {
                assert!(matches!(path.addr, PeerAddr::Relay(_)), "{path:?}");
            }
        }
        drop((near, far));
    };
    within("a relayed exchange", Duration::from_secs(60), exchange).await;
    let outcome = seen.recv().await.unwrap();
    let observed = outcome.observed.as_ref().unwrap();
    assert_eq!(observed.ip_addrs().count(), 0, "{observed:?}");
}

#[tokio::test]
async fn relay_only_without_a_relay_is_refused() {
    let (key, _) = make_inputs(83);
    assert!(
        IrohTransport::builder(&key)
            .relay_only()
            .bind()
            .await
            .is_err()
    );
}
