use crate::{Alpn, PeerID};

pub const NOISE_PROFILE: &[u8] = b"mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519";
pub const NOISE_PROFILE_VERSION: u16 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoiseHandshakeFacts {
    pub(super) initiator: PeerID,
    pub(super) responder: PeerID,
    pub(super) handshake_hash: [u8; 32],
    pub(super) local_is_initiator: bool,
}

impl NoiseHandshakeFacts {
    pub fn profile(&self) -> &'static [u8] {
        NOISE_PROFILE
    }
    pub fn version(&self) -> u16 {
        NOISE_PROFILE_VERSION
    }
    pub fn handshake_hash(&self) -> &[u8; 32] {
        &self.handshake_hash
    }
    pub fn initiator(&self) -> PeerID {
        self.initiator
    }
    pub fn responder(&self) -> PeerID {
        self.responder
    }
    pub fn peer(&self) -> PeerID {
        if self.local_is_initiator {
            self.responder
        } else {
            self.initiator
        }
    }
    #[cfg_attr(not(feature = "mux"), allow(dead_code))]
    pub(crate) fn local_is_initiator(&self) -> bool {
        self.local_is_initiator
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoiseSessionFacts {
    pub(super) handshake: NoiseHandshakeFacts,
    pub(super) protocol: Alpn,
}

impl NoiseSessionFacts {
    pub(crate) fn from_verified(handshake: NoiseHandshakeFacts, protocol: Alpn) -> Self {
        Self {
            handshake,
            protocol,
        }
    }
    pub fn handshake(&self) -> &NoiseHandshakeFacts {
        &self.handshake
    }
    pub fn protocol(&self) -> &Alpn {
        &self.protocol
    }
    pub fn peer(&self) -> PeerID {
        self.handshake.peer()
    }
}
