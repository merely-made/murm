use blake3::Hasher;

use crate::codec::push_field;
use crate::error::ChallengeError;
use crate::fingerprint::{DtlsFingerprint, FingerprintRole};
use crate::invite::InviteId;

pub const NONCE_BYTES: usize = 32;

pub const SHARED_LINK_BYTES: usize = 16;

pub const MAX_TRANSCRIPT_FIELD_BYTES: usize = 255;

pub const LINK_CHALLENGE_VERSION: &str = "mere.webrtc-carrier/link-challenge/v1";

pub const SHARED_LINK_DOMAIN: &str = "mere.webrtc-carrier/shared-link/v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkChallenge {
    protocol: Vec<u8>,
    channel_label: Vec<u8>,
    invite: InviteId,
    client_nonce: [u8; NONCE_BYTES],
    server_nonce: [u8; NONCE_BYTES],
    client_fingerprint: DtlsFingerprint,
    server_fingerprint: DtlsFingerprint,
}

impl LinkChallenge {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        protocol: impl Into<Vec<u8>>,
        channel_label: impl Into<Vec<u8>>,
        invite: InviteId,
        client_nonce: [u8; NONCE_BYTES],
        server_nonce: [u8; NONCE_BYTES],
        client_fingerprint: DtlsFingerprint,
        server_fingerprint: DtlsFingerprint,
    ) -> Result<Self, ChallengeError> {
        let protocol = protocol.into();
        let channel_label = channel_label.into();
        check_field("protocol", &protocol)?;
        check_field("channel_label", &channel_label)?;
        check_role(FingerprintRole::Client, client_fingerprint)?;
        check_role(FingerprintRole::Server, server_fingerprint)?;
        Ok(Self {
            protocol,
            channel_label,
            invite,
            client_nonce,
            server_nonce,
            client_fingerprint,
            server_fingerprint,
        })
    }

    pub fn protocol(&self) -> &[u8] {
        &self.protocol
    }

    pub fn channel_label(&self) -> &[u8] {
        &self.channel_label
    }

    pub const fn invite(&self) -> InviteId {
        self.invite
    }

    pub const fn client_nonce(&self) -> &[u8; NONCE_BYTES] {
        &self.client_nonce
    }

    pub const fn server_nonce(&self) -> &[u8; NONCE_BYTES] {
        &self.server_nonce
    }

    pub const fn client_fingerprint(&self) -> &DtlsFingerprint {
        &self.client_fingerprint
    }

    pub const fn server_fingerprint(&self) -> &DtlsFingerprint {
        &self.server_fingerprint
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        push_field(&mut out, LINK_CHALLENGE_VERSION.as_bytes());
        push_field(&mut out, &self.protocol);
        push_field(&mut out, &self.channel_label);
        push_field(&mut out, self.invite.as_bytes());
        push_field(&mut out, &self.client_nonce);
        push_field(&mut out, &self.server_nonce);
        push_field(&mut out, &self.client_fingerprint.canonical_bytes());
        push_field(&mut out, &self.server_fingerprint.canonical_bytes());
        out
    }

    pub fn shared_link(&self) -> [u8; SHARED_LINK_BYTES] {
        let transcript = self.encode();
        let mut hasher = Hasher::new();
        hasher.update(SHARED_LINK_DOMAIN.as_bytes());
        hasher.update(&(transcript.len() as u64).to_le_bytes());
        hasher.update(&transcript);
        let mut link = [0u8; SHARED_LINK_BYTES];
        link.copy_from_slice(&hasher.finalize().as_bytes()[..SHARED_LINK_BYTES]);
        link
    }
}

fn check_field(name: &'static str, value: &[u8]) -> Result<(), ChallengeError> {
    if value.is_empty() {
        return Err(ChallengeError::FieldEmpty { field: name });
    }
    if value.len() > MAX_TRANSCRIPT_FIELD_BYTES {
        return Err(ChallengeError::FieldTooLong {
            field: name,
            len: value.len(),
            max: MAX_TRANSCRIPT_FIELD_BYTES,
        });
    }
    Ok(())
}

