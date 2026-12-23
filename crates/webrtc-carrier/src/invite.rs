use std::fmt;
use std::hash::{Hash, Hasher};


#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReleaseRefV1 {
    pub manifest_blake3: [u8; 32],
    pub publisher_key_id: [u8; 32],
}

impl ReleaseRefV1 {
    pub const ENCODED_BYTES: usize = 64;
}

use crate::challenge::{LinkChallenge, MAX_TRANSCRIPT_FIELD_BYTES};
use crate::codec::{b64url_decode, b64url_encode, ct_eq, hex_digit, push_field, to_hex_lower};
use crate::error::{InviteError, InviteIdError};

pub const INVITE_ID_BYTES: usize = 16;

#[derive(Clone, Copy, Eq)]
pub struct InviteId([u8; INVITE_ID_BYTES]);

impl InviteId {
    pub const fn from_bytes(bytes: [u8; INVITE_ID_BYTES]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; INVITE_ID_BYTES] {
        &self.0
    }

    pub const fn to_bytes(&self) -> [u8; INVITE_ID_BYTES] {
        self.0
    }

    pub fn to_hex(&self) -> String {
        to_hex_lower(&self.0)
    }

    pub fn parse_hex(text: &str) -> Result<Self, InviteIdError> {
        let bytes = text.as_bytes();
        if bytes.len() != INVITE_ID_BYTES * 2 {
            return Err(InviteIdError::Length {
                expected: INVITE_ID_BYTES,
                got: bytes.len(),
            });
        }
        let mut out = [0u8; INVITE_ID_BYTES];
        for (index, pair) in bytes.chunks_exact(2).enumerate() {
            let hi = hex_digit(pair[0]).ok_or(InviteIdError::NotHex)?;
            let lo = hex_digit(pair[1]).ok_or(InviteIdError::NotHex)?;
            out[index] = (hi << 4) | lo;
        }
        Ok(Self(out))
    }
}

impl PartialEq for InviteId {
    fn eq(&self, other: &Self) -> bool {
        ct_eq(&self.0, &other.0)
    }
}

impl Hash for InviteId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl fmt::Debug for InviteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InviteId({})", self.to_hex())
    }
}

impl fmt::Display for InviteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl From<[u8; INVITE_ID_BYTES]> for InviteId {
    fn from(bytes: [u8; INVITE_ID_BYTES]) -> Self {
        Self(bytes)
    }
}

pub const INVITE_V1_VERSION: u16 = 1;

pub const MAX_INVITE_BYTES: usize = 2048;

pub const INVITE_FRAGMENT_PREFIX: &str = "mwi1.";

pub const INVITE_DESCRIPTOR_DOMAIN: &str = "mere.webrtc-carrier/invite-descriptor/v1";

pub const HOST_CHALLENGE_SIGNATURE_DOMAIN: &str = "mere.webrtc-carrier/host-challenge-signature/v1";

pub const REDEMPTION_PROOF_DOMAIN: &str = "mere.webrtc-carrier/redemption-proof/v1";

const MAX_FRAGMENT_BODY_BYTES: usize = (MAX_INVITE_BYTES * 4 + 2) / 3;

pub struct InviteV1 {
    rendezvous: InviteId,
    redemption_seed: [u8; 32],
    expected_host_key: [u8; 32],
    network: [u8; 32],
    profile_id: String,
    profile_revision: u64,
    domain: String,
    path: String,
    action: String,
    expires_at_ms: u64,
    max_uses: u32,
    release: ReleaseRefV1,
}

