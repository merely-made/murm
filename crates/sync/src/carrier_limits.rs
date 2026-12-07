// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Session limits derived from what a carrier reports (murm_under_p2mere B1).
//!
//! A carrier reports up to four facts on a session's
//! [`IngressContext`]: whether it is reliable, its frame ceiling, its rate
//! class and whether it is metered. [`StreamSyncLimits::for_carrier`] turns
//! them into frame, budget and deadline bounds, so a caller on a radio link no
//! longer runs with iroh-shaped defaults. The owner can replace any derived
//! value through [`StreamSyncOverrides`].
//!
//! The setup deadline (security and admission, before the session starts)
//! follows the rate class too: [`setup_timeout_for`] raises the owner's
//! [`SetupLimits`](transport::security::SetupLimits) timeout to the class
//! floor. Only the deadline moves; the handshake's byte and frame budgets are
//! fixed by the protocol, not by the carrier.
//!
//! A stream whose carrier says it may drop or reorder bytes is refused with
//! [`StreamSyncError::Unreliable`]. Nothing upgrades it silently: catch-up sync
//! needs every byte in order, and a hole in the stream would surface later as
//! a decode fault far from its cause (decision 5).
//!
//! An absent fact is unknown, and unknown keeps today's defaults.

use std::time::Duration;

use transport::{IngressContext, RateClass};

use crate::{StreamSyncError, StreamSyncLimits};

/// Bounds for one rate class: frame ceiling, read budget, deadline.
///
/// Broadband (and unknown) keeps [`StreamSyncLimits::default`]. Constrained
/// sizes for tens of kilobytes a second over I2P tunnels: 16 MiB in ten
/// minutes. Narrowband sizes for a packet radio moving a few hundred bytes a
/// second: 512 KiB inside the hour the deadline allows.
fn class_bounds(rate: Option<RateClass>) -> (u32, u64, Duration) {
    match rate {
        Some(RateClass::Narrowband) => (64 * 1024, 512 * 1024, Duration::from_secs(3600)),
        Some(RateClass::Constrained) => (256 * 1024, 16 * 1024 * 1024, Duration::from_secs(600)),
        Some(RateClass::Broadband) | None => {
            let default = StreamSyncLimits::default();
            (
                default.max_frame_bytes(),
                default.max_session_bytes(),
                default.deadline(),
            )
        },
    }
}

/// The least setup deadline for a rate class. Constrained gives an I2P
/// tunnel round trip room for three handshake steps several times over;
/// narrowband takes the gate's ceiling, since one radio round trip with
/// retransmission can take tens of seconds.
fn setup_floor(rate: Option<RateClass>) -> Duration {
    match rate {
        Some(RateClass::Narrowband) => Duration::from_secs(300),
        Some(RateClass::Constrained) => Duration::from_secs(60),
        Some(RateClass::Broadband) | None => Duration::ZERO,
    }
}

/// The setup deadline for a session on `context`: the owner's `base`, raised
/// to the rate class's floor. Unknown and broadband keep `base`.
pub fn setup_timeout_for(context: &IngressContext, base: Duration) -> Duration {
    base.max(setup_floor(context.rate))
}

/// A metered carrier gets a quarter of the class budget.
const METERED_BUDGET_DIVISOR: u64 = 4;

impl StreamSyncLimits {
    /// Derive bounds from a carrier's facts.
    ///
    /// The rate class picks the frame ceiling, read budget and deadline. A
    /// metered carrier quarters the budget. A carrier frame ceiling caps the
    /// frame. The budget never falls below one frame.
    ///
    /// # Errors
    /// [`StreamSyncError::Unreliable`] when the carrier says the stream may
    /// drop or reorder bytes.
    pub fn for_carrier(context: &IngressContext) -> Result<Self, StreamSyncError> {
        if context.may_drop() {
            return Err(StreamSyncError::Unreliable);
        }
        let (mut frame, mut budget, deadline) = class_bounds(context.rate);
        if context.metered == Some(true) {
            budget /= METERED_BUDGET_DIVISOR;
        }
        if let Some(ceiling) = context.frame_ceiling {
            frame = frame.min(ceiling);
        }
        budget = budget.max(u64::from(frame));
        Self::new(frame, budget, deadline)
    }

