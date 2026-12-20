use std::net::SocketAddr;

use transport::{PeerID, RNS_ROUTE_SCHEME, RnsRoute};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hint {
    Peer(PeerID),
    NoiseTcp { addr: SocketAddr, peer: PeerID },
    I2p(String),
    Onion(String),
    Reticulum(RnsRoute),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unrecognized hint")]
pub struct HintError;

fn peer_from_hex(text: &str) -> Option<PeerID> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (slot, pair) in bytes.iter_mut().zip(text.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    PeerID::from_bytes(&bytes).ok()
}

impl Hint {
    pub fn parse(text: &str) -> Result<Self, HintError> {
        if let Some(hex) = text.strip_prefix("peer:") {
            return peer_from_hex(hex).map(Self::Peer).ok_or(HintError);
        }
        if text.starts_with(RNS_ROUTE_SCHEME) {
            return text.parse().map(Self::Reticulum).map_err(|_| HintError);
        }
        if let Some(rest) = text.strip_prefix("noise+tcp://") {
            let (addr, peer) = rest.split_once('/').ok_or(HintError)?;
            return Ok(Self::NoiseTcp {
                addr: addr.parse().map_err(|_| HintError)?,
                peer: peer_from_hex(peer).ok_or(HintError)?,
            });
        }
        match (text.strip_prefix("i2p:"), text.strip_prefix("onion:")) {
            (Some(name), _) if !name.is_empty() => Ok(Self::I2p(name.to_string())),
            (_, Some(name)) if !name.is_empty() => Ok(Self::Onion(name.to_string())),
            _ => Err(HintError),
        }
    }
}
