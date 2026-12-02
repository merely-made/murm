// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Hashes a collecting store must keep while their stable tag lands.
//!
//! iroh-blobs' collector lists stable tags, then temp tags. A stable tag that
//! lands, and a temp tag that drops, between those two listings leaves the
//! hash in neither, and the pass sweeps it. Its file store closes that by
//! protecting a hash when a tag is set; its memory store does not.
//!
//! [`Holds`] is fed to every pass through `GcConfig::add_protected`, which
//! runs before the pass lists anything. A hash is held from before its tag
//! is written until after the write returns. Any pass whose callback ran
//! while the hold stood keeps the hash. Any pass whose callback ran after
//! the hold was released started after the tag landed, so its tag listing
//! sees the tag. No pass falls between.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use iroh_blobs::Hash;
use iroh_blobs::store::{GcConfig, ProtectOutcome};

/// Counted holds, shared with the store's collector.
#[derive(Clone, Default)]
pub(super) struct Holds {
    held: Arc<Mutex<HashMap<Hash, usize>>>,
    /// Off only in the control test that shows the hold matters.
    #[cfg(test)]
    pub(super) off: Arc<std::sync::atomic::AtomicBool>,
}

impl Holds {
    /// Hold `hash` until the returned guard drops.
    pub(super) fn hold(&self, hash: Hash) -> Held {
        #[cfg(test)]
        if self.off.load(std::sync::atomic::Ordering::SeqCst) {
            return Held { holds: None, hash };
        }
        if let Ok(mut held) = self.held.lock() {
            *held.entry(hash).or_default() += 1;
        }
        Held {
            holds: Some(self.clone()),
            hash,
        }
    }

    fn protect(&self, live: &mut HashSet<Hash>) {
        if let Ok(held) = self.held.lock() {
            live.extend(held.keys().copied());
        }
    }

    /// A collector config that protects every held hash on each pass.
    pub(super) fn gc_config(&self, interval: std::time::Duration) -> GcConfig {
        let holds = self.clone();
        GcConfig {
            interval,
            add_protected: Some(Arc::new(move |live| {
                holds.protect(live);
                Box::pin(std::future::ready(ProtectOutcome::Continue))
            })),
        }
    }
}

/// One hold; released on drop.
pub(super) struct Held {
    holds: Option<Holds>,
    hash: Hash,
}

impl Drop for Held {
    fn drop(&mut self) {
        let Some(holds) = &self.holds else { return };
        if let Ok(mut held) = holds.held.lock()
            && let Some(count) = held.get_mut(&self.hash)
        {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.hash);
            }
        }
    }
}