fn check_role(
    expected: FingerprintRole,
    fingerprint: DtlsFingerprint,
) -> Result<(), ChallengeError> {
    if fingerprint.role() != expected {
        return Err(ChallengeError::RoleMismatch {
            expected: expected.name(),
            got: fingerprint.role().name(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::DTLS_FINGERPRINT_BYTES;

    fn challenge() -> LinkChallenge {
        LinkChallenge::new(
            b"mere/graphshell/v1".to_vec(),
            b"mere-graphshell".to_vec(),
            InviteId::from_bytes([9; 16]),
            [0x11; NONCE_BYTES],
            [0x22; NONCE_BYTES],
            DtlsFingerprint::new(FingerprintRole::Client, [0xaa; DTLS_FINGERPRINT_BYTES]),
            DtlsFingerprint::new(FingerprintRole::Server, [0xbb; DTLS_FINGERPRINT_BYTES]),
        )
        .expect("valid")
    }

    #[test]
    fn the_encoding_is_a_run_of_length_prefixed_fields() {
        let encoded = challenge().encode();
        let expected = 8 * 8
            + LINK_CHALLENGE_VERSION.len()
            + b"mere/graphshell/v1".len()
            + b"mere-graphshell".len()
            + 16
            + NONCE_BYTES * 2
            + 33 * 2;
        assert_eq!(encoded.len(), expected);
        assert_eq!(
            &encoded[..8],
            &(LINK_CHALLENGE_VERSION.len() as u64).to_le_bytes()
        );
    }

    #[test]
    fn derivation_is_deterministic() {
        assert_eq!(challenge().shared_link(), challenge().shared_link());
    }

    #[test]
    fn a_fingerprint_in_the_wrong_slot_is_refused() {
        let swapped = LinkChallenge::new(
            b"mere/graphshell/v1".to_vec(),
            b"mere-graphshell".to_vec(),
            InviteId::from_bytes([9; 16]),
            [0x11; NONCE_BYTES],
            [0x22; NONCE_BYTES],
            DtlsFingerprint::new(FingerprintRole::Server, [0xaa; DTLS_FINGERPRINT_BYTES]),
            DtlsFingerprint::new(FingerprintRole::Server, [0xbb; DTLS_FINGERPRINT_BYTES]),
        );
        assert_eq!(
            swapped,
            Err(ChallengeError::RoleMismatch {
                expected: "client",
                got: "server"
            })
        );
    }

    #[test]
    fn empty_and_oversize_fields_are_refused() {
        let empty = LinkChallenge::new(
            Vec::new(),
            b"mere-graphshell".to_vec(),
            InviteId::from_bytes([9; 16]),
            [0x11; NONCE_BYTES],
            [0x22; NONCE_BYTES],
            DtlsFingerprint::new(FingerprintRole::Client, [0xaa; DTLS_FINGERPRINT_BYTES]),
            DtlsFingerprint::new(FingerprintRole::Server, [0xbb; DTLS_FINGERPRINT_BYTES]),
        );
        assert_eq!(empty, Err(ChallengeError::FieldEmpty { field: "protocol" }));

        let long = LinkChallenge::new(
            b"mere/graphshell/v1".to_vec(),
            vec![b'x'; MAX_TRANSCRIPT_FIELD_BYTES + 1],
            InviteId::from_bytes([9; 16]),
            [0x11; NONCE_BYTES],
            [0x22; NONCE_BYTES],
            DtlsFingerprint::new(FingerprintRole::Client, [0xaa; DTLS_FINGERPRINT_BYTES]),
            DtlsFingerprint::new(FingerprintRole::Server, [0xbb; DTLS_FINGERPRINT_BYTES]),
        );
        assert_eq!(
            long,
            Err(ChallengeError::FieldTooLong {
                field: "channel_label",
                len: MAX_TRANSCRIPT_FIELD_BYTES + 1,
                max: MAX_TRANSCRIPT_FIELD_BYTES,
            })
        );
    }
}
