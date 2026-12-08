// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A space joined with a gate
//! (`dramatis/design_docs/2026-12-04_persona_document_plan.md`, D64 to D67).
//!
//! A gated lane runs the door on the sync session's own stream, after the
//! transport proves the peer and the lane's hooks pass, and before the
//! session claims its slot. The dialler offers first; the acceptor reads,
//! judges, and answers with its own offer only if it admits; the dialler
//! judges the answer. An end that is not admitted claims nothing, starts
//! nothing and displaces nothing. Each read and send is bounded by the
//! gate's [`DoorLimits`].
//!
//! A gated space is named on the wire by [`gated_lane_key`]: BLAKE3 over
//! `murm/sync/gated-lane/v1`, a zero byte, and the ungated key (BLAKE3 of
//! the lane id). The app passes the same lane id either way, and a gated
//! end and an ungated end never find each other's lane.
//!
//! The lane judges its live sessions again after every door it runs, and
//! when the app asks ([`JoinedSpace::rejudge`](crate::JoinedSpace::rejudge)),
//! closing each session whose peer the gate no longer admits (D67).
//!
//! A dialler the door did not admit, short of its own gate's refusal,
//! dials again, waiting twice as long each time up to the gate's
//! [`redial_ceiling`](SpaceGate::redial_ceiling) (D71).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use transport::PeerID;
use transport::directory::{
    Directory, DoorError, DoorLimits, Offered, PersonaError, Taken, Uuid, take_presented,
};

use super::lane_key;

const GATED_DOMAIN: &[u8] = b"murm/sync/gated-lane/v1\0";

/// The longest wait between dials after a door that did not admit, unless
/// the gate says otherwise.
pub const REDIAL_CEILING: Duration = Duration::from_secs(600);

/// The key a gated space is named by on the wire.
pub(crate) fn gated_lane_key(lane: &[u8]) -> [u8; 32] {
    let mut input = GATED_DOMAIN.to_vec();
    input.extend_from_slice(&lane_key(lane));
    *p2panda_core::Hash::digest(&input).as_bytes()
}

/// What a gated lane asks of its gate.
pub trait SpaceGate: Send + Sync + 'static {
    /// What this end offers now. Asked at each session, so changed
    /// documents are presented.
    fn offer(&self) -> Offered;
    /// Judge what `peer`, the key the transport proved, offered.
    ///
    /// # Errors
    /// The [`DoorError`] that keeps the door shut.
    fn judge(&self, peer: PeerID, offered: &Offered) -> Result<(), DoorError>;
    /// Whether `peer`, admitted earlier, still stands.
    fn stands(&self, peer: PeerID) -> bool;
    /// The bounds on one door exchange.
    fn limits(&self) -> DoorLimits {
        DoorLimits::default()
    }
    /// The longest a dialler waits to dial again after a door that did not
    /// admit it. Each such door doubles the wait up to this.
    fn redial_ceiling(&self) -> Duration {
        REDIAL_CEILING
    }
}

/// The wait after one more door that did not admit: doubled, up to the
/// gate's ceiling, never shorter than it was.
pub(crate) fn backed_off(gate: Option<&dyn SpaceGate>, wait: Duration) -> Duration {
    let ceiling = gate.map_or(wait, SpaceGate::redial_ceiling);
    wait.saturating_mul(2).min(ceiling.max(wait))
}

type Rule = Box<dyn Fn(&Uuid, &[u8; 32]) -> bool + Send + Sync>;
type Provider = Box<dyn Fn() -> Offered + Send + Sync>;
type ProofJudge = Box<dyn Fn(PeerID, &[u8]) -> bool + Send + Sync>;

/// How a peer came through the door.
enum Admission {
    /// On documents, listed under this persona.
    Documents(Uuid),
    /// On this proof.
    Proof(Vec<u8>),
}

/// The standard gate: a directory of verified documents and the app's rule
/// of accepted personas, with an optional judge for proofs.
///
/// The rule and the judge are called with the gate's directory or record
/// locked; they must not call back into the gate.
pub struct DocumentGate {
    directory: Mutex<Directory>,
    accepts: Rule,
    offer: Provider,
    proof: Option<ProofJudge>,
    limits: DoorLimits,
    redial_ceiling: Duration,
    admitted: Mutex<HashMap<PeerID, Admission>>,
}

