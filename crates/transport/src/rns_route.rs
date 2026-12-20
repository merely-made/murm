use std::fmt;
use std::str::FromStr;

use crate::PeerID;

pub const RNS_ROUTE_SCHEME: &str = "rns:";

const IDENTITY_LEN: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RnsRoute {
    identity: [u8; IDENTITY_LEN],
    peer: PeerID,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RnsRouteError {
    #[error("not an rns: route")]
    Malformed,
    #[error("the route's signing key is not a valid public key")]
    BadKey,
}

impl RnsRoute {
    pub fn from_public_bytes(identity: [u8; IDENTITY_LEN]) -> Result<Self, RnsRouteError> {
        let mut signing = [0u8; 32];
        signing.copy_from_slice(&identity[32..]);
        let peer = PeerID::from_bytes(&signing).map_err(|_| RnsRouteError::BadKey)?;
        Ok(Self { identity, peer })
    }

    pub fn public_bytes(&self) -> &[u8; IDENTITY_LEN] {
        &self.identity
    }

    pub fn peer(&self) -> PeerID {
        self.peer
    }
}

impl fmt::Display for RnsRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(RNS_ROUTE_SCHEME)?;
        for byte in self.identity {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for RnsRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RnsRoute({self})")
    }
}

impl FromStr for RnsRoute {
    type Err = RnsRouteError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let hex = text
            .strip_prefix(RNS_ROUTE_SCHEME)
            .filter(|hex| hex.len() == IDENTITY_LEN * 2)
            .ok_or(RnsRouteError::Malformed)?;
        let mut identity = [0u8; IDENTITY_LEN];
        for (slot, pair) in identity.iter_mut().zip(hex.as_bytes().chunks(2)) {
            let pair = std::str::from_utf8(pair).map_err(|_| RnsRouteError::Malformed)?;
            *slot = u8::from_str_radix(pair, 16).map_err(|_| RnsRouteError::Malformed)?;
        }
        Self::from_public_bytes(identity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route() -> RnsRoute {
        let mut identity = [7u8; IDENTITY_LEN];
        let key = identity::Ed25519Keypair::from_seed([3u8; 32]);
        identity[32..].copy_from_slice(&key.public_key().to_bytes());
        RnsRoute::from_public_bytes(identity).unwrap()
    }

    #[test]
    fn text_round_trips_and_names_the_signing_half() {
        let route = route();
        let text = route.to_string();
        assert_eq!(text.len(), 4 + 128);
        let parsed: RnsRoute = text.parse().unwrap();
        assert_eq!(parsed, route);
        assert_eq!(parsed.peer().to_bytes(), route.public_bytes()[32..]);
    }

    #[test]
    fn malformed_text_is_refused() {
        let text = route().to_string();
        for bad in [
            &text[4..],
            &text[..text.len() - 1],
            &format!("{}g", &text[..text.len() - 1]),
            "rns:",
            "peer:00",
        ] {
            assert_eq!(
                bad.parse::<RnsRoute>(),
                Err(RnsRouteError::Malformed),
                "{bad}"
            );
        }
    }
}
