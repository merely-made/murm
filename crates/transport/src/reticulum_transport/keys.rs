use hkdf::Hkdf;
use sha2::Sha256;

use identity::Ed25519Keypair;
use retinue::identity::PrivateIdentity;

const X25519_HKDF_INFO: &[u8] = b"mere-reticulum-identity-v1";

pub(super) fn derive_identity(master: &Ed25519Keypair) -> PrivateIdentity {
    let seed = master.to_seed();
    let hk = Hkdf::<Sha256>::new(None, &seed);
    let mut secret = [0u8; 64];
    hk.expand(X25519_HKDF_INFO, &mut secret[..32])
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    secret[32..].copy_from_slice(&seed);

    PrivateIdentity::from_secret_bytes(&secret)
}