impl InviteV1 {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rendezvous: InviteId,
        redemption_seed: [u8; 32],
        expected_host_key: [u8; 32],
        network: [u8; 32],
        profile_id: impl Into<String>,
        profile_revision: u64,
        domain: impl Into<String>,
        path: impl Into<String>,
        action: impl Into<String>,
        expires_at_ms: u64,
        max_uses: u32,
        release: ReleaseRefV1,
    ) -> Result<Self, InviteError> {
        let profile_id = profile_id.into();
        let domain = domain.into();
        let path = path.into();
        let action = action.into();
        check_field("profile_id", &profile_id)?;
        check_field("domain", &domain)?;
        check_field("path", &path)?;
        check_field("action", &action)?;

        let invite = Self {
            rendezvous,
            redemption_seed,
            expected_host_key,
            network,
            profile_id,
            profile_revision,
            domain,
            path,
            action,
            expires_at_ms,
            max_uses,
            release,
        };

        let encoded_len = invite.encode().len();
        if encoded_len > MAX_INVITE_BYTES {
            return Err(InviteError::Oversize {
                got: encoded_len,
                max: MAX_INVITE_BYTES,
            });
        }

        Ok(invite)
    }

    pub const fn rendezvous(&self) -> InviteId {
        self.rendezvous
    }

    pub const fn redemption_seed(&self) -> &[u8; 32] {
        &self.redemption_seed
    }

    pub const fn expected_host_key(&self) -> &[u8; 32] {
        &self.expected_host_key
    }

    pub const fn network(&self) -> &[u8; 32] {
        &self.network
    }

    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }

    pub const fn profile_revision(&self) -> u64 {
        self.profile_revision
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn action(&self) -> &str {
        &self.action
    }

    pub const fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }

    pub const fn max_uses(&self) -> u32 {
        self.max_uses
    }

    pub const fn release(&self) -> ReleaseRefV1 {
        self.release
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&INVITE_V1_VERSION.to_le_bytes());
        push_field(&mut out, self.rendezvous.as_bytes());
        push_field(&mut out, &self.redemption_seed);
        push_field(&mut out, &self.expected_host_key);
        push_field(&mut out, &self.network);
        push_field(&mut out, self.profile_id.as_bytes());
        push_field(&mut out, &self.profile_revision.to_le_bytes());
        push_field(&mut out, self.domain.as_bytes());
        push_field(&mut out, self.path.as_bytes());
        push_field(&mut out, self.action.as_bytes());
        push_field(&mut out, &self.expires_at_ms.to_le_bytes());
        push_field(&mut out, &self.max_uses.to_le_bytes());
        push_field(&mut out, &self.release.manifest_blake3);
        push_field(&mut out, &self.release.publisher_key_id);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, InviteError> {
        if bytes.len() > MAX_INVITE_BYTES {
            return Err(InviteError::Oversize {
                got: bytes.len(),
                max: MAX_INVITE_BYTES,
            });
        }

        let mut pos = 0usize;
        let version = read_u16_le(bytes, &mut pos)?;
        if version != INVITE_V1_VERSION {
            return Err(InviteError::BadVersion { got: version });
        }

        let rendezvous =
            InviteId::from_bytes(read_fixed_field::<INVITE_ID_BYTES>(bytes, &mut pos)?);
        let redemption_seed = read_fixed_field::<32>(bytes, &mut pos)?;
        let expected_host_key = read_fixed_field::<32>(bytes, &mut pos)?;
        let network = read_fixed_field::<32>(bytes, &mut pos)?;
        let profile_id = read_string_field(bytes, &mut pos)?;
        let profile_revision = read_u64_field(bytes, &mut pos)?;
        let domain = read_string_field(bytes, &mut pos)?;
        let path = read_string_field(bytes, &mut pos)?;
        let action = read_string_field(bytes, &mut pos)?;
        let expires_at_ms = read_u64_field(bytes, &mut pos)?;
        let max_uses = read_u32_field(bytes, &mut pos)?;
        let manifest_blake3 = read_fixed_field::<32>(bytes, &mut pos)?;
        let publisher_key_id = read_fixed_field::<32>(bytes, &mut pos)?;

        if pos != bytes.len() {
            return Err(InviteError::Malformed);
        }

        Self::new(
            rendezvous,
            redemption_seed,
            expected_host_key,
            network,
            profile_id,
            profile_revision,
            domain,
            path,
            action,
            expires_at_ms,
            max_uses,
            ReleaseRefV1 {
                manifest_blake3,
                publisher_key_id,
            },
        )
    }

    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        push_field(&mut out, INVITE_DESCRIPTOR_DOMAIN.as_bytes());
        push_field(&mut out, &self.encode());
        out
    }

    pub fn to_fragment(&self) -> String {
        format!("{INVITE_FRAGMENT_PREFIX}{}", b64url_encode(&self.encode()))
    }

    pub fn parse_fragment(fragment: &str) -> Result<Self, InviteError> {
        let text = fragment.strip_prefix('#').unwrap_or(fragment);
        let body = text
            .strip_prefix(INVITE_FRAGMENT_PREFIX)
            .ok_or(InviteError::BadFragment)?;

        if body.len() > MAX_FRAGMENT_BODY_BYTES {
            return Err(InviteError::Oversize {
                got: body.len(),
                max: MAX_FRAGMENT_BODY_BYTES,
            });
        }

        let bytes = b64url_decode(body).ok_or(InviteError::BadFragment)?;
        Self::decode(&bytes)
    }
}

