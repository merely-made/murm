// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The network id and the salted ALPNs Mere protocols negotiate (decision 3).
//!
//! Every Mere ALPN goes on the wire as `BLAKE3(alpn ++ network_id)`, which is
//! what p2panda-net has always sent, so peers of any Mere build on the same
//! network id agree. Stock iroh protocols an outside caller mounts keep their
//! exact ALPN.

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

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The bytes on the wire, fixed. Captured from p2panda-net 0.12.2's salt
    /// (`p2panda_core::Hash::digest(alpn ++ network)`), which this function
    /// was pinned equal to and which the old combined transport was seen negotiating
    /// before it was deleted (murm_under_p2mere D17).
    #[test]
    fn the_salt_is_the_bytes_every_mere_peer_sends() {
        for (alpn, wire) in [
            (
                &b"mere/test/salt/v1"[..],
                "76473ff502e5897513af463ebf994e2b9b9574ac63416d54893bf7a58b5f42ea",
            ),
            (
                iroh_blobs::ALPN,
                "830cd5fef649c468718ce7a5e916200c236fb7ecc7e34ec9a1fbb310a2a222f7",
            ),
            (
                b"",
                "e79d45a3794a0f678d1d747428a1a50643e1e01a146f24d12b2daed164120458",
            ),
        ] {
            assert_eq!(hex(&salted_alpn(alpn, &DEFAULT_NETWORK_ID)), wire);
        }
        assert_eq!(
            hex(&salted_alpn(b"mere/test/v1", &[0; 32])),
            "cb097fc1a4c503ecaac658cbd174cd69d4b7f65ae149f9d58ccd17e8a1fea762",
            "the network id partitions"
        );
    }
}
