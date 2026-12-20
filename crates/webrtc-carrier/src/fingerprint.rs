use std::fmt;

use crate::codec::{hex_digit_upper, to_hex_upper};
use crate::error::FingerprintError;

pub const DTLS_FINGERPRINT_BYTES: usize = 32;

pub const CANONICAL_FINGERPRINT_BYTES: usize = 1 + DTLS_FINGERPRINT_BYTES;

pub const FINGERPRINT_ALGORITHM: &str = "sha-256";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FingerprintRole {
    Client,
    Server,
}

impl FingerprintRole {
    pub const fn tag(self) -> u8 {
        match self {
            Self::Client => 0x01,
            Self::Server => 0x02,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Server => "server",
        }
    }
}

impl fmt::Display for FingerprintRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DtlsFingerprint {
    role: FingerprintRole,
    digest: [u8; DTLS_FINGERPRINT_BYTES],
}

impl DtlsFingerprint {
    pub const fn new(role: FingerprintRole, digest: [u8; DTLS_FINGERPRINT_BYTES]) -> Self {
        Self { role, digest }
    }

    pub fn parse_sdp_hex(role: FingerprintRole, text: &str) -> Result<Self, FingerprintError> {
        let bytes = text.as_bytes();
        let groups: Vec<&[u8]> = bytes.split(|byte| *byte == b':').collect();
        if groups.len() != DTLS_FINGERPRINT_BYTES {
            return Err(FingerprintError::OctetCount { got: groups.len() });
        }
        let mut digest = [0u8; DTLS_FINGERPRINT_BYTES];
        for (index, group) in groups.iter().enumerate() {
            if group.len() != 2 {
                return Err(FingerprintError::Octet { index });
            }
            let hi = hex_digit_upper(group[0]).ok_or(FingerprintError::Octet { index })?;
            let lo = hex_digit_upper(group[1]).ok_or(FingerprintError::Octet { index })?;
            digest[index] = (hi << 4) | lo;
        }
        Ok(Self { role, digest })
    }

    pub fn parse_sdp_attribute(
        role: FingerprintRole,
        value: &str,
    ) -> Result<Self, FingerprintError> {
        let mut parts = value.split(' ').filter(|part| !part.is_empty());
        let algorithm = parts.next().ok_or(FingerprintError::Attribute)?;
        let hex = parts.next().ok_or(FingerprintError::Attribute)?;
        if parts.next().is_some() {
            return Err(FingerprintError::Attribute);
        }
        if !algorithm.eq_ignore_ascii_case(FINGERPRINT_ALGORITHM) {
            return Err(FingerprintError::Algorithm {
                got: algorithm.to_owned(),
            });
        }
        Self::parse_sdp_hex(role, hex)
    }

    pub const fn role(&self) -> FingerprintRole {
        self.role
    }

    pub const fn digest(&self) -> &[u8; DTLS_FINGERPRINT_BYTES] {
        &self.digest
    }

    pub fn canonical_bytes(&self) -> [u8; CANONICAL_FINGERPRINT_BYTES] {
        let mut out = [0u8; CANONICAL_FINGERPRINT_BYTES];
        out[0] = self.role.tag();
        out[1..].copy_from_slice(&self.digest);
        out
    }

    pub fn to_sdp_hex(&self) -> String {
        let hex = to_hex_upper(&self.digest);
        let mut out = String::with_capacity(DTLS_FINGERPRINT_BYTES * 3 - 1);
        for (index, pair) in hex.as_bytes().chunks_exact(2).enumerate() {
            if index > 0 {
                out.push(':');
            }
            out.push(pair[0] as char);
            out.push(pair[1] as char);
        }
        out
    }
}

impl fmt::Debug for DtlsFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DtlsFingerprint({}, {})", self.role, self.to_sdp_hex())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hex() -> String {
        DtlsFingerprint::new(FingerprintRole::Client, [0xab; DTLS_FINGERPRINT_BYTES]).to_sdp_hex()
    }

    #[test]
    fn sdp_hex_round_trips() {
        let text = sample_hex();
        assert!(text.starts_with("AB:AB:"));
        assert_eq!(text.len(), DTLS_FINGERPRINT_BYTES * 3 - 1);
        let parsed =
            DtlsFingerprint::parse_sdp_hex(FingerprintRole::Client, &text).expect("parses");
        assert_eq!(parsed.digest(), &[0xab; DTLS_FINGERPRINT_BYTES]);
        assert_eq!(parsed.role(), FingerprintRole::Client);
    }

    #[test]
    fn an_attribute_value_round_trips() {
        let value = format!("sha-256 {}", sample_hex());
        let parsed =
            DtlsFingerprint::parse_sdp_attribute(FingerprintRole::Server, &value).expect("parses");
        assert_eq!(parsed.role(), FingerprintRole::Server);
        assert_eq!(parsed.digest(), &[0xab; DTLS_FINGERPRINT_BYTES]);
    }

    #[test]
    fn a_weaker_algorithm_is_refused() {
        let value = format!("sha-1 {}", sample_hex());
        assert_eq!(
            DtlsFingerprint::parse_sdp_attribute(FingerprintRole::Server, &value),
            Err(FingerprintError::Algorithm {
                got: "sha-1".to_owned()
            })
        );
    }

    #[test]
    fn lowercase_hex_is_refused() {
        let text = sample_hex().to_ascii_lowercase();
        assert_eq!(
            DtlsFingerprint::parse_sdp_hex(FingerprintRole::Client, &text),
            Err(FingerprintError::Octet { index: 0 })
        );
    }

    #[test]
    fn the_role_tag_distinguishes_the_two_ends() {
        let digest = [0x5a; DTLS_FINGERPRINT_BYTES];
        let client = DtlsFingerprint::new(FingerprintRole::Client, digest);
        let server = DtlsFingerprint::new(FingerprintRole::Server, digest);
        assert_ne!(client.canonical_bytes(), server.canonical_bytes());
        assert_eq!(client.canonical_bytes()[1..], server.canonical_bytes()[1..]);
    }
}