impl fmt::Debug for InviteV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InviteV1")
            .field("rendezvous", &self.rendezvous)
            .field("redemption_seed", &"[redacted; 32 bytes]")
            .field("expected_host_key", &self.expected_host_key)
            .field("network", &self.network)
            .field("profile_id", &self.profile_id)
            .field("profile_revision", &self.profile_revision)
            .field("domain", &self.domain)
            .field("path", &self.path)
            .field("action", &self.action)
            .field("expires_at_ms", &self.expires_at_ms)
            .field("max_uses", &self.max_uses)
            .field("release", &self.release)
            .finish()
    }
}

fn check_field(name: &'static str, value: &str) -> Result<(), InviteError> {
    if value.is_empty() {
        return Err(InviteError::FieldEmpty { field: name });
    }
    if value.len() > MAX_TRANSCRIPT_FIELD_BYTES {
        return Err(InviteError::FieldTooLong {
            field: name,
            got: value.len(),
            max: MAX_TRANSCRIPT_FIELD_BYTES,
        });
    }
    Ok(())
}

fn read_u16_le(bytes: &[u8], pos: &mut usize) -> Result<u16, InviteError> {
    let end = pos.checked_add(2).ok_or(InviteError::Malformed)?;
    let slice = bytes.get(*pos..end).ok_or(InviteError::Malformed)?;
    let value = u16::from_le_bytes([slice[0], slice[1]]);
    *pos = end;
    Ok(value)
}

fn read_field<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8], InviteError> {
    let len_end = pos.checked_add(8).ok_or(InviteError::Malformed)?;
    let len_bytes = bytes.get(*pos..len_end).ok_or(InviteError::Malformed)?;
    let mut len_array = [0u8; 8];
    len_array.copy_from_slice(len_bytes);
    let len = usize::try_from(u64::from_le_bytes(len_array)).map_err(|_| InviteError::Malformed)?;
    let field_end = len_end.checked_add(len).ok_or(InviteError::Malformed)?;
    let field = bytes
        .get(len_end..field_end)
        .ok_or(InviteError::Malformed)?;
    *pos = field_end;
    Ok(field)
}

fn read_fixed_field<const N: usize>(bytes: &[u8], pos: &mut usize) -> Result<[u8; N], InviteError> {
    let field = read_field(bytes, pos)?;
    <[u8; N]>::try_from(field).map_err(|_| InviteError::Malformed)
}

fn read_u64_field(bytes: &[u8], pos: &mut usize) -> Result<u64, InviteError> {
    Ok(u64::from_le_bytes(read_fixed_field::<8>(bytes, pos)?))
}

fn read_u32_field(bytes: &[u8], pos: &mut usize) -> Result<u32, InviteError> {
    Ok(u32::from_le_bytes(read_fixed_field::<4>(bytes, pos)?))
}

fn read_string_field(bytes: &[u8], pos: &mut usize) -> Result<String, InviteError> {
    let field = read_field(bytes, pos)?;
    String::from_utf8(field.to_vec()).map_err(|_| InviteError::Malformed)
}

pub fn challenge_signature_bytes(challenge: &LinkChallenge) -> Vec<u8> {
    let mut out = Vec::new();
    push_field(&mut out, HOST_CHALLENGE_SIGNATURE_DOMAIN.as_bytes());
    push_field(&mut out, &challenge.encode());
    out
}

pub fn redemption_signing_bytes(challenge: &LinkChallenge, subject: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::new();
    push_field(&mut out, REDEMPTION_PROOF_DOMAIN.as_bytes());
    push_field(&mut out, &challenge.encode());
    push_field(&mut out, subject);
    out
}

#[cfg(test)]
mod tests;
