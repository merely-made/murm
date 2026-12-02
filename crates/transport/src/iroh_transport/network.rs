// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The network id and the salted ALPNs Mere protocols negotiate (decision 3).
//!
//! Every Mere ALPN goes on the wire as `BLAKE3(alpn ++ network_id)`, which is
//! what p2panda-net has always sent, so a [`P2pandaTransport`] peer and an
//! [`IrohTransport`] peer on the same network id agree. Stock iroh protocols
//! an outside caller mounts keep their exact ALPN.
//!
//! [`P2pandaTransport`]: crate::P2pandaTransport
//! [`IrohTransport`]: crate::IrohTransport

/// A network partition: peers on different ids cannot negotiate a Mere ALPN.
/// Not a secret; it travels in the clear.
pub type NetworkId = [u8; 32];

/// The network every Mere host has used so far: p2panda-net's default, which
/// Murm never overrode.
pub const DEFAULT_NETWORK_ID: NetworkId = [
    247, 69, 248, 242, 132, 120, 159, 230, 98, 100, 214, 200, 78, 40, 79, 94, 174, 8, 12, 27, 84,
    195, 246, 159, 132, 240, 79, 208, 1, 43, 132, 118,
];

/// The ALPN negotiated for Mere protocol `alpn` on `network`:
/// `BLAKE3(alpn ++ network)`.
pub fn salted_alpn(alpn: &[u8], network: &NetworkId) -> Vec<u8> {
    iroh_blobs::Hash::new([alpn, network.as_slice()].concat())
        .as_bytes()
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default is p2panda-net's own constant, byte for byte, while the
    /// dependency is still here to compare against.
    #[test]
    fn the_default_network_is_p2pandas() {
        assert_eq!(DEFAULT_NETWORK_ID, p2panda_net::DEFAULT_NETWORK_ID);
    }

    /// p2panda-net's salt function is private, so its output is pinned through
    /// p2panda-core's BLAKE3, the hash p2panda-net calls, over the same input.
    #[test]
    fn the_salt_is_p2pandas_hash() {
        for alpn in [&b"mere/test/v1"[..], iroh_blobs::ALPN, b""] {
            let theirs = p2panda_core::Hash::digest(
                [alpn, p2panda_net::DEFAULT_NETWORK_ID.as_slice()].concat(),
            );
            assert_eq!(
                salted_alpn(alpn, &DEFAULT_NETWORK_ID),
                theirs.as_bytes().to_vec()
            );
        }
        assert_ne!(
            salted_alpn(b"mere/test/v1", &DEFAULT_NETWORK_ID),
            salted_alpn(b"mere/test/v1", &[0; 32]),
            "the network id partitions"
        );
    }
}
