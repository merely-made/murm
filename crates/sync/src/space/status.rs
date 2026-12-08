// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! A joined space's sync activity, for a real (non-placebo) indicator.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A snapshot of a space's sync activity. Counters accumulate over the
/// space's life.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncStatus {
    /// At least one session is catching up.
    pub syncing: bool,
    /// Catch-ups that finished: a session that reached live mode.
    pub sync_rounds: u64,
    /// Operations received that the `accept` closure counted.
    pub ops_received: u64,
    /// Unix-epoch milliseconds of the most recent sync activity, or `None` if
    /// nothing has happened yet.
    pub last_activity_ms: Option<u64>,
    /// Sessions this end refused at a gated space's door, or cut there for
    /// sending nothing in time.
    pub refused_at_door: u64,
    /// Live sessions closed because the gate no longer admits the peer.
    pub closed_by_rejudge: u64,
}

/// The result of a manual [`JoinedSpace::resync`](crate::JoinedSpace::resync)
/// checkpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncRound {
    /// New operations that landed during the checkpoint window. `0` means
    /// already up to date.
    pub items_received: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The counters a lane writes, and how many sessions are catching up.
#[derive(Clone, Default)]
pub(crate) struct StatusCell {
    status: Arc<Mutex<SyncStatus>>,
    catching_up: Arc<Mutex<u64>>,
}

impl StatusCell {
    fn with<T>(&self, f: impl FnOnce(&mut SyncStatus) -> T) -> T {
        f(&mut self.status.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn handle(&self) -> Arc<Mutex<SyncStatus>> {
        Arc::clone(&self.status)
    }

    pub(crate) fn snapshot(&self) -> SyncStatus {
        self.with(|s| s.clone())
    }

    pub(crate) fn ops_received(&self) -> u64 {
        self.with(|s| s.ops_received)
    }

    pub(crate) fn accepted(&self) {
        self.with(|s| {
            s.ops_received += 1;
            s.last_activity_ms = Some(now_ms());
        });
    }

    pub(crate) fn refused_at_door(&self) {
        self.with(|s| s.refused_at_door += 1);
    }

    pub(crate) fn closed_by_rejudge(&self, sessions: u64) {
        self.with(|s| s.closed_by_rejudge += sessions);
    }

    /// A session began catching up. The guard counts it until it goes live
    /// or ends.
    pub(crate) fn catching_up(&self) -> CatchUp {
        self.shift(1);
        CatchUp {
            cell: self.clone(),
            done: false,
        }
    }

    fn shift(&self, by: i64) {
        let mut count = self
            .catching_up
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *count = count.saturating_add_signed(by);
        let syncing = *count > 0;
        self.with(|s| {
            s.syncing = syncing;
            s.last_activity_ms = Some(now_ms());
        });
    }

    /// Watch until arrivals go quiet and report what landed.
    ///
    /// Sessions sync continuously, so this forces nothing: it watches for up
    /// to three seconds and stops after 300 ms with nothing new.
    pub(crate) async fn settle(&self) -> SyncRound {
        let start = self.ops_received();
        let mut last = start;
        let mut quiet = 0u8;
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let now = self.ops_received();
            if now == last {
                quiet += 1;
                if quiet >= 3 {
                    break;
                }
            } else {
                last = now;
                quiet = 0;
            }
        }
        SyncRound {
            items_received: last.saturating_sub(start),
        }
    }
}

/// One session's catch-up, counted until it goes live or ends.
pub(crate) struct CatchUp {
    cell: StatusCell,
    done: bool,
}

impl CatchUp {
    /// The session went live: one more finished round.
    pub(crate) fn live(&mut self) {
        if !self.done {
            self.done = true;
            self.cell.with(|s| s.sync_rounds += 1);
            self.cell.shift(-1);
        }
    }
}

impl Drop for CatchUp {
    fn drop(&mut self) {
        if !self.done {
            self.cell.shift(-1);
        }
    }
}