    /// Replace each value the owner set, then check the result against the
    /// hard ceilings.
    ///
    /// # Errors
    /// [`StreamSyncError::Limits`] when the combination is out of range.
    pub fn with_overrides(self, overrides: StreamSyncOverrides) -> Result<Self, StreamSyncError> {
        Self::new(
            overrides.max_frame_bytes.unwrap_or(self.max_frame_bytes()),
            overrides
                .max_session_bytes
                .unwrap_or(self.max_session_bytes()),
            overrides.deadline.unwrap_or(self.deadline()),
        )
    }
}

/// An owner's replacements for limits derived from carrier facts.
///
/// Each value left `None` keeps the derived one. Overrides change bounds, not
/// refusal: an unreliable stream is refused whatever is set here. The first
/// three replace [`StreamSyncLimits`]; `setup_timeout` replaces the derived
/// setup deadline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamSyncOverrides {
    /// Largest accepted frame body.
    pub max_frame_bytes: Option<u32>,
    /// Most bytes one session may read.
    pub max_session_bytes: Option<u64>,
    /// One deadline for the whole session.
    pub deadline: Option<Duration>,
    /// One deadline for setup: establishment, security and admission.
    pub setup_timeout: Option<Duration>,
}

impl StreamSyncOverrides {
    /// Replace every derived value with `limits`.
    pub fn all(limits: StreamSyncLimits) -> Self {
        Self {
            max_frame_bytes: Some(limits.max_frame_bytes()),
            max_session_bytes: Some(limits.max_session_bytes()),
            deadline: Some(limits.deadline()),
            setup_timeout: None,
        }
    }

    /// Derive from `context`, then apply these overrides.
    ///
    /// # Errors
    /// [`StreamSyncError::Unreliable`] for a stream that may drop or reorder;
    /// [`StreamSyncError::Limits`] when the overridden bounds are out of range.
    pub fn resolve(&self, context: &IngressContext) -> Result<StreamSyncLimits, StreamSyncError> {
        StreamSyncLimits::for_carrier(context)?.with_overrides(*self)
    }

    /// The setup deadline for `context`: this override if set, otherwise
    /// `base` raised to the rate class's floor.
    pub fn setup_timeout(&self, context: &IngressContext, base: Duration) -> Duration {
        self.setup_timeout
            .unwrap_or_else(|| setup_timeout_for(context, base))
    }
}

#[cfg(test)]
mod tests {
    use transport::{IngressInterfaceId, TransportKind};

    use super::*;

    fn kib(n: u32) -> u32 {
        n * 1024
    }

    #[test]
    fn unknown_and_broadband_keep_the_defaults() {
        let default = StreamSyncLimits::default();
        let unknown = IngressContext::bare(TransportKind::Unreported);
        assert_eq!(StreamSyncLimits::for_carrier(&unknown).unwrap(), default);
        let iroh = IngressContext::iroh();
        assert_eq!(StreamSyncLimits::for_carrier(&iroh).unwrap(), default);
        let broadband = IngressContext::noise().with_rate(RateClass::Broadband);
        assert_eq!(StreamSyncLimits::for_carrier(&broadband).unwrap(), default);
    }

    #[test]
    fn slower_classes_get_smaller_frames_and_longer_deadlines() {
        let i2p = StreamSyncLimits::for_carrier(
            &IngressContext::noise().with_rate(RateClass::Constrained),
        )
        .unwrap();
        let radio = StreamSyncLimits::for_carrier(
            &IngressContext::reticulum(IngressInterfaceId(1), [0; 16])
                .with_reliable(true)
                .with_rate(RateClass::Narrowband),
        )
        .unwrap();
        let default = StreamSyncLimits::default();
        assert!(i2p.max_frame_bytes() < default.max_frame_bytes());
        assert!(i2p.deadline() > default.deadline());
        assert!(radio.max_frame_bytes() < i2p.max_frame_bytes());
        assert!(radio.max_session_bytes() < i2p.max_session_bytes());
        assert!(radio.deadline() > i2p.deadline());
        assert_eq!(radio.max_frame_bytes(), kib(64));
    }

