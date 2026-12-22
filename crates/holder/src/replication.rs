use std::collections::BTreeMap;
use std::sync::Arc;

use crate::ack::{Ack, AckError};
use stickleback::edition::EditionChain;

use crate::dial::{Dial, DialError, HolderTarget, ask, deposit, offer};
use transport::content::HeldContent;

pub trait AckSink {
    fn accept(&mut self, ack: &Ack, challenge: &[u8; 32]) -> Result<(), AckError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplicationStatus {
    Unconfigured,
    Pending { awaiting: Vec<[u8; 32]> },
    Replicated,
}

pub struct Replication {
    log: [u8; 32],
    head: [u8; 32],
    seq: u32,
    holders: Vec<[u8; 32]>,
    acks: BTreeMap<[u8; 32], Ack>,
    with_content: bool,
}

impl Replication {
    pub fn new(log: [u8; 32], head: [u8; 32], seq: u32, holders: Vec<[u8; 32]>) -> Self {
        Self {
            log,
            head,
            seq,
            holders,
            acks: BTreeMap::new(),
            with_content: false,
        }
    }

    #[must_use]
    pub fn with_content(mut self) -> Self {
        self.with_content = true;
        self
    }

    pub fn advance(&mut self, head: [u8; 32], seq: u32) {
        self.head = head;
        self.seq = seq;
        self.acks.clear();
    }

    pub fn challenge() -> [u8; 32] {
        let mut challenge = [0u8; 32];
        getrandom::fill(&mut challenge).expect("system randomness");
        challenge
    }

    pub fn status(&self) -> ReplicationStatus {
        if self.holders.is_empty() {
            return ReplicationStatus::Unconfigured;
        }
        let awaiting: Vec<_> = self
            .holders
            .iter()
            .filter(|holder| !self.acks.contains_key(*holder))
            .copied()
            .collect();
        if awaiting.is_empty() {
            ReplicationStatus::Replicated
        } else {
            ReplicationStatus::Pending { awaiting }
        }
    }
}

impl AckSink for Replication {
    fn accept(&mut self, ack: &Ack, challenge: &[u8; 32]) -> Result<(), AckError> {
        if !self.holders.contains(&ack.holder) {
            return Err(AckError::WrongHolder);
        }
        ack.verify(&ack.holder, &self.log, challenge)?;
        if ack.head == self.head && ack.seq == self.seq && (ack.content || !self.with_content) {
            self.acks.insert(ack.holder, ack.clone());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Round {
    pub holder: [u8; 32],
    pub result: Result<(), RoundError>,
}

#[derive(Debug, thiserror::Error)]
pub enum RoundError {
    #[error(transparent)]
    Dial(#[from] DialError),
    #[error(transparent)]
    Ack(#[from] AckError),
}

pub async fn request_acks(
    replication: &mut Replication,
    targets: &[HolderTarget],
    dialers: &[&dyn Dial],
) -> Vec<Round> {
    let mut rounds = Vec::new();
    for target in targets {
        let holder = target.holder.to_bytes();
        if replication.acks.contains_key(&holder) {
            continue;
        }
        let challenge = Replication::challenge();
        let result = match dialers.iter().find(|dialer| dialer.handles(&target.reach)) {
            None => Err(DialError::NoCarrier.into()),
            Some(dialer) => match ask(*dialer, target, replication.log, challenge).await {
                Ok(ack) if ack.holder != holder => Err(AckError::WrongHolder.into()),
                Ok(ack) => replication
                    .accept(&ack, &challenge)
                    .map_err(RoundError::from),
                Err(error) => Err(error.into()),
            },
        };
        rounds.push(Round { holder, result });
    }
    rounds
}

pub async fn push(
    chain: &EditionChain,
    log: [u8; 32],
    targets: &[HolderTarget],
    dialers: &[&dyn Dial],
) -> Vec<Round> {
    let mut rounds = Vec::new();
    for target in targets {
        let result = match dialers.iter().find(|dialer| dialer.handles(&target.reach)) {
            None => Err(DialError::NoCarrier.into()),
            Some(dialer) => offer(*dialer, target, log, chain)
                .await
                .map_err(RoundError::from),
        };
        rounds.push(Round {
            holder: target.holder.to_bytes(),
            result,
        });
    }
    rounds
}

pub async fn push_content(
    content: &Arc<HeldContent>,
    log: [u8; 32],
    targets: &[HolderTarget],
    dialers: &[&dyn Dial],
) -> Vec<Round> {
    let mut rounds = Vec::new();
    for target in targets {
        let result = match dialers.iter().find(|dialer| dialer.handles(&target.reach)) {
            None => Err(DialError::NoCarrier.into()),
            Some(dialer) => deposit(*dialer, target, log, content)
                .await
                .map_err(RoundError::from),
        };
        rounds.push(Round {
            holder: target.holder.to_bytes(),
            result,
        });
    }
    rounds
}
