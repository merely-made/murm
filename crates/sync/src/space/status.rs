use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncStatus {
    pub syncing: bool,
    pub sync_rounds: u64,
    pub ops_received: u64,
    pub last_activity_ms: Option<u64>,
    pub refused_at_door: u64,
    pub closed_by_rejudge: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncRound {
    pub items_received: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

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

pub(crate) struct CatchUp {
    cell: StatusCell,
    done: bool,
}

impl CatchUp {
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
