use identity::{Ed25519PublicKey, IdentityError};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PeerID(Ed25519PublicKey);

impl PeerID {
    pub fn from_public_key(pk: Ed25519PublicKey) -> Self {
        Self(pk)
    }

    pub fn public_key(&self) -> Ed25519PublicKey {
        self.0
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self, IdentityError> {
        Ed25519PublicKey::from_bytes(bytes).map(Self)
    }
}

impl From<Ed25519PublicKey> for PeerID {
    fn from(pk: Ed25519PublicKey) -> Self {
        Self(pk)
    }
}
