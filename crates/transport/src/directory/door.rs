// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Presenting documents at the door
//! (`dramatis/design_docs/2026-12-04_persona_document_plan.md`, D51).
//!
//! Before a new session is admitted, each end sends its signed persona
//! document and its own device document. The dialler sends first; the
//! acceptor reads, judges, and answers with its own only once it has
//! admitted. What arrives is taken into the caller's [`Directory`] and the
//! session's carrier key is then looked up within the presented persona.
//! The documents verify on their own, so a peer never seen before is
//! admitted on them; which personas are accepted is the caller's.

use std::time::Duration;

use insigne::document::PersonaError;
use insigne::document::persona::PersonaDocument;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{Directory, ListedDevice, Refused, Uuid, device};
use crate::{AcceptedSession, OutboundSession, PeerID};

const FRAME_VERSION: u8 = 1;

/// What one end presents: both as the text that was signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presented {
    /// The persona's document.
    pub persona: String,
    /// This machine's device document under it.
    pub device: String,
}

/// The bounds on what an end not yet admitted may make this one do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorLimits {
    /// The most bytes one presented document may be.
    pub max_document: usize,
    /// How long one send or one read may take.
    pub wait: Duration,
}

impl Default for DoorLimits {
    fn default() -> Self {
        Self {
            max_document: 64 * 1024,
            wait: Duration::from_secs(10),
        }
    }
}

/// Why the door stayed shut.
#[derive(Debug, thiserror::Error)]
pub enum DoorError {
    /// The other end did not send or take a frame within the wait.
    #[error("the other end did not present in time")]
    TimedOut,
    /// The stream failed or closed, as it does when the other end refuses.
    #[error("the door exchange failed: {0}")]
    Io(#[from] std::io::Error),
    /// A frame of another version, or text that is not UTF-8.
    #[error("the presented frame is not one this build reads")]
    Malformed,
    /// A presented document is over [`DoorLimits::max_document`].
    #[error("a presented document is over the limit")]
    TooLarge,
    /// The caller does not accept the presented persona.
    #[error("the presented persona is not accepted")]
    NotAccepted,
    /// A presented document does not verify, or not under the one held.
    #[error("a presented document does not verify: {0}")]
    Invalid(PersonaError),
    /// The documents stand and do not answer for the session's carrier.
    #[error(transparent)]
    Refused(#[from] Refused),
}

async fn within<T>(
    wait: Duration,
    work: impl Future<Output = std::io::Result<T>>,
) -> Result<T, DoorError> {
    match tokio::time::timeout(wait, work).await {
        Ok(done) => Ok(done?),
        Err(_) => Err(DoorError::TimedOut),
    }
}

/// Send what this end presents.
///
/// # Errors
///
/// [`DoorError::TooLarge`] for a document over the limit, or the stream's.
pub async fn send_presented<S: AsyncWrite + Unpin>(
    stream: &mut S,
    ours: &Presented,
    limits: &DoorLimits,
) -> Result<(), DoorError> {
    let mut frame = vec![FRAME_VERSION];
    for text in [&ours.persona, &ours.device] {
        let length = u32::try_from(text.len()).map_err(|_| DoorError::TooLarge)?;
        if text.len() > limits.max_document {
            return Err(DoorError::TooLarge);
        }
        frame.extend_from_slice(&length.to_be_bytes());
        frame.extend_from_slice(text.as_bytes());
    }
    within(limits.wait, async {
        stream.write_all(&frame).await?;
        stream.flush().await
    })
    .await
}

/// Read what the other end presents. Nothing read is trusted yet.
///
/// # Errors
///
/// [`DoorError`]: no frame in time, another version, a document over the
/// limit or not UTF-8, or the stream's.
pub async fn read_presented<S: AsyncRead + Unpin>(
    stream: &mut S,
    limits: &DoorLimits,
) -> Result<Presented, DoorError> {
    let read = async {
        if stream.read_u8().await? != FRAME_VERSION {
            return Ok(Err(DoorError::Malformed));
        }
        let mut texts = Vec::with_capacity(2);
        for _ in 0..2 {
            let length = stream.read_u32().await? as usize;
            if length > limits.max_document {
                return Ok(Err(DoorError::TooLarge));
            }
            let mut bytes = vec![0; length];
            stream.read_exact(&mut bytes).await?;
            match String::from_utf8(bytes) {
                Ok(text) => texts.push(text),
                Err(_) => return Ok(Err(DoorError::Malformed)),
            }
        }
        let device = texts.pop().unwrap_or_default();
        let persona = texts.pop().unwrap_or_default();
        Ok(Ok(Presented { persona, device }))
    };
    within(limits.wait, read).await?
}

/// Take what a peer presented and answer the device its `carrier` key is
/// listed as within the presented persona. `accepts` is asked, by the
/// persona's id and master key, before anything is kept; a refused persona
/// leaves the directory as it was.
///
/// # Errors
///
/// [`DoorError::Invalid`], [`DoorError::NotAccepted`], or
/// [`DoorError::Refused`] when the documents stand and list no such carrier.
pub fn take_presented(
    directory: &mut Directory,
    presented: &Presented,
    carrier: Option<PeerID>,
    accepts: impl FnOnce(&Uuid, &[u8; 32]) -> bool,
) -> Result<ListedDevice, DoorError> {
    let carrier = carrier.ok_or(Refused::Unauthenticated)?;
    let read = PersonaDocument::parse_signed(&presented.persona).map_err(DoorError::Invalid)?;
    let master = *read.document().controller();
    let persona = insigne::persona_uuid(&master);
    if !accepts(&persona, &master) {
        return Err(DoorError::NotAccepted);
    }
    directory
        .take_persona(&presented.persona)
        .map_err(DoorError::Invalid)?;
    directory
        .take_device(&presented.device)
        .map_err(DoorError::Invalid)?;
    Ok(device(directory.carrier_of(&persona, &carrier.to_bytes()))?)
}

/// The acceptor's door: read what the dialler presents, let `admit` judge it
/// for the peer the transport authenticated, and answer with `ours` only
/// when it admits. `admit` is where the caller's directory is held, for
/// [`take_presented`]; it is not held across a read or a send.
///
/// # Errors
///
/// [`DoorError`]; the caller closes a session it does not admit.
pub async fn accept_at_door<S, F>(
    session: &mut AcceptedSession<S>,
    ours: &Presented,
    limits: &DoorLimits,
    admit: F,
) -> Result<ListedDevice, DoorError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&Presented, Option<PeerID>) -> Result<ListedDevice, DoorError>,
{
    let theirs = read_presented(&mut session.stream, limits).await?;
    let admitted = admit(&theirs, session.peer)?;
    send_presented(&mut session.stream, ours, limits).await?;
    Ok(admitted)
}

/// The dialler's door: present `ours`, read the acceptor's answer, and let
/// `admit` judge it for `carrier`, the peer that was dialed.
///
/// # Errors
///
/// [`DoorError`]; a closed stream is the acceptor's refusal.
pub async fn dial_at_door<S, F>(
    session: &mut OutboundSession<S>,
    carrier: PeerID,
    ours: &Presented,
    limits: &DoorLimits,
    admit: F,
) -> Result<ListedDevice, DoorError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&Presented, Option<PeerID>) -> Result<ListedDevice, DoorError>,
{
    send_presented(&mut session.stream, ours, limits).await?;
    let theirs = read_presented(&mut session.stream, limits).await?;
    admit(&theirs, Some(carrier))
}
