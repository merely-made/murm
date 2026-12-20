use transport::{IngressContext, RateClass};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CarrierPreference {
    #[default]
    UnmeteredFirst,
    FastestFirst,
}

fn cost(context: &IngressContext) -> u8 {
    match context.metered {
        Some(false) => 0,
        None => 1,
        Some(true) => 2,
    }
}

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

    pub(super) fn order(self, carriers: &[(Option<bool>, IngressContext)]) -> Vec<usize> {
        let mut order: Vec<usize> = (0..carriers.len()).collect();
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
        let fast_but_lost = (
            Some(false),
            carrier(Some(RateClass::Broadband), Some(false)),
        );
        let slow = (None, carrier(Some(RateClass::Narrowband), Some(true)));
        let order = CarrierPreference::UnmeteredFirst.order(&[fast_but_lost, slow]);
        assert_eq!(order, [1, 0]);
    }
}
