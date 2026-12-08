// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Dialing an author and admitting a carrier from a directory of verified
//! persona and device documents
//! (`dramatis/design_docs/2026-12-04_persona_document_plan.md`, D44 to D46).
//!
//! The [`Directory`] is the caller's, fed from its own replication. A
//! lookup here is synchronous and answers owned facts, so no lock on the
//! directory is held across a dial.
//!
//! An author is dialed at its device's carrier key, after the transport has
//! taken the addresses that device published for it
//! ([`Transport::learn_address`]). An accepted session is admitted only when
//! the transport authenticated its peer and exactly one verified document
//! lists that carrier key. A peer never seen before presents its documents
//! at the door ([`accept_at_door`], [`dial_at_door`]).

mod door;
#[cfg(test)]
mod tests;

pub use door::{
    DoorError, DoorLimits, Offered, PersonaError, Presented, accept_at_door, dial_at_door,
    read_offered, send_offered, take_presented,
};

pub use insigne::Uuid;
use insigne::document::Role;
pub use insigne::document::directory::{Directory, Taken};
use insigne::document::directory::{Listed, Unlisted};

use crate::{AcceptedSession, Alpn, OutboundSession, PeerID, Transport, TransportError};

/// An address a device published for one carrier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedAddress {
    /// The carrier's name, as [`Transport::learn_address`] takes it.
    pub carrier: String,
    /// The service's type, the publisher's text.
    pub kind: String,
    /// The address, in the carrier's own text.
    pub endpoint: String,
}

/// A device a directory lists under one label, as owned facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedDevice {
    /// The persona, by its document's id.
    pub persona: Uuid,
    /// The persona's master key.
    pub master: [u8; 32],
    /// The device's tag.
    pub tag: String,
    /// The label the key was found under.
    pub label: String,
    /// The author key under that label, if any.
    pub author: Option<[u8; 32]>,
    /// The carrier key under that label: the peer to dial or admit.
    pub carrier: PeerID,
    /// The addresses published under that label.
    pub addresses: Vec<PublishedAddress>,
}

/// Why no device answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    /// No verified document lists the key.
    #[error("no verified document lists the key")]
    Unlisted,
    /// More than one place lists the key.
    #[error("more than one place lists the key")]
    Contested,
    /// The author's label lists no carrier key, or one that is no peer key.
    #[error("the author's label lists no usable carrier key")]
    NoCarrier,
    /// The transport authenticated no peer for the session.
    #[error("the transport authenticated no peer")]
    Unauthenticated,
}

/// The device that lists `author`, by key alone.
///
/// # Errors
///
/// [`Refused`]: the key is listed nowhere or in more than one place, or
/// its label has no carrier key.
pub fn route(directory: &Directory, author: &[u8; 32]) -> Result<ListedDevice, Refused> {
    device(directory.author(author))
}

/// The device of `persona` that lists `author`.
///
/// # Errors
///
/// As [`route`], within that persona.
pub fn route_of(
    directory: &Directory,
    persona: &Uuid,
    author: &[u8; 32],
) -> Result<ListedDevice, Refused> {
    device(directory.author_of(persona, author))
}

/// Open a session to a routed device: the transport takes the addresses the
/// device published, then connects to its carrier key.
///
/// # Errors
///
/// The transport's own: an address that names another peer, or the connect.
pub async fn dial<T: Transport>(
    transport: &T,
    device: &ListedDevice,
    alpn: Alpn,
) -> Result<OutboundSession<T::Stream>, TransportError> {
    for address in &device.addresses {
        transport
            .learn_address(device.carrier, &address.carrier, &address.endpoint)
            .await?;
    }
    transport.connect_session(device.carrier, alpn).await
}

/// The device whose carrier key the transport authenticated for `session`,
/// by key alone.
///
/// # Errors
///
/// [`Refused`]: no authenticated peer, or its key is listed nowhere or in
/// more than one place.
pub fn admit<S>(
    directory: &Directory,
    session: &AcceptedSession<S>,
) -> Result<ListedDevice, Refused> {
    let peer = session.peer.ok_or(Refused::Unauthenticated)?;
    device(directory.carrier(&peer.to_bytes()))
}

/// As [`admit`], for a session expected from `persona`.
///
/// # Errors
///
/// As [`admit`], within that persona.
pub fn admit_of<S>(
    directory: &Directory,
    persona: &Uuid,
    session: &AcceptedSession<S>,
) -> Result<ListedDevice, Refused> {
    let peer = session.peer.ok_or(Refused::Unauthenticated)?;
    device(directory.carrier_of(persona, &peer.to_bytes()))
}

fn device(listed: Result<Listed<'_>, Unlisted>) -> Result<ListedDevice, Refused> {
    let listed = listed.map_err(|unlisted| match unlisted {
        Unlisted::Absent => Refused::Unlisted,
        Unlisted::Contested => Refused::Contested,
    })?;
    let carrier = listed.key(Role::Carrier);
    let carrier = carrier.and_then(|key| PeerID::from_bytes(key).ok());
    let addresses = listed.services().map(|(carrier, service)| PublishedAddress {
        carrier: carrier.into(),
        kind: service.kind().into(),
        endpoint: service.endpoint().into(),
    });
    Ok(ListedDevice {
        persona: listed.persona(),
        master: *listed.master(),
        tag: listed.tag().into(),
        label: listed.label().into(),
        author: listed.key(Role::Author).copied(),
        carrier: carrier.ok_or(Refused::NoCarrier)?,
        addresses: addresses.collect(),
    })
}
