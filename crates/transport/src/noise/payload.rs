use identity::{Ed25519Keypair, Ed25519PublicKey, Ed25519Signature};

use crate::PeerID;

const STATIC_KEY_DOMAIN: &[u8] = b"noise-libp2p-static-key:";

const KEY_TYPE_ED25519: u64 = 1;

const VARINT: u8 = 0;
const FIXED64: u8 = 1;
const LEN: u8 = 2;
const FIXED32: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofError {
    Malformed,
    BadKey,
    Unproven,
}

impl std::fmt::Display for ProofError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed => write!(f, "handshake payload is malformed"),
            Self::BadKey => write!(f, "handshake payload carries no valid Ed25519 key"),
            Self::Unproven => {
                write!(
                    f,
                    "handshake payload does not sign this session's static key"
                )
            },
        }
    }
}

fn signed_message(static_key: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(STATIC_KEY_DOMAIN.len() + static_key.len());
    message.extend_from_slice(STATIC_KEY_DOMAIN);
    message.extend_from_slice(static_key);
    message
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_bytes(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
    put_varint(out, (field << 3) | u64::from(LEN));
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn encode_public_key(key: &Ed25519PublicKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(36);
    put_varint(&mut out, (1 << 3) | u64::from(VARINT));
    put_varint(&mut out, KEY_TYPE_ED25519);
    put_bytes(&mut out, 2, &key.to_bytes());
    out
}

pub(super) fn encode(identity: &Ed25519Keypair, local_static: &[u8]) -> Vec<u8> {
    let key = encode_public_key(&identity.public_key());
    let signature = identity.sign(&signed_message(local_static)).to_bytes();
    let mut out = Vec::with_capacity(key.len() + signature.len() + 4);
    put_bytes(&mut out, 1, &key);
    put_bytes(&mut out, 2, &signature);
    out
}

enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Result<u64, ProofError> {
        let mut value = 0u64;
        for index in 0..10 {
            let (&byte, rest) = self.bytes.split_first().ok_or(ProofError::Malformed)?;
            self.bytes = rest;
            let bits = u64::from(byte & 0x7f);
            if index == 9 && bits > 1 {
                return Err(ProofError::Malformed);
            }
            value |= bits << (7 * index);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(ProofError::Malformed)
    }

    fn take(&mut self, length: u64) -> Result<&'a [u8], ProofError> {
        let length = usize::try_from(length).map_err(|_| ProofError::Malformed)?;
        if length > self.bytes.len() {
            return Err(ProofError::Malformed);
        }
        let (taken, rest) = self.bytes.split_at(length);
        self.bytes = rest;
        Ok(taken)
    }

    fn field(&mut self) -> Result<Option<(u64, Value<'a>)>, ProofError> {
        if self.bytes.is_empty() {
            return Ok(None);
        }
        let tag = self.varint()?;
        let field = tag >> 3;
        if field == 0 {
            return Err(ProofError::Malformed);
        }
        let value = match (tag & 7) as u8 {
            VARINT => Value::Varint(self.varint()?),
            FIXED64 => {
                self.take(8)?;
                Value::Fixed
            },
            LEN => {
                let length = self.varint()?;
                Value::Bytes(self.take(length)?)
            },
            FIXED32 => {
                self.take(4)?;
                Value::Fixed
            },
            _ => return Err(ProofError::Malformed),
        };
        Ok(Some((field, value)))
    }
}

fn decode_public_key(bytes: &[u8]) -> Result<Ed25519PublicKey, ProofError> {
    let mut reader = Reader { bytes };
    let (mut key_type, mut data) = (None, None);
    while let Some((field, value)) = reader.field()? {
        match (field, value) {
            (1, Value::Varint(value)) => key_type = Some(value),
            (2, Value::Bytes(value)) => data = Some(value),
            (1 | 2, _) => return Err(ProofError::Malformed),
            _ => {},
        }
    }
    if key_type != Some(KEY_TYPE_ED25519) {
        return Err(ProofError::BadKey);
    }
    let data: [u8; 32] = data
        .ok_or(ProofError::BadKey)?
        .try_into()
        .map_err(|_| ProofError::BadKey)?;
    Ed25519PublicKey::from_bytes(&data).map_err(|_| ProofError::BadKey)
}

pub(super) fn verify(payload: &[u8], remote_static: &[u8]) -> Result<PeerID, ProofError> {
    let mut reader = Reader { bytes: payload };
    let (mut key, mut signature) = (None, None);
    while let Some((field, value)) = reader.field()? {
        match (field, value) {
            (1, Value::Bytes(value)) => key = Some(value),
            (2, Value::Bytes(value)) => signature = Some(value),
            (1 | 2, _) => return Err(ProofError::Malformed),
            _ => {},
        }
    }
    let key = decode_public_key(key.ok_or(ProofError::Malformed)?)?;
    let signature: [u8; 64] = signature
        .ok_or(ProofError::Malformed)?
        .try_into()
        .map_err(|_| ProofError::Malformed)?;
    if !key.verify(
        &signed_message(remote_static),
        &Ed25519Signature::from_bytes(&signature),
    ) {
        return Err(ProofError::Unproven);
    }
    Ok(PeerID::from_public_key(key))
}

#[cfg(test)]
mod tests;
