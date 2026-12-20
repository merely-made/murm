use crate::{Alpn, PeerID, TransportError};

pub const NATIVE_PROFILE: &[u8] = b"mere/iroh-tls-exporter-bistream";

pub(crate) mod sealed {
    pub trait Sealed {}
}

pub trait NativeSecured: sealed::Sealed {
    fn native_channel_facts(&self) -> Result<NativeChannelFacts, TransportError>;
}

#[derive(Clone)]
pub struct NativeChannelFacts {
    pub(crate) profile: &'static [u8],
    pub(crate) version: u16,
    pub(crate) initiator: PeerID,
    pub(crate) responder: PeerID,
    pub(crate) protocol: Alpn,
    pub(crate) binding: [u8; 32],
    pub(crate) local_is_initiator: bool,
}

impl NativeChannelFacts {
    pub fn peer(&self) -> PeerID {
        if self.local_is_initiator {
            self.responder
        } else {
            self.initiator
        }
    }
    pub fn initiator(&self) -> PeerID {
        self.initiator
    }
    pub fn responder(&self) -> PeerID {
        self.responder
    }
    pub fn protocol(&self) -> &Alpn {
        &self.protocol
    }
    pub fn binding(&self) -> &[u8; 32] {
        &self.binding
    }
    pub fn profile(&self) -> &'static [u8] {
        self.profile
    }
    pub fn version(&self) -> u16 {
        self.version
    }
}

impl std::fmt::Debug for NativeChannelFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeChannelFacts").finish_non_exhaustive()
    }
}
