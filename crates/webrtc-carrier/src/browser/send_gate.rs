use crate::Backpressure;

pub trait BufferedAmountSource {
    fn buffered_amount(&self) -> u32;
}

impl BufferedAmountSource for u32 {
    fn buffered_amount(&self) -> u32 {
        *self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendGate {
    policy: Backpressure,
    paused: bool,
}

impl SendGate {
    pub const fn new(policy: Backpressure) -> Self {
        Self {
            policy,
            paused: false,
        }
    }

    pub const fn policy(&self) -> Backpressure {
        self.policy
    }

    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn may_send_now(&mut self, source: &impl BufferedAmountSource) -> bool {
        let queued = source.buffered_amount() as usize;
        if self.paused {
            if self.policy.should_resume(queued) {
                self.paused = false;
            }
        } else if self.policy.should_pause(queued) {
            self.paused = true;
        }
        !self.paused
    }

    pub fn note_buffered_amount_low(&mut self) {
        self.paused = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    fn gate() -> SendGate {
        SendGate::new(Backpressure::new(1000, 200).expect("valid"))
    }

    #[wasm_bindgen_test]
    fn stays_open_under_the_high_water_mark() {
        let mut gate = gate();
        assert!(gate.may_send_now(&500u32));
        assert!(!gate.is_paused());
    }

    #[wasm_bindgen_test]
    fn pauses_at_the_high_water_mark_and_stays_paused_in_the_band() {
        let mut gate = gate();
        assert!(!gate.may_send_now(&1000u32));
        assert!(gate.is_paused());
        assert!(!gate.may_send_now(&600u32));
        assert!(gate.is_paused());
    }

    #[wasm_bindgen_test]
    fn resumes_once_a_read_finds_it_at_or_under_the_low_mark() {
        let mut gate = gate();
        assert!(!gate.may_send_now(&1000u32));
        assert!(gate.may_send_now(&200u32));
        assert!(!gate.is_paused());
    }

    #[wasm_bindgen_test]
    fn the_buffered_amount_low_event_clears_a_pause_unconditionally() {
        let mut gate = gate();
        assert!(!gate.may_send_now(&1000u32));
        gate.note_buffered_amount_low();
        assert!(!gate.is_paused());
    }

    #[wasm_bindgen_test]
    fn a_fake_source_drives_the_same_decision_a_real_channel_would() {
        struct Fake(u32);
        impl BufferedAmountSource for Fake {
            fn buffered_amount(&self) -> u32 {
                self.0
            }
        }
        let mut gate = gate();
        assert!(gate.may_send_now(&Fake(0)));
        assert!(!gate.may_send_now(&Fake(1000)));
    }
}
