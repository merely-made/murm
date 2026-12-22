#![cfg_attr(doctest, doc = include_str!("../tests/doctests.md"))]
#![doc(html_root_url = "https://docs.rs/transport/0.0.1")]
#![warn(missing_docs)]

mod accepted;
mod alpn;
#[cfg(feature = "iroh")]
pub mod blob_source;
#[cfg(feature = "iroh")]
pub mod blobs;
#[cfg(feature = "content")]
pub mod content;
#[cfg(feature = "directory")]
pub mod directory;
mod error;
#[cfg(feature = "hidden")]
pub mod hidden_transport;
#[cfg(feature = "i2p")]
pub mod i2p;
#[cfg(feature = "i2p-transport")]
pub mod i2p_transport;
#[cfg(feature = "iroh")]
mod iroh_carrier;
#[cfg(feature = "iroh")]
pub mod iroh_transport;
pub mod memory;
#[cfg(feature = "mux")]
pub mod mux;
#[cfg(feature = "noise")]
pub mod noise;
#[cfg(feature = "notochord")]
pub mod notochord;
mod outbound;
mod peer_id;
#[cfg(feature = "iroh")]
mod peer_route;
#[cfg(feature = "reticulum")]
pub mod reticulum_transport;
mod rns_route;
#[cfg(feature = "noise")]
pub mod security;
mod transport;

pub use crate::accepted::{
    AcceptedSession, IngressContext, IngressInterfaceId, RateClass, Resolution, TransportKind,
};
pub use crate::alpn::Alpn;
#[cfg(feature = "iroh")]
pub use crate::blobs::{
    BlobError, BlobHash, BlobLease, BlobPeerAuthorizer, BlobReadAuthorizer, BlobScope, BlobStore,
};
pub use crate::error::TransportError;
#[cfg(feature = "iroh")]
pub use crate::iroh_carrier::{
    BindIps, BoundedAcceptHandle, BoundedAcceptStats, IrohStream, RawConnect, parse_ticket,
};
#[cfg(feature = "iroh")]
pub use crate::iroh_transport::{
    AddressSigner, ConnectionDirection, ConnectionOutcome, IrohTransport, IrohTransportBuilder,
};
#[cfg(feature = "notochord")]
pub use crate::notochord::{initiator_binding, initiator_link_binding};
pub use crate::outbound::OutboundSession;
pub use crate::peer_id::PeerID;
#[cfg(feature = "iroh")]
pub use crate::peer_route::{PeerAddr, PeerPath, decode_peer_ticket, encode_peer_ticket};
#[cfg(feature = "reticulum")]
pub use crate::reticulum_transport::{
    ReticulumInterface, ReticulumStream, ReticulumTransport, ReticulumTransportBuilder,
};
pub use crate::rns_route::{RNS_ROUTE_SCHEME, RnsRoute, RnsRouteError};
pub use crate::transport::Transport;
#[cfg(feature = "iroh")]
pub use iroh::RelayUrl;
#[cfg(feature = "reticulum")]
pub use retinue;
#[cfg(feature = "reticulum")]
pub use retinue::{endpoint::NetworkStampPolicy, stamp::StampCost};

pub use identity::{Ed25519PublicKey, IdentityProvider};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const STAGE: &str = "pre-alpha";

#[cfg(test)]
mod tests {
    use super::*;
    use identity::InMemoryProvider;

    #[test]
    fn alpn_from_str_round_trips() {
        let alpn = Alpn::new("murm/sync/v1");
        assert_eq!(alpn.as_bytes(), b"murm/sync/v1");
        assert_eq!(alpn.len(), 12);
        assert!(!alpn.is_empty());
    }

    #[test]
    fn empty_alpn_reports_empty() {
        let alpn = Alpn::new("");
        assert!(alpn.is_empty());
        assert_eq!(alpn.len(), 0);
    }

    #[test]
    fn alpn_equality_and_hashing() {
        use std::collections::HashSet;
        let a = Alpn::new("murm/sync/v1");
        let b = Alpn::new("murm/sync/v1");
        let c = Alpn::new("mere/coop/v1");
        assert_eq!(a, b);
        assert_ne!(a, c);

        let mut set = HashSet::new();
        set.insert(a);
        assert!(set.contains(&b));
        assert!(!set.contains(&c));
    }

    #[test]
    fn peer_id_round_trips_through_bytes() {
        let provider = InMemoryProvider::from_seed([42; 32]);
        let pk = provider.master_public_key();
        let peer_id = PeerID::from_public_key(pk);
        let bytes = peer_id.to_bytes();
        let recovered = PeerID::from_bytes(&bytes).unwrap();
        assert_eq!(peer_id, recovered);
    }

    #[test]
    fn peer_id_carries_public_key_equality() {
        let p1 = InMemoryProvider::from_seed([7; 32]);
        let p2 = InMemoryProvider::from_seed([7; 32]);
        let p3 = InMemoryProvider::from_seed([8; 32]);

        let n1 = PeerID::from_public_key(p1.master_public_key());
        let n2 = PeerID::from_public_key(p2.master_public_key());
        let n3 = PeerID::from_public_key(p3.master_public_key());

        assert_eq!(n1, n2);
        assert_ne!(n1, n3);
    }

    #[test]
    fn peer_id_works_as_hashmap_key() {
        use std::collections::HashMap;
        let p1 = InMemoryProvider::from_seed([1; 32]);
        let p2 = InMemoryProvider::from_seed([2; 32]);
        let n1 = PeerID::from_public_key(p1.master_public_key());
        let n2 = PeerID::from_public_key(p2.master_public_key());

        let mut map = HashMap::new();
        map.insert(n1, "peer-one");
        map.insert(n2, "peer-two");

        assert_eq!(map.get(&n1), Some(&"peer-one"));
        assert_eq!(map.get(&n2), Some(&"peer-two"));
    }

    #[test]
    fn peer_id_from_implements_from_pubkey() {
        let p = InMemoryProvider::from_seed([13; 32]);
        let pk = p.master_public_key();
        let peer_id_via_from: PeerID = pk.into();
        let peer_id_via_method = PeerID::from_public_key(pk);
        assert_eq!(peer_id_via_from, peer_id_via_method);
    }
}
