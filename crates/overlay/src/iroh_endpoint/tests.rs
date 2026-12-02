// SPDX-License-Identifier: MIT OR Apache-2.0

use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use p2panda_core::{Hash, SigningKey};

use crate::iroh_endpoint::{Carrier, CarrierHandle};
use crate::iroh_mdns::MdnsDiscoveryMode;
use crate::test_utils::{IrohConfig, TestCarrier, loopback_addr, test_address_book_store};
use crate::{
    AddressBook, DEFAULT_NETWORK_ID, Discovery, Gossip, MdnsDiscovery,
    hash_protocol_id_with_network_id,
};

/// Upstream p2panda-net's salted gossip ALPN: BLAKE3 over the ALPN and the network id.
fn upstream_gossip_alpn() -> Vec<u8> {
    Hash::digest([iroh_gossip::ALPN, DEFAULT_NETWORK_ID.as_slice()].concat())
        .as_bytes()
        .to_vec()
}

fn loopback_config() -> IrohConfig {
    IrohConfig {
        bind_ip_v4: std::net::Ipv4Addr::LOCALHOST,
        bind_ip_v6: std::net::Ipv6Addr::LOCALHOST,
        portmapper: false,
        ..Default::default()
    }
}

async fn mount(
    carrier: std::sync::Arc<TestCarrier>,
    key: &SigningKey,
) -> (AddressBook, CarrierHandle) {
    let address_book = AddressBook::builder()
        .store(test_address_book_store().await)
        .spawn()
        .await
        .unwrap();
    let handle = CarrierHandle::builder(carrier, address_book.clone(), TestCarrier::signer(key))
        .spawn()
        .unwrap();
    (address_book, handle)
}

async fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..100 {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[test]
fn salted_gossip_alpn_is_upstreams() {
    assert_eq!(
        hash_protocol_id_with_network_id(iroh_gossip::ALPN, DEFAULT_NETWORK_ID),
        upstream_gossip_alpn()
    );
    // The default network id is upstream's constant, byte for byte.
    assert_eq!(
        hex::encode(DEFAULT_NETWORK_ID),
        "f745f8f284789fe66264d6c84e284f5eae080c1b54c3f69f84f04fd0012b8476"
    );
    assert_ne!(
        hash_protocol_id_with_network_id(iroh_gossip::ALPN, [0; 32]),
        upstream_gossip_alpn(),
        "the network id partitions"
    );
}

#[tokio::test]
async fn gossip_registers_the_salted_alpn_with_the_carrier() {
    let key = SigningKey::generate();
    let carrier = TestCarrier::bind(&key, DEFAULT_NETWORK_ID, &loopback_config()).await;
    let (address_book, handle) = mount(carrier.clone(), &key).await;

    let _gossip = Gossip::builder(address_book, handle).spawn().await.unwrap();

    let expected = upstream_gossip_alpn();
    assert!(
        wait_for(|| carrier.alpns().contains(&expected)).await,
        "carrier holds {:?}",
        carrier.alpns()
    );
    assert!(
        !carrier.alpns().contains(&iroh_gossip::ALPN.to_vec()),
        "the plain ALPN is never registered"
    );
}

/// Echoes one stream, then waits for the peer to close.
#[derive(Clone, Debug)]
struct Echo;

impl ProtocolHandler for Echo {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let (mut send, mut recv) = connection.accept_bi().await?;
        let bytes = recv.read_to_end(64).await.map_err(AcceptError::from_err)?;
        send.write_all(&bytes)
            .await
            .map_err(AcceptError::from_err)?;
        send.finish()?;
        connection.closed().await;
        Ok(())
    }
}

const ECHO_ALPN: &[u8] = b"murm-overlay/test/echo";

/// Dial `to`'s echo protocol from `from` and check the reply.
async fn echo(from: &TestCarrier, to: &TestCarrier) -> bool {
    let Ok(connection) = from
        .connect(loopback_addr(&to.endpoint()), ECHO_ALPN.to_vec(), None)
        .await
    else {
        return false;
    };
    let Ok((mut send, mut recv)) = connection.open_bi().await else {
        return false;
    };
    if send.write_all(b"ping").await.is_err() || send.finish().is_err() {
        return false;
    }
    let reply = recv.read_to_end(64).await;
    connection.close(0u32.into(), b"done");
    matches!(reply, Ok(bytes) if bytes == b"ping")
}

#[tokio::test]
async fn dropping_the_overlay_leaves_the_carrier_open() {
    let key = SigningKey::generate();
    let carrier = TestCarrier::bind(&key, DEFAULT_NETWORK_ID, &loopback_config()).await;
    let peer = TestCarrier::bind(
        &SigningKey::generate(),
        DEFAULT_NETWORK_ID,
        &loopback_config(),
    )
    .await;
    carrier.accept(ECHO_ALPN.to_vec(), Box::new(Echo));
    peer.accept(ECHO_ALPN.to_vec(), Box::new(Echo));

    {
        let (address_book, handle) = mount(carrier.clone(), &key).await;
        let _mdns = MdnsDiscovery::builder(address_book.clone(), handle.clone())
            .mode(MdnsDiscoveryMode::Passive)
            .spawn()
            .await
            .unwrap();
        let _discovery = Discovery::builder(address_book.clone(), handle.clone())
            .spawn()
            .await
            .unwrap();
        let _gossip = Gossip::builder(address_book, handle).spawn().await.unwrap();

        let gossip_alpn = upstream_gossip_alpn();
        assert!(wait_for(|| carrier.alpns().contains(&gossip_alpn)).await);

        // Positive control: the carrier carries while the overlay is mounted.
        assert!(echo(&peer, &carrier).await, "echo with the overlay mounted");
        assert!(
            echo(&carrier, &peer).await,
            "dial out with the overlay mounted"
        );
    }

    // Every overlay protocol is withdrawn; the carrier's own stays.
    assert!(
        wait_for(|| carrier.alpns() == vec![ECHO_ALPN.to_vec()]).await,
        "carrier still holds {:?}",
        carrier.alpns()
    );
    assert!(!carrier.endpoint().is_closed());
    assert!(
        echo(&peer, &carrier).await,
        "echo after the overlay dropped"
    );
    assert!(
        echo(&carrier, &peer).await,
        "dial out after the overlay dropped"
    );

    // The check can fail: a closed endpoint does not echo.
    carrier.endpoint().close().await;
    let closed = tokio::time::timeout(Duration::from_secs(5), echo(&peer, &carrier)).await;
    assert!(
        !matches!(closed, Ok(true)),
        "a closed endpoint still echoed"
    );
}
