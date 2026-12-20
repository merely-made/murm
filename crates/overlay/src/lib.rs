#![cfg_attr(doctest, doc = include_str!("../tests/doctests.md"))]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![allow(
    clippy::result_large_err,
    reason = "https://github.com/p2panda/p2panda/issues/1458"
)]

pub mod address_book;
pub mod addrs;
pub mod codec;
pub mod discovery;
pub mod gossip;
pub mod iroh_endpoint;
pub mod iroh_mdns;
#[cfg(feature = "supervisor")]
pub mod supervisor;
#[cfg(any(test, feature = "test_utils"))]
#[doc(hidden)]
pub mod test_utils;
pub mod utils;
pub mod watchers;

#[doc(inline)]
pub use address_book::AddressBook;
#[doc(inline)]
pub use discovery::Discovery;
#[doc(inline)]
pub use gossip::Gossip;
#[doc(inline)]
pub use iroh_endpoint::{Carrier, CarrierHandle};
#[doc(inline)]
pub use iroh_mdns::MdnsDiscovery;
#[cfg(feature = "supervisor")]
#[doc(inline)]
pub use supervisor::Supervisor;

pub type NodeId = p2panda_core::VerifyingKey;

pub type NetworkId = [u8; 32];

pub type ProtocolId = Vec<u8>;

pub const DEFAULT_NETWORK_ID: NetworkId = [
    247, 69, 248, 242, 132, 120, 159, 230, 98, 100, 214, 200, 78, 40, 79, 94, 174, 8, 12, 27, 84,
    195, 246, 159, 132, 240, 79, 208, 1, 43, 132, 118,
];

pub fn hash_protocol_id_with_network_id(
    protocol_id: impl AsRef<[u8]>,
    network_id: NetworkId,
) -> Vec<u8> {
    p2panda_core::Hash::digest([protocol_id.as_ref(), &network_id].concat())
        .as_bytes()
        .to_vec()
}
