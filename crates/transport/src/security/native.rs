// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Native security: evidence a carrier's own handshake produced for one
//! stream, which the gate's native mode checks in place of a second handshake
//! (layer_map, phase Once).
//!
//! Only this crate mints the evidence. [`NativeChannelFacts`] has no public
//! constructor, and [`NativeSecured`] is sealed, so the streams that report
//! it are the carriers' own: [`IrohStream`](crate::IrohStream), from iroh's
//! TLS exporter, and [`MuxStream`](crate::mux::MuxStream), from its
//! connection's verified Noise handshake. Nothing decoded from a peer's bytes
//! and nothing a caller writes can stand in for either.
//!
//! The names resolve outside this crate:
//!
//! ```
//! use transport::security::{NativeChannelFacts, NativeSecured};
//! fn evidence<S: NativeSecured>(stream: &S) -> Option<NativeChannelFacts> {
//!     stream.native_channel_facts().ok()
//! }
//! ```
//!
//! but a caller cannot build the evidence:
//!
//! ```compile_fail
//! use transport::PeerID;
//! use transport::security::NativeChannelFacts;
//! fn forge(peer: PeerID) -> NativeChannelFacts {
//!     NativeChannelFacts {
//!         profile: b"forged",
//!         version: 1,
//!         initiator: peer,
//!         responder: peer,
//!         protocol: transport::Alpn::new("murm/sync/v1"),
//!         binding: [0; 32],
//!         local_is_initiator: true,
//!     }
//! }
//! ```
//!
//! nor claim it for a stream of its own:
//!
//! ```compile_fail
//! use transport::security::{NativeChannelFacts, NativeSecured};
//! use transport::TransportError;
//! struct Plain;
//! impl NativeSecured for Plain {
//!     fn native_channel_facts(&self) -> Result<NativeChannelFacts, TransportError> {
//!         Err(TransportError::Closed)
//!     }
//! }
//! ```

use crate::{Alpn, PeerID, TransportError};

/// Exact iroh TLS exporter profile, scoped to one bidirectional stream.
pub const NATIVE_PROFILE: &[u8] = b"mere/iroh-tls-exporter-bistream";

pub(crate) mod sealed {
    /// Implemented only in this crate, so only its carriers' streams can
    /// report native evidence.
    pub trait Sealed {}
}

/// A carrier stream that carries its own security evidence: the carrier's
/// handshake proved both peers, and the stream can say so without another.
///
/// Sealed: only this crate's carrier streams implement it. A carrier whose
/// streams do not (Reticulum, memory) cannot take the native path.
pub trait NativeSecured: sealed::Sealed {
    /// Derive this stream's evidence from the carrier's own handshake.
    ///
    /// # Errors
    /// The carrier cannot produce it, as when its connection has ended.
    fn native_channel_facts(&self) -> Result<NativeChannelFacts, TransportError>;
}

/// Backend-produced native security evidence. Not constructible from wire claims.
///
/// Participants are ordered by their roles on the stream: the initiator is
/// the end that opened it, on both ends.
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
    /// Remote backend-authenticated identity.
    pub fn peer(&self) -> PeerID {
        if self.local_is_initiator {
            self.responder
        } else {
            self.initiator
        }
    }
    /// The identity that opened the stream.
    pub fn initiator(&self) -> PeerID {
        self.initiator
    }
    /// The identity that accepted the stream.
    pub fn responder(&self) -> PeerID {
        self.responder
    }
    /// Authenticated native protocol.
    pub fn protocol(&self) -> &Alpn {
        &self.protocol
    }
    /// Public digest binding this one stream, the same on both ends.
    pub fn binding(&self) -> &[u8; 32] {
        &self.binding
    }
    /// The exact profile the binding was derived under.
    pub fn profile(&self) -> &'static [u8] {
        self.profile
    }
    /// The version of that profile.
    pub fn version(&self) -> u16 {
        self.version
    }
}

impl std::fmt::Debug for NativeChannelFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeChannelFacts").finish_non_exhaustive()
    }
}
