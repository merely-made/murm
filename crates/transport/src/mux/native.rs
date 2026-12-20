use sha2::{Digest, Sha256};

use super::MuxStream;
use crate::TransportError;
use crate::security::{NativeChannelFacts, NativeSecured, sealed};

pub const MUX_STREAM_PROFILE: &[u8] =
    b"mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519/yamux-stream";
pub const MUX_STREAM_PROFILE_VERSION: u16 = 1;

fn binding(hash: &[u8; 32], id: u32, protocol: &[u8]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update((MUX_STREAM_PROFILE.len() as u16).to_be_bytes());
    digest.update(MUX_STREAM_PROFILE);
    digest.update(MUX_STREAM_PROFILE_VERSION.to_be_bytes());
    digest.update(hash);
    digest.update(id.to_be_bytes());
    digest.update((protocol.len() as u16).to_be_bytes());
    digest.update(protocol);
    digest.finalize().into()
}

impl sealed::Sealed for MuxStream {}

impl NativeSecured for MuxStream {
    fn native_channel_facts(&self) -> Result<NativeChannelFacts, TransportError> {
        let handshake = self.handshake();
        let id = self.yamux_id();
        let opened_by_dialler = id % 2 == 1;
        let (initiator, responder) = if opened_by_dialler {
            (handshake.initiator(), handshake.responder())
        } else {
            (handshake.responder(), handshake.initiator())
        };
        Ok(NativeChannelFacts {
            profile: MUX_STREAM_PROFILE,
            version: MUX_STREAM_PROFILE_VERSION,
            initiator,
            responder,
            protocol: self.protocol().clone(),
            binding: binding(handshake.handshake_hash(), id, self.protocol().as_bytes()),
            local_is_initiator: opened_by_dialler == handshake.local_is_initiator(),
        })
    }
}

#[cfg(test)]
mod tests;
