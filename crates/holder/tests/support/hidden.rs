use std::sync::Arc;
use std::time::Duration;

use identity::{Ed25519Keypair, UnassociatedKeypair};
use murm_holder::{TransportDialer, push_content};
use murm_resolve::{Hint, LogAddress, Resolver, TransportAdapter, release_alpn};
use transport::content::HeldContent;
use transport::hidden_transport::{HiddenSession, HiddenTransport};

use crate::support::rounds::{pushed_then_acknowledged, serve_once, target};
use crate::support::{Publisher, forever, id_of, key, node};

pub async fn hidden_holder_story<S, F>(
    [holder_session, publisher_session, reader_session]: [S; 3],
    connect: Duration,
    scheme: &str,
    adapter: F,
) where
    S: HiddenSession,
    F: Fn(HiddenTransport<S>, Ed25519Keypair) -> TransportAdapter<HiddenTransport<S>>,
{
    let mut publisher = Publisher::new(3).await;
    let page: Vec<u8> = (0..1_300_000).map(|at| (at % 253) as u8).collect();
    let page = Arc::new(HeldContent::new(page));
    publisher.publish_content(&page).await;
    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    let carrier = |session: S, alpns| {
        HiddenTransport::new(session, &UnassociatedKeypair::generate(), alpns)
            .with_connect_timeout(connect)
    };
    let holder_t = carrier(holder_session, vec![release_alpn()]);
    let ticket = holder_t.ticket().unwrap();
    let publisher_t = carrier(publisher_session, vec![]);
    let holder_peer = publisher_t.add_peer_ticket(&ticket).unwrap();

    let serve = async {
        loop {
            serve_once(&holder, &holder_t, key(2), release_alpn()).await;
        }
    };
    let story = async {
        let dialer = TransportDialer::new("hidden", publisher_t, key(95));
        let to = target(id_of(&key(2)), holder_peer);
        pushed_then_acknowledged(&holder, &publisher, to, &dialer).await;
        let rounds = push_content(&page, publisher.log(), &[to], &[&dialer]).await;
        assert!(rounds[0].result.is_ok(), "{rounds:?}");
        drop(dialer);
        let resolver = Resolver::new().with(adapter(carrier(reader_session, vec![]), key(96)));
        let hint = Hint::parse(&format!("{scheme}:{ticket}")).unwrap();
        let address = LogAddress::new(publisher.log(), "index.gmi");
        let hints = [hint];
        let read = resolver.resolve(&address, &hints).await.unwrap();
        assert_eq!(read.via.0, S::CARRIER);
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
        () = story => {},
    }
}
