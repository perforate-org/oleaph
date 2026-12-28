//! How often a client hands a write that did not settle to one more
//! member: a budget that the writes that settle fill, as gRPC throttles
//! its retries.
//!
//! Handing a write again adds to the load of members that are already
//! slow to settle it. When few writes settle, the handing again it may
//! do shrinks with them, so that a client does not feed the very
//! overload that keeps its writes from settling.
//!
//! It fills by itself too, if slowly, as the retry budgets of Finagle do
//! with their least of ten retries a second: when all that is under way
//! waits to be handed again, nothing settles before it is.

use oleaph_storage::Deadline;
use parking_lot::Mutex;

/// What one hand more costs, in thousandths.
const HAND: u64 = 1_000;

/// What a write that settles earns, in thousandths: one hand more for
/// every ten that settle.
const SETTLED: u64 = 100;

/// The most the budget holds, in thousandths: as many hands more as a
/// client may spend at once before writes settle again. That is as many
/// as one of four members holds of a gateway's writes on their way
/// (`FLYING`): when it stands still, they all go to the others.
const MOST: u64 = 32 * HAND;

/// What each millisecond earns, in thousandths: ten hands more a second,
/// which is little beside what a committee takes.
const MILLISECOND: u64 = 10;

/// The hands more a client may still spend.
#[derive(Debug)]
pub(crate) struct Budget {
    purse: Mutex<Purse>,
}

/// What is left of a budget.
#[derive(Debug, Clone, Copy)]
struct Purse {
    /// In thousandths of a hand.
    left: u64,
    /// Until when time earned it something.
    filled: Deadline,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            purse: Mutex::new(Purse {
                left: MOST,
                filled: Deadline::ZERO,
            }),
        }
    }
}

impl Budget {
    /// Takes one hand more out of the budget at `now`: whether there was
    /// one.
    pub(crate) fn spend(&self, now: Deadline) -> bool {
        self.purse.lock().spend(now)
    }

    /// Adds what a write that settled earns, up to the most it holds.
    pub(crate) fn earn(&self) {
        self.purse.lock().add(SETTLED);
    }
}

impl Purse {
    fn spend(&mut self, now: Deadline) -> bool {
        self.fill(now);
        let left = self.left.checked_sub(HAND);
        self.left = left.unwrap_or(self.left);
        left.is_some()
    }

    /// Adds what the time until `now` earned.
    fn fill(&mut self, now: Deadline) {
        let passed = u64::try_from(now.since(self.filled).as_millis()).unwrap_or(u64::MAX);
        if passed > 0 {
            self.add(passed.saturating_mul(MILLISECOND));
            self.filled = now;
        }
    }

    fn add(&mut self, earned: u64) {
        self.left = self.left.saturating_add(earned).min(MOST);
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Deadline;

    use super::Budget;

    const START: Deadline = Deadline::ZERO;

    #[test]
    fn hands_more_run_out_and_ten_writes_settled_earn_one() {
        let budget = Budget::default();
        assert_eq!((0..32).filter(|_| budget.spend(START)).count(), 32, "full");
        assert!(!budget.spend(START), "spent");
        for _ in 0..9 {
            budget.earn();
        }
        assert!(!budget.spend(START), "nine settled earn less than one");
        budget.earn();
        assert!(budget.spend(START), "ten earn one");
        assert!(!budget.spend(START), "and only one");
    }

    #[test]
    fn the_budget_holds_no_more_than_its_most() {
        let budget = Budget::default();
        for _ in 0..400 {
            budget.earn();
        }
        let hour = Deadline::from_millis(3_600_000);
        let spent = (0..100).filter(|_| budget.spend(hour)).count();
        assert_eq!(spent, 32, "capped");
    }

    #[test]
    fn a_tenth_of_a_second_earns_one_hand_though_nothing_settles() {
        let budget = Budget::default();
        while budget.spend(START) {}
        let spends = |millis| budget.spend(Deadline::from_millis(millis));
        assert!(!spends(50), "half of one");
        assert!(!spends(99), "not yet");
        assert!(spends(100), "whole, however often it was asked");
        assert!(!spends(100), "only one");
        assert_eq!((0..50).filter(|_| spends(1_100)).count(), 10, "a second");
        // A clock that went back earns nothing twice.
        assert!(!spends(1_000));
        assert!(!spends(1_100));
    }
}
