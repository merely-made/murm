// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! libp2p's `NoiseHandshakePayload`: how a Noise session is bound to a Mere
//! `PeerID`.
//!
//! ## Why a payload is needed at all
//!
//! Noise `XX` authenticates the peer's **X25519 static key** and nothing else.
//! Mere's [`PeerID`] is an **Ed25519** public key. So, as libp2p's Noise spec
//! has it (`libp2p/specs`, `noise/README.md`, "The libp2p Handshake
//! Payload"), handshake messages two and three each carry the sender's
//! identity key and its signature over the UTF-8 string
//! `noise-libp2p-static-key:` followed by the sender's 32-byte Noise static
//! public key. Verifying it against the static key the handshake proved
//! promotes "some X25519 key completed a handshake" into "this `PeerID`,
//! provably".
//!
//! ## The encoding
//!
//! The payload is a protobuf message, written and read here by hand: it has
//! two fields this layer sends, and a decoder that skips every other field.
//!
//! ```text
//! message NoiseHandshakePayload {
//!   optional bytes identity_key = 1;    // a libp2p PublicKey message
//!   optional bytes identity_sig = 2;    // Ed25519 over the line above
//!   optional NoiseExtensions extensions = 4;   // never sent, skipped
//! }
//! message PublicKey {                   // libp2p peer-id spec
//!   required KeyType Type = 1;          // Ed25519 = 1
//!   required bytes Data = 2;            // the 32-byte Ed25519 public key
//! }
//! ```
//!
//! Only Ed25519 identity keys are accepted, since a `PeerID` is one.

use identity::{Ed25519Keypair, Ed25519PublicKey, Ed25519Signature};

use crate::PeerID;

/// What an identity key signs ahead of the Noise static key (libp2p's Noise
/// spec, "The libp2p Handshake Payload").
const STATIC_KEY_DOMAIN: &[u8] = b"noise-libp2p-static-key:";

/// `KeyType.Ed25519` in libp2p's peer-id spec.
const KEY_TYPE_ED25519: u64 = 1;

/// Protobuf wire types (protobuf encoding guide, "Message Structure").
const VARINT: u8 = 0;
const FIXED64: u8 = 1;
const LEN: u8 = 2;
const FIXED32: u8 = 5;

/// Why a peer's handshake payload was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofError {
    /// The payload was not a well-formed `NoiseHandshakePayload`, or lacked
    /// its identity key or signature.
    Malformed,
    /// The identity key was not an Ed25519 key, or not a valid one.
    BadKey,
    /// The signature did not verify against the Noise static key this
    /// handshake proved: someone completed a handshake while claiming an
    /// identity they cannot sign for.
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

/// The message an identity key signs to vouch for a Noise static key.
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

/// The libp2p `PublicKey` message for an Ed25519 key: type, then data, each
/// minimally encoded and in tag order, as the peer-id spec requires.
fn encode_public_key(key: &Ed25519PublicKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(36);
    put_varint(&mut out, (1 << 3) | u64::from(VARINT));
    put_varint(&mut out, KEY_TYPE_ED25519);
    put_bytes(&mut out, 2, &key.to_bytes());
    out
}

/// The payload `identity` sends in its handshake message, vouching for the
/// Noise static public key `local_static`.
pub(super) fn encode(identity: &Ed25519Keypair, local_static: &[u8]) -> Vec<u8> {
    let key = encode_public_key(&identity.public_key());
    let signature = identity.sign(&signed_message(local_static)).to_bytes();
    let mut out = Vec::with_capacity(key.len() + signature.len() + 4);
    put_bytes(&mut out, 1, &key);
    put_bytes(&mut out, 2, &signature);
    out
}

/// One field of a protobuf message.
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

    /// The next field number and value, or `None` at the end of the message.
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
            // Groups (3, 4) are not in these messages; 6 and 7 are unused.
            _ => return Err(ProofError::Malformed),
        };
        Ok(Some((field, value)))
    }
}

/// Read a libp2p `PublicKey` message holding an Ed25519 key.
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

/// Verify a peer's payload against the Noise static key its handshake proved,
/// returning the `PeerID` it proves.
///
/// Fields other than the identity key and signature, the spec's extensions
/// among them, are skipped unread: this layer sends none and acts on none.
/// As protobuf has it, a repeated field's last value is the one read.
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
