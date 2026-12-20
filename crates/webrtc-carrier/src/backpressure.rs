use crate::error::BackpressureError;

pub const MAX_QUEUED_BYTES: usize = 16 * crate::MAX_FRAME_BYTES;

pub const DEFAULT_HIGH_WATER_BYTES: usize = 8 * crate::MAX_FRAME_BYTES;

pub const DEFAULT_LOW_WATER_BYTES: usize = 2 * crate::MAX_FRAME_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backpressure {
    high_water_bytes: usize,
    low_water_bytes: usize,
}

impl Default for Backpressure {
    fn default() -> Self {
        Self {
            high_water_bytes: DEFAULT_HIGH_WATER_BYTES,
            low_water_bytes: DEFAULT_LOW_WATER_BYTES,
        }
    }
}

impl Backpressure {
    pub fn new(high_water_bytes: usize, low_water_bytes: usize) -> Result<Self, BackpressureError> {
        if high_water_bytes > MAX_QUEUED_BYTES {
            return Err(BackpressureError::HighWaterTooLarge {
                requested: high_water_bytes,
                max: MAX_QUEUED_BYTES,
            });
        }
        if high_water_bytes == 0 {
            return Err(BackpressureError::HighWaterZero);
        }
        if low_water_bytes >= high_water_bytes {
            return Err(BackpressureError::MarksNotSeparated {
                high: high_water_bytes,
                low: low_water_bytes,
            });
        }
        Ok(Self {
            high_water_bytes,
            low_water_bytes,
        })
    }

    pub const fn high_water_bytes(&self) -> usize {
        self.high_water_bytes
    }

    pub const fn low_water_bytes(&self) -> usize {
        self.low_water_bytes
    }

    pub const fn should_pause(&self, queued_bytes: usize) -> bool {
        queued_bytes >= self.high_water_bytes
    }

    pub const fn should_resume(&self, queued_bytes: usize) -> bool {
        queued_bytes <= self.low_water_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_separated_and_within_the_ceiling() {
        let bp = Backpressure::default();
        assert!(bp.low_water_bytes() < bp.high_water_bytes());
        assert!(bp.high_water_bytes() <= MAX_QUEUED_BYTES);
    }

    #[test]
    fn equal_marks_are_refused() {
        assert!(Backpressure::new(1024, 1024).is_err());
    }

    #[test]
    fn an_inverted_pair_is_refused() {
        assert!(Backpressure::new(1024, 2048).is_err());
    }

    #[test]
    fn a_high_water_above_the_ceiling_is_refused() {
        assert!(Backpressure::new(MAX_QUEUED_BYTES + 1, 0).is_err());
    }

    #[test]
    fn there_is_a_band_where_a_paused_sender_stays_paused() {
        let bp = Backpressure::new(1000, 200).expect("valid");
        let mid = 600;
        assert!(!bp.should_pause(mid));
        assert!(!bp.should_resume(mid));
    }

    #[test]
    fn the_marks_are_inclusive_on_both_sides() {
        let bp = Backpressure::new(1000, 200).expect("valid");
        assert!(bp.should_pause(1000));
        assert!(bp.should_resume(200));
        assert!(!bp.should_pause(999));
        assert!(!bp.should_resume(201));
    }
}
