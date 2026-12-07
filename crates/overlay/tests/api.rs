// SPDX-License-Identifier: MIT OR Apache-2.0

use futures_util::StreamExt;
use murm_overlay::iroh_mdns::MdnsDiscoveryMode;
use murm_overlay::test_utils::{TestCarrier, test_address_book_store};
use murm_overlay::{AddressBook, CarrierHandle, Discovery, Gossip, MdnsDiscovery};
use p2panda_core::SigningKey;

#[tokio::test]
async fn modular_api() {
    let signing_key = SigningKey::generate();

    // Bind: the host's carrier owns the endpoint.
    let carrier = TestCarrier::bind(&signing_key, [42; 32], &Default::default()).await;

    // Adopt: mount the overlay on it.
    let address_book = AddressBook::builder()
        .store(test_address_book_store().await)
        .spawn()
        .await
        .unwrap();
    let endpoint = CarrierHandle::builder(
        carrier,
        address_book.clone(),
        TestCarrier::signer(&signing_key),
    )
    .spawn()
    .unwrap();

    // Start the services.

    let _mdns = MdnsDiscovery::builder(address_book.clone(), endpoint.clone())
        .mode(MdnsDiscoveryMode::Active)
        .spawn()
        .await
        .unwrap();

    let _discovery = Discovery::builder(address_book.clone(), endpoint.clone())
        .spawn()
        .await
        .unwrap();

    let gossip = Gossip::builder(address_book, endpoint.clone())
        .spawn()
        .await
        .unwrap();

    let handle = gossip.stream([1; 32].into()).await.unwrap();
    handle.publish(b"Hello, Panda!").await.unwrap();
    let mut rx = handle.subscribe();

    tokio::spawn(async move {
        while let Some(_bytes) = rx.next().await {
            // ...
        }
    });
}
