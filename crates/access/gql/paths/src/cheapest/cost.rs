//! What an edge adds to what a way costs.

/// What an edge or a way costs, as a decimal of [`Cost::PLACES`] places. So what a way costs is
/// the same from whichever end its edges are added up, and two that cost as much are known to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cost {
    whole: u128,
    /// How many of the smallest parts there are beside that, of which [`ONE`] are 1.
    parts: u64,
}

/// As many of the smallest parts as make 1.
const ONE: u64 = 10_u64.pow(Cost::PLACES);

impl Cost {
    /// How many decimal places count.
    pub const PLACES: u32 = 19;

    /// That of a way of no edges.
    pub(super) const NOTHING: Self = Self { whole: 0, parts: 0 };

    /// What an edge costs: so many `whole`, and so many `parts` of the last place. `None` if that
    /// is nothing, as a way could go round for that, or if the parts are 1 or more.
    #[must_use]
    pub fn new(whole: u64, parts: u64) -> Option<Self> {
        let is_one = (whole, parts) != (0, 0) && parts < ONE;
        let whole = u128::from(whole);
        is_one.then_some(Self { whole, parts })
    }

    /// That of what costs this and then `more`. No way has as many edges as it takes for that to
    /// be more than can be told.
    #[must_use]
    pub(super) const fn and(self, more: Self) -> Self {
        let whole = self.whole.saturating_add(more.whole);
        // Either is less than 1, so there is one to carry at most.
        let left = ONE.saturating_sub(more.parts);
        if self.parts >= left {
            Self {
                whole: whole.saturating_add(1),
                parts: self.parts.saturating_sub(left),
            }
        } else {
            Self {
                whole,
                parts: self.parts.saturating_add(more.parts),
            }
        }
    }

    /// Whether it is less than half of `whole`.
    pub(super) fn is_below_half(self, whole: Self) -> bool {
        self.and(self) < whole
    }
}

#[cfg(test)]
mod tests {
    use super::{Cost, ONE};

    #[test]
    fn parts_are_carried() {
        let cost = |whole, parts| Cost::new(whole, parts).unwrap();
        assert_eq!(cost(1, 2).and(cost(3, 4)), cost(4, 6));
        assert_eq!(cost(1, ONE - 1).and(cost(3, 1)), cost(5, 0));
        assert_eq!(cost(0, ONE - 1).and(cost(0, ONE - 1)), cost(1, ONE - 2));
        assert_eq!(cost(1, ONE - 2).and(cost(3, 1)), cost(4, ONE - 1));
    }

    #[test]
    fn an_edge_costs_something() {
        assert_eq!(Cost::new(0, 0), None);
        assert_eq!(Cost::new(1, ONE), None);
        assert!(Cost::new(0, 1) < Cost::new(1, 0));
    }

    #[test]
    fn half_is_not_below_half() {
        let cost = |whole, parts| Cost::new(whole, parts).unwrap();
        let half = 5 * 10_u64.pow(Cost::PLACES - 1);
        assert!(cost(1, half - 1).is_below_half(cost(3, 0)));
        assert!(!cost(1, half).is_below_half(cost(3, 0)));
    }
}
