// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The seam between the LXMF adapter and a host's Reticulum stack.
//!
//! [`LxmfCarrier`] speaks whole LXMF messages: the adapter hands it a title and a
//! content to send, and takes from it messages already verified. Nothing here
//! names a type of any Reticulum or LXMF implementation, so a host implements the
//! trait over whatever stack it runs. [`OutriderCarrier`](super::OutriderCarrier)
//! is the one this crate gives, for a host on retinue.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::adapter::AdapterError;

/// An LXMF delivery destination: the 16-byte hash of `lxmf.delivery` under an identity.
pub type LxmfDestination = [u8; 16];

/// An LXMF message id: the SHA-256 of the destination, source and unstamped payload.
pub type LxmfMessageId = [u8; 32];

/// How a message crossed its link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LxmfCarriage {
    /// One link packet, proved by its own proof.
    Packet,
    /// A Resource, proved when the whole of it arrived.
    Resource,
}

/// One message for the carrier to sign, stamp and deliver directly.
#[derive(Clone, Debug, PartialEq)]
pub struct OutgoingLxmf {
    /// The correspondent's delivery destination.
    pub destination: LxmfDestination,
    /// The LXMF title; empty for none.
    pub title: Vec<u8>,
    /// The LXMF content.
    pub content: Vec<u8>,
    /// The LXMF timestamp, seconds since the Unix epoch.
    pub timestamp: f64,
}

/// What became of a send that reached the correspondent's link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentLxmf {
    /// The message id the recipient sees.
    pub message_id: LxmfMessageId,
    /// How the message crossed the link.
    pub carriage: LxmfCarriage,
    /// Whether the recipient proved the packet or the Resource: LXMF's delivery proof.
    /// `false` when the link carried it and no proof came in time. Never a read receipt.
    pub proved: bool,
    /// The complete signed LXMF object as sent.
    pub packed: Vec<u8>,
}

/// One message a carrier received on this identity's delivery destination.
///
/// A carrier yields it only once it was proved to its sender and its signature verified
/// against the identity its source destination derives from.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceivedLxmf {
    /// The message id.
    pub message_id: LxmfMessageId,
    /// The sender's delivery destination.
    pub source: LxmfDestination,
    /// The delivery destination it was sent to.
    pub destination: LxmfDestination,
    /// The LXMF title.
    pub title: Vec<u8>,
    /// The LXMF content.
    pub content: Vec<u8>,
    /// The sender's LXMF timestamp, seconds since the Unix epoch.
    pub timestamp: f64,
    /// How the message crossed the link.
    pub carriage: LxmfCarriage,
    /// The complete signed LXMF object as received.
    pub packed: Vec<u8>,
}

/// A host's LXMF stack, as the adapter uses it. Direct delivery only.
#[async_trait]
pub trait LxmfCarrier: Send + Sync {
    /// This identity's delivery destination.
    fn destination(&self) -> LxmfDestination;

    /// The display name `destination`'s announce carried, when one was heard. This
    /// identity's own name for its own destination.
    fn display_name(&self, _destination: &LxmfDestination) -> Option<String> {
        None
    }

    /// Sign `message`, stamp it if its recipient asks, deliver it over a link, and
    /// return once the recipient proved it or its proof did not come.
    ///
    /// # Errors
    ///
    /// [`AdapterError::Backend`] when the message did not reach a link: the recipient
    /// was not heard announcing, no link came up, or its stamp could not be made.
    async fn send(&self, message: OutgoingLxmf) -> Result<SentLxmf, AdapterError>;

    /// The next message received and verified on this destination.
    ///
    /// # Errors
    ///
    /// [`AdapterError::Backend`] when the carrier has stopped and will yield no more.
    async fn receive(&self) -> Result<ReceivedLxmf, AdapterError>;
}