    #[test]
    fn metered_quarters_the_budget() {
        let open = StreamSyncLimits::for_carrier(&IngressContext::iroh()).unwrap();
        let metered =
            StreamSyncLimits::for_carrier(&IngressContext::iroh().with_metered(true)).unwrap();
        assert_eq!(
            metered.max_session_bytes(),
            open.max_session_bytes() / METERED_BUDGET_DIVISOR
        );
        let unmetered =
            StreamSyncLimits::for_carrier(&IngressContext::iroh().with_metered(false)).unwrap();
        assert_eq!(unmetered, open);
    }

    #[test]
    fn a_carrier_frame_ceiling_caps_the_frame_and_holds_the_budget_above_it() {
        let capped =
            StreamSyncLimits::for_carrier(&IngressContext::iroh().with_frame_ceiling(kib(8)))
                .unwrap();
        assert_eq!(capped.max_frame_bytes(), kib(8));
        let tiny = IngressContext::noise()
            .with_rate(RateClass::Narrowband)
            .with_metered(true)
            .with_frame_ceiling(kib(16));
        let limits = StreamSyncLimits::for_carrier(&tiny).unwrap();
        assert_eq!(limits.max_frame_bytes(), kib(16));
        assert!(limits.max_session_bytes() >= u64::from(limits.max_frame_bytes()));
    }

    #[test]
    fn slower_classes_raise_the_setup_deadline_and_the_owner_overrides_it() {
        let base = Duration::from_secs(10);
        let none = StreamSyncOverrides::default();
        assert_eq!(none.setup_timeout(&IngressContext::iroh(), base), base);
        let i2p = IngressContext::noise().with_rate(RateClass::Constrained);
        let radio = IngressContext::noise().with_rate(RateClass::Narrowband);
        assert_eq!(none.setup_timeout(&i2p, base), Duration::from_secs(60));
        assert_eq!(none.setup_timeout(&radio, base), Duration::from_secs(300));
        let patient = Duration::from_secs(120);
        assert_eq!(
            none.setup_timeout(&i2p, patient),
            patient,
            "a longer base stands"
        );
        let owner = StreamSyncOverrides {
            setup_timeout: Some(Duration::from_secs(30)),
            ..StreamSyncOverrides::default()
        };
        assert_eq!(owner.setup_timeout(&radio, base), Duration::from_secs(30));
    }

    #[test]
    fn a_stream_that_may_drop_is_refused_by_name() {
        let lossy = IngressContext::reticulum(IngressInterfaceId(2), [0; 16])
            .with_reliable(false)
            .with_rate(RateClass::Narrowband);
        assert!(matches!(
            StreamSyncLimits::for_carrier(&lossy),
            Err(StreamSyncError::Unreliable)
        ));
        let everything = StreamSyncOverrides::all(StreamSyncLimits::default());
        assert!(
            matches!(everything.resolve(&lossy), Err(StreamSyncError::Unreliable)),
            "overrides change bounds, never refusal"
        );
    }

    #[test]
    fn the_owner_overrides_every_derived_value() {
        let radio = IngressContext::noise().with_rate(RateClass::Narrowband);
        let derived = StreamSyncLimits::for_carrier(&radio).unwrap();
        assert_eq!(
            StreamSyncOverrides::default().resolve(&radio).unwrap(),
            derived
        );
        let frame = StreamSyncOverrides {
            max_frame_bytes: Some(kib(128)),
            max_session_bytes: Some(4 * 1024 * 1024),
            deadline: None,
            setup_timeout: None,
        }
        .resolve(&radio)
        .unwrap();
        assert_eq!(frame.max_frame_bytes(), kib(128));
        assert_eq!(frame.max_session_bytes(), 4 * 1024 * 1024);
        assert_eq!(frame.deadline(), derived.deadline());
        let deadline = StreamSyncOverrides {
            deadline: Some(Duration::from_secs(5)),
            ..StreamSyncOverrides::default()
        }
        .resolve(&radio)
        .unwrap();
        assert_eq!(deadline.deadline(), Duration::from_secs(5));
        let bad = StreamSyncOverrides {
            max_frame_bytes: Some(0),
            ..StreamSyncOverrides::default()
        };
        assert!(matches!(
            bad.resolve(&radio),
            Err(StreamSyncError::Limits(_))
        ));
    }
}
