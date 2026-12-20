use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::carrier::{LxmfCarriage, LxmfDestination, LxmfMessageId};
use crate::adapter::AdapterError;
use crate::model::Direction;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LxmfDelivery {
    Received,
    Proved,
    Unproved,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LxmfRecord {
    pub message_id: LxmfMessageId,
    pub correspondent: LxmfDestination,
    pub direction: Direction,
    pub title: Vec<u8>,
    pub content: Vec<u8>,
    pub timestamp: f64,
    pub recorded_unix_ms: u64,
    pub carriage: LxmfCarriage,
    pub delivery: LxmfDelivery,
    pub packed: Vec<u8>,
}

pub trait LxmfHistory: Send + Sync {
    fn records(&self) -> Result<Vec<LxmfRecord>, AdapterError>;

    fn record(&self, record: LxmfRecord) -> Result<bool, AdapterError>;
}

#[derive(Debug, Default)]
pub struct MemoryLxmfHistory {
    records: Mutex<Vec<LxmfRecord>>,
}

impl MemoryLxmfHistory {
    pub fn new() -> Self {
        Self::default()
    }
}

impl LxmfHistory for MemoryLxmfHistory {
    fn records(&self) -> Result<Vec<LxmfRecord>, AdapterError> {
        Ok(self.records.lock().map_err(poisoned)?.clone())
    }

    fn record(&self, record: LxmfRecord) -> Result<bool, AdapterError> {
        let mut records = self.records.lock().map_err(poisoned)?;
        if records
            .iter()
            .any(|held| held.message_id == record.message_id)
        {
            return Ok(false);
        }
        records.push(record);
        Ok(true)
    }
}

fn poisoned<T>(_: T) -> AdapterError {
    AdapterError::Backend("the LXMF history's lock was poisoned".into())
}
