use std::time::Duration;

use transport::{IngressContext, RateClass, Resolution};

use crate::{StreamSyncError, StreamSyncLimits};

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

fn setup_floor(rate: Option<RateClass>) -> Duration {
    match rate {
        Some(RateClass::Narrowband) => Duration::from_secs(300),
        Some(RateClass::Constrained) => Duration::from_secs(60),
        Some(RateClass::Broadband) | None => Duration::ZERO,
    }
}

pub fn setup_timeout_for(context: &IngressContext, base: Duration) -> Duration {
    base.max(setup_floor(context.rate))
}

const HIDDEN_DIAL: Duration = Duration::from_secs(300);

pub fn dial_timeout_for(context: &IngressContext, base: Duration) -> Duration {
    let wait = setup_timeout_for(context, base);
    match (context.resolution, context.rate) {
        (Some(Resolution::Hidden), Some(RateClass::Constrained)) => wait.max(HIDDEN_DIAL),
        _ => wait,
    }
}

const METERED_BUDGET_DIVISOR: u64 = 4;

impl StreamSyncLimits {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamSyncOverrides {
    pub max_frame_bytes: Option<u32>,
    pub max_session_bytes: Option<u64>,
    pub deadline: Option<Duration>,
    pub setup_timeout: Option<Duration>,
}

impl StreamSyncOverrides {
    pub fn all(limits: StreamSyncLimits) -> Self {
        Self {
            max_frame_bytes: Some(limits.max_frame_bytes()),
            max_session_bytes: Some(limits.max_session_bytes()),
            deadline: Some(limits.deadline()),
            setup_timeout: None,
        }
    }

    pub fn resolve(&self, context: &IngressContext) -> Result<StreamSyncLimits, StreamSyncError> {
        StreamSyncLimits::for_carrier(context)?.with_overrides(*self)
    }

    pub fn setup_timeout(&self, context: &IngressContext, base: Duration) -> Duration {
        self.setup_timeout
            .unwrap_or_else(|| setup_timeout_for(context, base))
    }

    pub fn dial_timeout(&self, context: &IngressContext, base: Duration) -> Duration {
        self.setup_timeout
            .unwrap_or_else(|| dial_timeout_for(context, base))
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

        let hidden = i2p.with_resolution(Resolution::Hidden);
        assert_eq!(none.setup_timeout(&hidden, base), Duration::from_secs(60));
        assert_eq!(none.dial_timeout(&hidden, base), HIDDEN_DIAL);
        assert_eq!(none.dial_timeout(&IngressContext::iroh(), base), base);
        assert_eq!(owner.dial_timeout(&hidden, base), Duration::from_secs(30));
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
