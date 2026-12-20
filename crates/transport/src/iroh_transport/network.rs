pub type NetworkId = [u8; 32];

pub const DEFAULT_NETWORK_ID: NetworkId = [
    247, 69, 248, 242, 132, 120, 159, 230, 98, 100, 214, 200, 78, 40, 79, 94, 174, 8, 12, 27, 84,
    195, 246, 159, 132, 240, 79, 208, 1, 43, 132, 118,
];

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
