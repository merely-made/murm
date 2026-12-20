use super::*;

fn keypair(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

fn payload(key: &[u8], signature: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, 1, key);
    put_bytes(&mut out, 2, signature);
    out
}

#[test]
fn the_identity_key_encodes_as_the_peer_id_specs_ed25519_vector() {
    let private = unhex(
        "080112407e0830617c4a7de83925dfb2694556b12936c477a0e1feb2e148ec9da60fee7d\
         1ed1e8fae2c4a144b8be8fd4b47bf3d3b34b871c3cacf6010f0e42d474fce27e",
    );
    let seed: [u8; 32] = private[4..36].try_into().unwrap();
    let public = unhex("080112201ed1e8fae2c4a144b8be8fd4b47bf3d3b34b871c3cacf6010f0e42d474fce27e");
    let key = Ed25519Keypair::from_seed(seed).public_key();
    assert_eq!(encode_public_key(&key), public);
    assert_eq!(decode_public_key(&public).unwrap(), key);
}

#[test]
fn the_payload_is_the_key_then_the_signature_over_the_static_key() {
    let identity = keypair(1);
    let static_key = [9u8; 32];
    let bytes = encode(&identity, &static_key);
    assert_eq!(bytes.len(), 2 + 36 + 2 + 64);
    assert_eq!(&bytes[..2], &[0x0a, 36]);
    assert_eq!(&bytes[2..38], encode_public_key(&identity.public_key()));
    assert_eq!(&bytes[38..40], &[0x12, 64]);
    let mut signed = b"noise-libp2p-static-key:".to_vec();
    signed.extend_from_slice(&static_key);
    assert_eq!(&bytes[40..], identity.sign(&signed).to_bytes());
}

#[test]
fn a_payload_verifies_against_the_static_key_it_signed() {
    let identity = keypair(1);
    let bytes = encode(&identity, &[42u8; 32]);
    assert_eq!(
        verify(&bytes, &[42u8; 32]).unwrap(),
        PeerID::from_public_key(identity.public_key()),
    );
}

#[test]
fn a_payload_for_another_static_key_is_refused() {
    let bytes = encode(&keypair(1), &[42u8; 32]);
    assert_eq!(verify(&bytes, &[43u8; 32]), Err(ProofError::Unproven));
}

#[test]
fn a_payload_signed_by_someone_else_is_refused() {
    let (mine, theirs) = (keypair(1), keypair(2));
    let static_key = [42u8; 32];
    let signature = mine.sign(&signed_message(&static_key)).to_bytes();
    let swapped = payload(&encode_public_key(&theirs.public_key()), &signature);
    assert_eq!(verify(&swapped, &static_key), Err(ProofError::Unproven));
}

#[test]
fn extensions_and_unknown_fields_are_skipped() {
    let identity = keypair(3);
    let static_key = [7u8; 32];
    let mut bytes = Vec::new();
    let mut extensions = Vec::new();
    put_bytes(&mut extensions, 2, b"/yamux/1.0.0");
    put_bytes(&mut bytes, 4, &extensions);
    bytes.extend_from_slice(&encode(&identity, &static_key));
    put_varint(&mut bytes, (9 << 3) | u64::from(VARINT));
    put_varint(&mut bytes, 300);
    put_varint(&mut bytes, (10 << 3) | u64::from(FIXED64));
    bytes.extend_from_slice(&[0; 8]);
    put_varint(&mut bytes, (11 << 3) | u64::from(FIXED32));
    bytes.extend_from_slice(&[0; 4]);
    assert_eq!(
        verify(&bytes, &static_key).unwrap(),
        PeerID::from_public_key(identity.public_key())
    );
}

#[test]
fn a_key_of_another_type_is_refused() {
    let identity = keypair(4);
    let static_key = [5u8; 32];
    let signature = identity.sign(&signed_message(&static_key)).to_bytes();
    let raw = identity.public_key().to_bytes();

    let mut secp = Vec::new();
    put_varint(&mut secp, 1 << 3);
    put_varint(&mut secp, 2);
    put_bytes(&mut secp, 2, &raw);
    let mut untyped = Vec::new();
    put_bytes(&mut untyped, 2, &raw);
    let mut short = Vec::new();
    put_varint(&mut short, 1 << 3);
    put_varint(&mut short, KEY_TYPE_ED25519);
    put_bytes(&mut short, 2, &raw[..31]);
    for key in [secp, untyped, short] {
        assert_eq!(
            verify(&payload(&key, &signature), &static_key),
            Err(ProofError::BadKey)
        );
    }
}

#[test]
fn malformed_payloads_are_refused_rather_than_panicking() {
    let identity = keypair(6);
    let good = encode(&identity, &[0u8; 32]);
    let key = encode_public_key(&identity.public_key());
    let cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        good[..good.len() - 1].to_vec(),
        vec![0x0a, 0x7f, 0x08],
        vec![
            0x08, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        ],
        vec![0x08, 0x01],
        vec![0x02, 0x00],
        vec![0x1b],
        payload(&key, &[])[..2 + key.len()].to_vec(),
        payload(&key, &[0u8; 63]),
    ];
    for bytes in cases {
        assert_eq!(
            verify(&bytes, &[0u8; 32]),
            Err(ProofError::Malformed),
            "{bytes:02x?}"
        );
    }
}
