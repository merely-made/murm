use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use muniment::Backend;

use crate::node::{Agreements, HolderError, HolderNode, Retention, lock, record_key};

pub(crate) const LISTED: u8 = 1;
pub(crate) const BROUGHT: u8 = 2;

/// What the owner's own devices may leave here without each log being listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allowance {
    pub max_logs: usize,
    pub max_total_bytes: u64,
    pub each: Retention,
}

#[derive(Clone)]
pub(crate) struct Brought {
    pub(crate) allowance: Allowance,
    pub(crate) logs: Arc<Mutex<BTreeSet<[u8; 32]>>>,
    pub(crate) turn: Arc<tokio::sync::Mutex<()>>,
}

impl Brought {
    pub(crate) fn new(allowance: Allowance) -> Self {
        Self {
            allowance,
            logs: Arc::default(),
            turn: Arc::default(),
        }
    }

    pub(crate) fn logs(&self) -> MutexGuard<'_, BTreeSet<[u8; 32]>> {
        self.logs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes on a log an own device is bringing. False when there is no room.
    pub(crate) fn admit(&self, agreements: &Agreements, log: [u8; 32], max_logs: usize) -> bool {
        let mut logs = self.logs();
        let mut agreements = lock(agreements);
        if logs.len() >= self.allowance.max_logs || agreements.len() >= max_logs {
            return false;
        }
        agreements.insert(log, self.allowance.each);
        logs.insert(log)
    }
}

impl<B: Backend + Clone + Send + Sync + 'static> HolderNode<B> {
    /// Call before [`HolderNode::settle`], so logs brought earlier are kept.
    pub fn allow_own_devices(&mut self, allowance: Allowance) {
        self.brought = Some(Brought::new(allowance));
    }

    pub fn brought_logs(&self) -> Vec<[u8; 32]> {
        self.brought
            .as_ref()
            .map_or_else(Vec::new, |brought| brought.logs().iter().copied().collect())
    }

    /// Lets go of a log an own device brought. False when it is not one.
    pub async fn put_down(&self, log: &[u8; 32]) -> Result<bool, HolderError> {
        let known = (self.brought.as_ref()).is_some_and(|brought| brought.logs().contains(log));
        if !known {
            return Ok(false);
        }
        self.release(log).await;
        self.backend.delete(&record_key(log)).await?;
        Ok(true)
    }
}
