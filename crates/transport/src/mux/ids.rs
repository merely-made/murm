// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The stream ids a peer has opened on one connection, so it opens none twice
//! (layer_map, phase Once).
//!
//! A mux stream's native binding names its yamux id, and yamux 0.14 refuses
//! a new stream only while one under the same id is open. Without this, a
//! peer could open a stream under the id of one both ends have closed and
//! present the same signed hello on it.
//!
//! An honest peer never reuses an id, but its ids can arrive out of order:
//! yamux assigns one at open and sends it with the stream's first frame, and
//! frames from different streams leave in whatever order the connection takes
//! them. So the accepting side keeps the next id above every one seen and the
//! lower ids not yet seen, as ranges. A stream under a fresh id or an unseen
//! one is taken; any other is refused. The unseen ids kept are capped: past
//! [`UNSEEN`], the smallest are forgotten and count as used.

use std::collections::BTreeMap;

/// The most unseen ids a connection keeps below the highest seen. An honest
/// Murm peer has at most three quarters of its stream limit open at once,
/// 384 at most, so its ids run at most that far out of order; the rest is
/// margin for opens it gave up before their first write, whose ids never
/// arrive.
pub(super) const UNSEEN: u64 = 1024;

/// Which of a peer's stream ids are still fresh on one connection.
pub(super) struct InboundIds {
    /// The lowest id of the peer's parity above every id seen.
    next: u64,
    /// Ids of that parity below `next` not yet seen, as ranges `start..=end`
    /// keyed by `start`.
    unseen: BTreeMap<u32, u32>,
    /// How many ids the ranges hold.
    held: u64,
    cap: u64,
}

impl InboundIds {
    /// For a peer whose first stream id is `first`: 1 for the dialler's
    /// streams, 2 for the acceptor's.
    pub(super) fn new(first: u32, cap: u64) -> Self {
        Self {
            next: u64::from(first),
            unseen: BTreeMap::new(),
            held: 0,
            cap,
        }
    }

    /// Whether the peer may open a stream under `id`; if so, `id` is used.
    pub(super) fn take(&mut self, id: u32) -> bool {
        let wide = u64::from(id);
        if wide >= self.next {
            if !(wide - self.next).is_multiple_of(2) {
                return false;
            }
            if wide > self.next {
                // `next` < `id`, so both fit in 32 bits and `id` is at least 2.
                self.unseen.insert(self.next as u32, id - 2);
                self.held += (wide - self.next) / 2;
                self.forget_oldest();
            }
            self.next = wide + 2;
            return true;
        }
        let Some((&start, &end)) = self.unseen.range(..=id).next_back() else {
            return false;
        };
        if id > end || !(id - start).is_multiple_of(2) {
            return false;
        }
        self.unseen.remove(&start);
        if start < id {
            self.unseen.insert(start, id - 2);
        }
        if id < end {
            self.unseen.insert(id + 2, end);
        }
        self.held -= 1;
        true
    }

    /// Forget the smallest unseen ids until no more than the cap are held.
    fn forget_oldest(&mut self) {
        while self.held > self.cap {
            let Some((start, end)) = self.unseen.pop_first() else {
                return;
            };
            let count = u64::from(end - start) / 2 + 1;
            let excess = self.held - self.cap;
            if count > excess {
                // `excess` < `count` ids lie in the range, so this stays in it.
                self.unseen.insert(start + 2 * excess as u32, end);
                self.held -= excess;
            } else {
                self.held -= count;
            }
        }
    }

    /// How many unseen ids are held.
    #[cfg(test)]
    fn held(&self) -> u64 {
        self.held
    }
}

#[cfg(test)]
mod tests;
