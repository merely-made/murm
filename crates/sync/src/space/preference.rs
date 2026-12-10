// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Which carrier a host of several dials a peer on (layer_map, phase Legs).
//!
//! The order reads what each carrier reports of itself
//! ([`Transport::carrier_context`](transport::Transport::carrier_context)),
//! never which carrier it is. A carrier that knows it holds no route to the
//! peer goes last. Carriers the order ties keep the order the owner gave
//! them.

use transport::{IngressContext, RateClass};

/// Which of its carriers a space host dials a peer on first, read from the
/// facts each carrier reports: whether it is metered and how fast it is.
///
/// A dial tries the carriers in this order and runs on the first that
/// answers. A session, once running, stays on its carrier until it ends.
/// When both ends dial each other, the session the smaller peer id dialled
/// is kept, on the carrier its dialler's preference chose.
///
/// An unknown fact sorts between the known ones: an unknown `metered` after
/// unmetered and before metered, an unknown rate after broadband and before
/// constrained.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CarrierPreference {
    /// Unmetered before metered, then faster before slower. The default: a
    /// space syncs in the background, unasked, so it spends nothing that
    /// costs the owner money or quota while a carrier that costs nothing
    /// can carry it.
    #[default]
    UnmeteredFirst,
    /// Faster before slower, then unmetered before metered.
    FastestFirst,
}

/// Lower is cheaper: unmetered, unknown, metered.
fn cost(context: &IngressContext) -> u8 {
    match context.metered {
        Some(false) => 0,
        None => 1,
        Some(true) => 2,
    }
}

/// Lower is faster: broadband, unknown, constrained, narrowband.
fn slowness(context: &IngressContext) -> u8 {
    match context.rate {
        Some(RateClass::Broadband) => 0,
        None => 1,
        Some(RateClass::Constrained) => 2,
        Some(RateClass::Narrowband) => 3,
    }
}

impl CarrierPreference {
    fn rank(self, context: &IngressContext) -> (u8, u8) {
        match self {
            Self::UnmeteredFirst => (cost(context), slowness(context)),
            Self::FastestFirst => (slowness(context), cost(context)),
        }
    }

    /// The order to try carriers in, as indexes into `carriers`: for each,
    /// whether it holds a route to the peer and what it reports of itself.
    pub(super) fn order(self, carriers: &[(Option<bool>, IngressContext)]) -> Vec<usize> {
        let mut order: Vec<usize> = (0..carriers.len()).collect();
        // A stable sort: carriers that tie keep the owner's order.
        order.sort_by_key(|&index| {
            let (route, context) = &carriers[index];
            (*route == Some(false), self.rank(context))
        });
        order
    }
}

#[cfg(test)]
mod tests {
    use transport::TransportKind;

    use super::*;

    fn carrier(rate: Option<RateClass>, metered: Option<bool>) -> IngressContext {
        let mut context = IngressContext::bare(TransportKind::Unreported);
        context.rate = rate;
        context.metered = metered;
        context
    }

    #[test]
    fn the_default_puts_unmetered_first_and_the_other_order_faster_first() {
        let paid = carrier(Some(RateClass::Broadband), Some(true));
        let free = carrier(Some(RateClass::Constrained), Some(false));
        let both = [(None, paid), (None, free)];
        assert_eq!(
            CarrierPreference::default(),
            CarrierPreference::UnmeteredFirst
        );
        assert_eq!(CarrierPreference::UnmeteredFirst.order(&both), [1, 0]);
        assert_eq!(CarrierPreference::FastestFirst.order(&both), [0, 1]);
    }

    #[test]
    fn an_unknown_fact_sorts_between_the_known_ones() {
        let metered = [
            (None, carrier(None, Some(true))),
            (None, carrier(None, None)),
            (None, carrier(None, Some(false))),
        ];
        assert_eq!(CarrierPreference::UnmeteredFirst.order(&metered), [2, 1, 0]);
        let rates = [
            (None, carrier(Some(RateClass::Narrowband), None)),
            (None, carrier(Some(RateClass::Constrained), None)),
            (None, carrier(None, None)),
            (None, carrier(Some(RateClass::Broadband), None)),
        ];
        assert_eq!(CarrierPreference::FastestFirst.order(&rates), [3, 2, 1, 0]);
    }

    #[test]
    fn a_carrier_with_no_route_goes_last_and_ties_keep_the_owners_order() {
        let same = carrier(None, None);
        let carriers = [(Some(false), same), (None, same), (Some(true), same)];
        for preference in [
            CarrierPreference::UnmeteredFirst,
            CarrierPreference::FastestFirst,
        ] {
            assert_eq!(preference.order(&carriers), [1, 2, 0]);
        }
        // No route beats a better carrier: a dial would only wait on it.
        let fast_but_lost = (
            Some(false),
            carrier(Some(RateClass::Broadband), Some(false)),
        );
        let slow = (None, carrier(Some(RateClass::Narrowband), Some(true)));
        let order = CarrierPreference::UnmeteredFirst.order(&[fast_but_lost, slow]);
        assert_eq!(order, [1, 0]);
    }
}
