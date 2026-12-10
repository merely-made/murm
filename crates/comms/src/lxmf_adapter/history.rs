// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! LXMF history, which belongs to the app.
//!
//! The adapter records each message once, after its send returns or when the
//! carrier yields it, and reads the records back to present conversations. Where
//! and how the records are kept is the app's: [`LxmfHistory`] is the store it hands
//! the adapter, and [`MemoryLxmfHistory`] keeps them in memory.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::carrier::{LxmfCarriage, LxmfDestination, LxmfMessageId};
use crate::adapter::AdapterError;
use crate::model::Direction;

/// What delivery established for one message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LxmfDelivery {
    /// Received here over a link, and proved to its sender.
    Received,
    /// Sent, and its recipient proved the packet or the Resource: LXMF's delivery proof.
    Proved,
    /// Sent over a link, and no proof came back in time.
    Unproved,
}

/// One message in the history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LxmfRecord {
    /// The LXMF message id.
    pub message_id: LxmfMessageId,
    /// The other party's delivery destination: the conversation it belongs to.
    pub correspondent: LxmfDestination,
    /// Whether it was received or sent.
    pub direction: Direction,
    /// The LXMF title.
    pub title: Vec<u8>,
    /// The LXMF content.
    pub content: Vec<u8>,
    /// The sender's LXMF timestamp, seconds since the Unix epoch.
    pub timestamp: f64,
    /// When this host recorded it, milliseconds since the Unix epoch.
    pub recorded_unix_ms: u64,
    /// How it crossed its link.
    pub carriage: LxmfCarriage,
    /// What delivery established.
    pub delivery: LxmfDelivery,
    /// The complete signed LXMF object, so the app keeps the evidence.
    pub packed: Vec<u8>,
}

/// The app's store of LXMF messages, handed to the adapter.
pub trait LxmfHistory: Send + Sync {
    /// Every record, in the order recorded.
    ///
    /// # Errors
    ///
    /// [`AdapterError::Backend`] when the store cannot be read.
    fn records(&self) -> Result<Vec<LxmfRecord>, AdapterError>;

    /// Record one message. `Ok(false)`, changing nothing, when a record with its
    /// message id is already held.
    ///
    /// # Errors
    ///
    /// [`AdapterError::Backend`] when the store cannot be written.
    fn record(&self, record: LxmfRecord) -> Result<bool, AdapterError>;
}

/// An [`LxmfHistory`] kept in memory, for tests and for a host that keeps none.
#[derive(Debug, Default)]
pub struct MemoryLxmfHistory {
    records: Mutex<Vec<LxmfRecord>>,
}

impl MemoryLxmfHistory {
    /// An empty history.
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
