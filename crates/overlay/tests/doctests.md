```rust
use std::error::Error;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
use murm_overlay::AddressBook;
use murm_overlay::addrs::NodeInfo;
use murm_overlay::test_utils::test_address_book_store;
let store = test_address_book_store().await;

let address_book = AddressBook::builder().store(store).spawn().await?;

let bootstrap_node = {
    let node_id = "c0f3ce745cee96e1e9c01a20746cd503bb2199c2459d8ff8697f5edb30569101"
        .parse()
        .expect("valid hex-encoded Ed25519 public key");
    let relay_url = "https://my.relay.org".parse().expect("valid relay url");

    let endpoint_addr = iroh::EndpointAddr::new(node_id)
       .with_relay_url(relay_url);

    NodeInfo::from(endpoint_addr).bootstrap()
};

address_book.insert_node_info(bootstrap_node).await?;

Ok(())
}
```

```rust
use murm_overlay::addrs::NodeInfo;

let node_id = "c0f3ce745cee96e1e9c01a20746cd503bb2199c2459d8ff8697f5edb30569101"
    .parse()
    .expect("valid hex-encoded Ed25519 public key");
let relay_url = "https://my.relay.org".parse().expect("valid relay url");

let endpoint_addr = iroh_base::EndpointAddr::new(node_id)
   .with_relay_url(relay_url);
let bootstrap_node = NodeInfo::from(endpoint_addr).bootstrap();
```

```rust
use std::error::Error;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
use futures_util::StreamExt;
use murm_overlay::{AddressBook, Gossip};
use murm_overlay::test_utils::{TestEndpoint, test_address_book_store};
let address_book = AddressBook::builder().store(test_address_book_store().await).spawn().await?;
let endpoint = TestEndpoint::builder(address_book.clone())
    .spawn()
    .await?;

let gossip = Gossip::builder(address_book, endpoint).spawn().await?;

let handle = gossip.stream([1; 32].into()).await?;

handle.publish(b"Hello, Panda!").await?;

let mut rx = handle.subscribe();

tokio::spawn(async move {
    while let Some(Ok(_bytes)) = rx.next().await {
    }
});

Ok(())
}
```

```rust
use std::error::Error;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
use futures_util::StreamExt;
use p2panda_core::Hash;
use murm_overlay::iroh_mdns::MdnsDiscoveryMode;
use murm_overlay::{AddressBook, MdnsDiscovery};
use murm_overlay::test_utils::{TestEndpoint, test_address_book_store};
let address_book = AddressBook::builder().store(test_address_book_store().await).spawn().await?;
let endpoint = TestEndpoint::builder(address_book.clone())
    .spawn()
    .await?;

let mdns = MdnsDiscovery::builder(address_book, endpoint)
    .mode(MdnsDiscoveryMode::Active)
    .spawn()
    .await?;

Ok(())
}
```

```rust
use std::error::Error;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
use futures_util::StreamExt;
use p2panda_core::Hash;
use murm_overlay::iroh_mdns::MdnsDiscoveryMode;
use murm_overlay::{AddressBook, CarrierHandle, Discovery, Gossip, MdnsDiscovery};
use murm_overlay::test_utils::{TestCarrier, test_address_book_store};
let signing_key = p2panda_core::SigningKey::generate();
let store = test_address_book_store().await;
let carrier = TestCarrier::bind(&signing_key, murm_overlay::DEFAULT_NETWORK_ID, &Default::default()).await;
let signer = TestCarrier::signer(&signing_key);

let topic = Hash::digest(b"shirokuma-cafe").into();

let address_book = AddressBook::builder().store(store).spawn().await?;

let endpoint = CarrierHandle::builder(carrier, address_book.clone(), signer).spawn()?;

let mdns = MdnsDiscovery::builder(address_book.clone(), endpoint.clone())
    .mode(MdnsDiscoveryMode::Active)
    .spawn()
    .await?;

let discovery = Discovery::builder(address_book.clone(), endpoint.clone())
    .spawn()
    .await?;

let gossip = Gossip::builder(address_book.clone(), endpoint.clone())
    .spawn()
    .await?;

let cafe = gossip.stream(topic).await?;
cafe.publish(b"Hello, Panda!").await?;

let mut rx = cafe.subscribe();
tokio::spawn(async move {
    while let Some(Ok(bytes)) = rx.next().await {
        println!("{}", String::from_utf8(bytes).expect("valid UTF-8 string"));
    }
});

Ok(())
}
```

```rust
# #[cfg(not(feature = "supervisor"))]
# fn main() {}
# #[cfg(feature = "supervisor")]
use std::error::Error;

# #[cfg(feature = "supervisor")]
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
use murm_overlay::{Discovery, Supervisor, AddressBook};
use murm_overlay::test_utils::{TestEndpoint, test_address_book_store};
let address_book = AddressBook::builder().store(test_address_book_store().await).spawn().await?;
let endpoint = TestEndpoint::builder(address_book.clone())
    .spawn()
    .await?;
let supervisor = Supervisor::builder()
    .spawn()
    .await?;

let discovery = Discovery::builder(address_book, endpoint).spawn_linked(&supervisor).await?;

Ok(())
}
```
