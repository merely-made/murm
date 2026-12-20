use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use transport::PeerID;
use transport::directory::{
    Directory, DoorError, DoorLimits, Offered, PersonaError, Taken, Uuid, take_presented,
};

use super::lane_key;

const GATED_DOMAIN: &[u8] = b"murm/sync/gated-lane/v1\0";

pub const REDIAL_CEILING: Duration = Duration::from_secs(600);

pub(crate) fn gated_lane_key(lane: &[u8]) -> [u8; 32] {
    let mut input = GATED_DOMAIN.to_vec();
    input.extend_from_slice(&lane_key(lane));
    *p2panda_core::Hash::digest(&input).as_bytes()
}

pub trait SpaceGate: Send + Sync + 'static {
    fn offer(&self) -> Offered;
    fn judge(&self, peer: PeerID, offered: &Offered) -> Result<(), DoorError>;
    fn stands(&self, peer: PeerID) -> bool;
    fn limits(&self) -> DoorLimits {
        DoorLimits::default()
    }
    fn redial_ceiling(&self) -> Duration {
        REDIAL_CEILING
    }
}

pub(crate) fn backed_off(gate: Option<&dyn SpaceGate>, wait: Duration) -> Duration {
    let ceiling = gate.map_or(wait, SpaceGate::redial_ceiling);
    wait.saturating_mul(2).min(ceiling.max(wait))
}

type Rule = Box<dyn Fn(&Uuid, &[u8; 32]) -> bool + Send + Sync>;
type Provider = Box<dyn Fn() -> Offered + Send + Sync>;
type ProofJudge = Box<dyn Fn(PeerID, &[u8]) -> bool + Send + Sync>;

enum Admission {
    Documents(Uuid),
    Proof(Vec<u8>),
}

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

    #[must_use]
    pub fn with_proof(
        mut self,
        judge: impl Fn(PeerID, &[u8]) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.proof = Some(Box::new(judge));
        self
    }

    #[must_use]
    pub fn with_limits(mut self, limits: DoorLimits) -> Self {
        self.limits = limits;
        self
    }

    #[must_use]
    pub fn with_redial_ceiling(mut self, ceiling: Duration) -> Self {
        self.redial_ceiling = ceiling;
        self
    }

    pub fn take_persona(&self, text: &str) -> Result<bool, PersonaError> {
        let taken = lock(&self.directory).take_persona(text)?;
        Ok(taken == Taken::Stored)
    }

    pub fn take_device(&self, text: &str) -> Result<bool, PersonaError> {
        let taken = lock(&self.directory).take_device(text)?;
        Ok(taken == Taken::Stored)
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoorOutcome {
    Admitted,
    Refused,
    Cut,
    Lost,
}

impl DoorOutcome {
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
