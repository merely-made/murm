// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A mux stream's native evidence: its connection's Noise handshake, bound
//! to the one stream (layer_map, phase Once).
//!
//! The facts name the stream's opener as initiator, on both ends: a session's
//! carrier binding names the session's dialler, and Notochord's secure
//! initiator must agree with it. yamux gives the connection's dialler, who
//! ran the Noise handshake as initiator, the odd stream ids, so either end
//! reads who opened a stream from its id.
//!
//! The binding is SHA-256 over [`MUX_STREAM_PROFILE`] and its version, the
//! connection's handshake hash, the stream id and the stream's protocol, so
//! a binding for one stream holds on no other stream, connection or
//! protocol. yamux would let an opener reuse the id of a stream both ends
//! have closed; the connection refuses that itself (`ids`), so no two
//! streams of a connection share a binding.

use sha2::{Digest, Sha256};

use super::MuxStream;
use crate::TransportError;
use crate::security::{NativeChannelFacts, NativeSecured, sealed};

/// The profile of a mux stream's native binding: libp2p's Noise profile
/// ([`NOISE_PROFILE`](crate::noise::NOISE_PROFILE)), then yamux, bound per
/// stream.
pub const MUX_STREAM_PROFILE: &[u8] =
    b"mere/noise-libp2p-xx-25519-chachapoly-sha256-ed25519/yamux-stream";
/// The version of [`MUX_STREAM_PROFILE`]'s binding.
pub const MUX_STREAM_PROFILE_VERSION: u16 = 1;

/// The binding for stream `id` declaring `protocol` on the connection whose
/// handshake hash is `hash`.
fn binding(hash: &[u8; 32], id: u32, protocol: &[u8]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update((MUX_STREAM_PROFILE.len() as u16).to_be_bytes());
    digest.update(MUX_STREAM_PROFILE);
    digest.update(MUX_STREAM_PROFILE_VERSION.to_be_bytes());
    digest.update(hash);
    digest.update(id.to_be_bytes());
    // A declared protocol is at most 512 bytes (`MAX_PROTOCOL_BYTES`).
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