impl std::fmt::Debug for DocumentGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentGate")
            .field("admitted", &lock(&self.admitted).len())
            .field("proofs", &self.proof.is_some())
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DocumentGate {
    /// A gate over `directory`, accepting the personas `accepts` answers
    /// for by id and master key, and offering what `offer` gives. Any proof
    /// is refused until [`with_proof`](Self::with_proof).
    pub fn new(
        directory: Directory,
        accepts: impl Fn(&Uuid, &[u8; 32]) -> bool + Send + Sync + 'static,
        offer: impl Fn() -> Offered + Send + Sync + 'static,
    ) -> Self {
        Self {
            directory: Mutex::new(directory),
            accepts: Box::new(accepts),
            offer: Box::new(offer),
            proof: None,
            limits: DoorLimits::default(),
            redial_ceiling: REDIAL_CEILING,
            admitted: Mutex::new(HashMap::new()),
        }
    }

    /// Judge a proof by the proved peer key and its bytes.
    #[must_use]
    pub fn with_proof(
        mut self,
        judge: impl Fn(PeerID, &[u8]) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.proof = Some(Box::new(judge));
        self
    }

    /// Bound each door exchange by `limits`.
    #[must_use]
    pub fn with_limits(mut self, limits: DoorLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Dial again after a door that did not admit at most this far apart.
    #[must_use]
    pub fn with_redial_ceiling(mut self, ceiling: Duration) -> Self {
        self.redial_ceiling = ceiling;
        self
    }

    /// Take a persona document learned elsewhere. Whether it was newer and
    /// stored. Call the space's `rejudge` after to close what it drops.
    ///
    /// # Errors
    /// The document's refusal; the held one stands.
    pub fn take_persona(&self, text: &str) -> Result<bool, PersonaError> {
        let taken = lock(&self.directory).take_persona(text)?;
        Ok(taken == Taken::Stored)
    }

    /// Take a device document learned elsewhere, as
    /// [`take_persona`](Self::take_persona).
    ///
    /// # Errors
    /// The document's refusal; the held one stands.
    pub fn take_device(&self, text: &str) -> Result<bool, PersonaError> {
        let taken = lock(&self.directory).take_device(text)?;
        Ok(taken == Taken::Stored)
    }

    /// Read the directory as it stands.
    pub fn with_directory<T>(&self, read: impl FnOnce(&Directory) -> T) -> T {
        read(&lock(&self.directory))
    }

    fn listed(&self, persona: &Uuid, peer: PeerID) -> bool {
        let directory = lock(&self.directory);
        directory
            .carrier_of(persona, &peer.to_bytes())
            .is_ok_and(|listed| (self.accepts)(&listed.persona(), listed.master()))
    }
}

impl SpaceGate for DocumentGate {
    fn offer(&self) -> Offered {
        (self.offer)()
    }

    fn judge(&self, peer: PeerID, offered: &Offered) -> Result<(), DoorError> {
        let admission = match offered {
            Offered::Documents(presented) => {
                let mut directory = lock(&self.directory);
                let listed =
                    take_presented(&mut directory, presented, Some(peer), |id, master| {
                        (self.accepts)(id, master)
                    })?;
                Admission::Documents(listed.persona)
            },
            Offered::Proof(bytes) => match &self.proof {
                Some(judge) if judge(peer, bytes) => Admission::Proof(bytes.clone()),
                _ => return Err(DoorError::NotAccepted),
            },
        };
        lock(&self.admitted).insert(peer, admission);
        Ok(())
    }

    fn stands(&self, peer: PeerID) -> bool {
        let persona = match lock(&self.admitted).get(&peer) {
            Some(Admission::Documents(persona)) => *persona,
            Some(Admission::Proof(bytes)) => {
                return self.proof.as_ref().is_some_and(|judge| judge(peer, bytes));
            },
            None => return false,
        };
        let stands = self.listed(&persona, peer);
        if !stands {
            lock(&self.admitted).remove(&peer);
        }
        stands
    }

    fn limits(&self) -> DoorLimits {
        self.limits
    }

    fn redial_ceiling(&self) -> Duration {
        self.redial_ceiling
    }
}

/// How a door ended for this end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoorOutcome {
    /// Admitted both ways.
    Admitted,
    /// This end's gate refused what the peer offered.
    Refused,
    /// This end cut the exchange: nothing in time, or a frame it does not
    /// read or will not take.
    Cut,
    /// The stream closed: the other end refused or went away.
    Lost,
}

impl DoorOutcome {
    /// Whether this end shut the door, for the count of refusals.
    pub(crate) fn shut_here(self) -> bool {
        matches!(self, Self::Refused | Self::Cut)
    }
}

fn outcome(result: Result<(), DoorError>) -> DoorOutcome {
    match result {
        Ok(()) => DoorOutcome::Admitted,
        Err(DoorError::Io(_)) => DoorOutcome::Lost,
        Err(DoorError::TimedOut | DoorError::Malformed | DoorError::TooLarge) => DoorOutcome::Cut,
        Err(DoorError::NotAccepted | DoorError::Invalid(_) | DoorError::Refused(_)) => {
            DoorOutcome::Refused
        },
    }
}

/// The acceptor's door on a session's stream.
pub(crate) async fn accept_door<S>(
    gate: &dyn SpaceGate,
    peer: PeerID,
    stream: &mut S,
) -> DoorOutcome
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (ours, limits) = (gate.offer(), gate.limits());
    let judged =
        transport::directory::accept_at_door(stream, Some(peer), &ours, &limits, |theirs, _| {
            gate.judge(peer, theirs)
        });
    outcome(judged.await)
}

/// The dialler's door on a session's stream.
pub(crate) async fn dial_door<S>(gate: &dyn SpaceGate, peer: PeerID, stream: &mut S) -> DoorOutcome
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (ours, limits) = (gate.offer(), gate.limits());
    let judged = transport::directory::dial_at_door(stream, peer, &ours, &limits, |theirs, _| {
        gate.judge(peer, theirs)
    });
    outcome(judged.await)
}
