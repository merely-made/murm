// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! # Mere-Transport
//!
//! Peer transport layer for the [`mere`](https://crates.io/crates/mere)
//! browser workspace. Wraps [iroh](https://www.iroh.computer) for
//! authenticated, encrypted QUIC streams between known peers, and exposes
//! the [`Transport`] trait the rest of the workspace consumes.
//!
//! ## Design
//!
//! - **Identity** is provider-neutral at the transport boundary: Mere callers
//!   can supply an [`identity`] keypair, while external providers can supply a
//!   raw Ed25519 seed. The same signing key determines the [`PeerID`].
//! - **Streams are byte-oriented**: the [`Transport::Stream`] associated
//!   type is `AsyncRead + AsyncWrite`, so consumers can layer their own
//!   framing (a space's p2panda operations, MLS's TLS-style, etc.) on top.
//! - **ALPNs are explicit**: each protocol registers its own ALPN string
//!   (`murm/sync/v1`, `mere/coop/v1`, etc.) so multiple protocols can share
//!   one peer connection without ambiguity.
//! - **Generic over implementation**: consumers take `T: Transport` rather
//!   than `Box<dyn Transport>`, so the same code works against real iroh in
//!   production and against an in-memory transport in tests.
//!
//! ## Status
//!
//! Pre-1.0. The trait surface and the in-memory test fixture
//! ([`memory::MemoryTransport`]) shipped in 0.0.1 (Phase 2B).
//! `IrohTransport` (the default-on `iroh` feature) is the production
//! carrier: it binds its own iroh endpoint, runs the accept loop and the
//! salted ALPN table, and serves blobs. Gossip, discovery and topics are an
//! overlay mounted on it from `murm-sync`, not part of this crate.
//!
//! ## Consumers
//!
//! - [`murm-sync`](https://crates.io/crates/murm-sync) — a space's sync rides
//!   on transport streams
//! - [`gemot`](https://crates.io/crates/gemot) — community/federation
//!   sync (planned)
//! - Future: [`eidetic`](https://crates.io/crates/eidetic) sync, co-op session orchestration

#![doc(html_root_url = "https://docs.rs/transport/0.0.1")]
#![warn(missing_docs)]

mod accepted;
mod alpn;
#[cfg(feature = "iroh")]
pub mod blob_source;
#[cfg(feature = "iroh")]
pub mod blobs;
mod error;
#[cfg(feature = "i2p")]
pub mod i2p;
/// I2P as a [`Transport`], each stream a Noise session (graphshell:mere-cli D12).
#[cfg(feature = "i2p-transport")]
pub mod i2p_transport;
#[cfg(feature = "iroh")]
mod iroh_carrier;
/// The iroh carrier: binds its own endpoint (murm_under_p2mere A2).
#[cfg(feature = "iroh")]
pub mod iroh_transport;
#[cfg(feature = "directory")]
pub mod directory;
pub mod memory;
/// One connection per peer on the stream carriers: Noise, then yamux.
#[cfg(feature = "mux")]
pub mod mux;
/// An encrypted session layer that composes *over* a carrier's stream, rather
/// than being a carrier itself. See the module docs for the layering.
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
/// Owner-selected session security with bounded setup and admission leases.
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
/// A relay URL for [`IrohTransportBuilder::relay_url`], so a consumer needs
/// no iroh dependency of its own to configure one.
#[cfg(feature = "iroh")]
pub use iroh::RelayUrl;
/// The Reticulum stack itself, for drivers of
/// [`ReticulumTransport::attach_packet_interface`]: its packet queues, sinks
/// and the deterministic loss model in `retinue::lossy`.
#[cfg(feature = "reticulum")]
pub use retinue;
/// Network stamp policy and cost for [`ReticulumTransportBuilder::network_stamps`].
#[cfg(feature = "reticulum")]
pub use retinue::{endpoint::NetworkStampPolicy, stamp::StampCost};

// Re-export commonly-used identity types so consumers don't need a direct
// dependency on `identity` for the basic identity-into-transport flow.
pub use identity::{Ed25519PublicKey, IdentityProvider};

/// Crate version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Lifecycle stage marker.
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
