use std::time::Duration;

use super::*;
use crate::hidden_transport::{hidden_context, parse_ticket, to_hex};
use crate::i2p::TunnelProfile;
use crate::i2p::fixture::SamFixture;
use crate::{Alpn, PeerID, Transport, TransportError};
use identity::UnassociatedKeypair;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use truchman::Key;

const ALPN: &str = "mere/i2p-test/v1";

async fn session(fixture: &SamFixture, publish: bool) -> I2pSession {
    let profile = TunnelProfile::new(2, 2, 2, publish).unwrap();
    I2pSession::create(
        fixture.bridge(),
        Key::Transient,
        profile,
        Duration::from_secs(2),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_dialled_peer_is_proven_both_ways_and_carries_bytes() {
    let fixture = SamFixture::start().await;
    let server_key = UnassociatedKeypair::generate();
    let client_key = UnassociatedKeypair::generate();
    let server = I2pTransport::new(
        session(&fixture, true).await,
        &server_key,
        vec![Alpn::new(ALPN)],
    );
    let client = I2pTransport::new(session(&fixture, false).await, &client_key, vec![])
        .with_connect_timeout(Duration::from_secs(5));
    let peer = client.add_peer_ticket(&server.ticket().unwrap()).unwrap();
    assert_eq!(peer, server.local_peer_id());

    let dial = async {
        let mut outbound = client.connect_session(peer, Alpn::new(ALPN)).await.unwrap();
        assert_eq!(
            outbound.authenticated_initiator,
            Some(client.local_peer_id())
        );
        outbound.stream.write_all(b"over i2p").await.unwrap();
        outbound.stream.flush().await.unwrap();
        outbound
    };
    let (outbound, accepted) = tokio::join!(dial, server.accept(Alpn::new(ALPN)));
    let mut accepted = accepted.unwrap();
    assert_eq!(
        accepted.peer,
        Some(client.local_peer_id()),
        "Noise proved the initiator"
    );
    let mut bytes = [0; 8];
    accepted.stream.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"over i2p");
    assert!(matches!(
        server.accept(Alpn::new("mere/other/v1")).await,
        Err(TransportError::AlpnNotRegistered)
    ));
    drop((outbound, accepted, client, server));
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_destination_answering_as_another_peer_is_refused() {
    let fixture = SamFixture::start().await;
    let server = I2pTransport::new(
        session(&fixture, true).await,
        &UnassociatedKeypair::generate(),
        vec![Alpn::new(ALPN)],
    );
    let client = I2pTransport::new(
        session(&fixture, false).await,
        &UnassociatedKeypair::generate(),
        vec![],
    )
    .with_connect_timeout(Duration::from_secs(5));
    let impostor = PeerID::from_public_key(UnassociatedKeypair::generate().public_key());
    let (_, address) = parse_ticket::<I2pSession>(&server.ticket().unwrap()).unwrap();
    let forged = format!(
        "mi2p1.{}.{}",
        to_hex(&impostor.to_bytes()),
        address.as_str()
    );
    let claimed = client.add_peer_ticket(&forged).unwrap();
    let (refused, _) = tokio::join!(
        client.connect(claimed, Alpn::new(ALPN)),
        timeout(Duration::from_secs(5), server.accept(Alpn::new(ALPN)))
    );
    let error = refused
        .expect_err("the impostor ticket is refused")
        .to_string();
    assert!(error.contains("another peer"), "{error}");
    assert!(parse_ticket::<I2pSession>("mi2p1.zz.nope").is_err());
    drop((client, server));
    fixture.shutdown().await;
}

#[tokio::test]
async fn several_alpns_share_one_sam_stream_and_one_handshake() {
    let fixture = SamFixture::start().await;
    let (a, b) = (Alpn::new(ALPN), Alpn::new("mere/i2p-test-b/v1"));
    let server = I2pTransport::new(
        session(&fixture, true).await,
        &UnassociatedKeypair::generate(),
        vec![a.clone(), b.clone()],
    );
    let client = I2pTransport::new(
        session(&fixture, false).await,
        &UnassociatedKeypair::generate(),
        vec![],
    )
    .with_connect_timeout(Duration::from_secs(5));
    let peer = client.add_peer_ticket(&server.ticket().unwrap()).unwrap();
    let before = fixture.connects();
    assert_eq!(hidden_context().resolution, Some(crate::Resolution::Hidden));
    assert_eq!(client.carrier_context(), hidden_context());

    let mut outbound = Vec::new();
    for (index, alpn) in [&a, &b, &a].into_iter().enumerate() {
        let mut session = client.connect_session(peer, alpn.clone()).await.unwrap();
        assert_eq!(&session.protocol, alpn);
        assert_eq!(
            session.authenticated_initiator,
            Some(client.local_peer_id())
        );
        assert_eq!(session.shared_link, None);
        assert_eq!(session.context, hidden_context());
        session.stream.write_all(&[index as u8]).await.unwrap();
        session.stream.flush().await.unwrap();
        outbound.push(session.stream);
    }
    let mut inbound = Vec::new();
    for alpn in [&a, &b, &a] {
        let mut accepted = server.accept(alpn.clone()).await.unwrap();
        assert_eq!(&accepted.protocol, alpn);
        assert_eq!(accepted.peer, Some(client.local_peer_id()));
        assert_eq!(accepted.ingress, hidden_context());
        let index = accepted.stream.read_u8().await.unwrap();
        accepted.stream.write_all(&[index + 10]).await.unwrap();
        accepted.stream.flush().await.unwrap();
        inbound.push(accepted.stream);
    }
    for (index, stream) in outbound.iter_mut().enumerate() {
        assert_eq!(usize::from(stream.read_u8().await.unwrap()), index + 10);
    }

    assert_eq!(fixture.connects() - before, 1);
    let (dialed, served) = (client.dial_setup_stats(), server.accept_setup_stats());
    assert_eq!((dialed.established, dialed.admitted), (1, 1));
    assert_eq!((served.established, served.admitted), (1, 1));
    let hash = outbound[0].handshake().handshake_hash();
    for stream in outbound.iter().chain(&inbound) {
        assert_eq!(stream.handshake().handshake_hash(), hash);
        assert_eq!(stream.handshake().initiator(), client.local_peer_id());
        assert_eq!(stream.handshake().responder(), server.local_peer_id());
    }
    drop((outbound, inbound, client, server));
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_accept_that_fails_leaves_the_next_dial_answered() {
    let fixture = SamFixture::start().await;
    let server = I2pTransport::new(
        session(&fixture, true).await,
        &UnassociatedKeypair::generate(),
        vec![Alpn::new(ALPN)],
    );
    let client = I2pTransport::new(
        session(&fixture, false).await,
        &UnassociatedKeypair::generate(),
        vec![],
    )
    .with_connect_timeout(Duration::from_secs(5));
    let peer = client.add_peer_ticket(&server.ticket().unwrap()).unwrap();
    fixture.drop_accepted(1);
    let first = client.connect(peer, Alpn::new(ALPN)).await;
    assert!(first.is_err(), "the bridge dropped this stream");

    let (second, accepted) = tokio::join!(
        client.connect(peer, Alpn::new(ALPN)),
        timeout(Duration::from_secs(10), server.accept(Alpn::new(ALPN)))
    );
    second.expect("the next dial completes Noise setup");
    let accepted = accepted.expect("the next dial is accepted").unwrap();
    assert_eq!(accepted.peer, Some(client.local_peer_id()));
    assert_eq!(server.accept_setup_stats().admitted, 1);
    drop((client, server));
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_closed_session_ends_accepting_with_an_error() {
    let fixture = SamFixture::start().await;
    let session = session(&fixture, true).await;
    let server = I2pTransport::new(
        session.clone(),
        &UnassociatedKeypair::generate(),
        vec![Alpn::new(ALPN)],
    );
    let waiting = async {
        while fixture.accepts() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        fixture.terminate(&session.address().unwrap());
    };
    let (ended, ()) = tokio::join!(
        timeout(Duration::from_secs(5), server.accept(Alpn::new(ALPN))),
        waiting
    );
    assert!(matches!(
        ended.expect("accept ends with the session"),
        Err(TransportError::Closed)
    ));
    let asked = fixture.accepts();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        fixture.accepts(),
        asked,
        "no accept follows a closed session"
    );
    assert!(matches!(
        server.accept(Alpn::new(ALPN)).await,
        Err(TransportError::Closed)
    ));
    drop(server);
    fixture.shutdown().await;
}
