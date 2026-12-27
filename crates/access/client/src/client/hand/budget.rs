//! How often a client hands a write that did not settle to one more
//! member: a budget that the writes that settle fill, as gRPC throttles
//! its retries.
//!
//! Handing a write again adds to the load of members that are already
//! slow to settle it. When few writes settle, the handing again it may
//! do shrinks with them, so that a client does not feed the very
//! overload that keeps its writes from settling.

use std::sync::atomic::{AtomicU64, Ordering};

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

/// The hands more a client may still spend, in thousandths.
#[derive(Debug)]
pub(crate) struct Budget {
    left: AtomicU64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            left: AtomicU64::new(MOST),
        }
    }
}

impl Budget {
    /// Takes one hand more out of the budget: whether there was one.
    pub(crate) fn spend(&self) -> bool {
        self.change(|left| left.checked_sub(HAND))
    }

    /// Adds what a write that settled earns, up to the most it holds.
    pub(crate) fn earn(&self) {
        let _earned = self.change(|left| Some(left.saturating_add(SETTLED).min(MOST)));
    }

    /// Sets what is left to what `change` makes of it, unless it makes
    /// nothing: whether it changed.
    fn change(&self, change: impl Fn(u64) -> Option<u64>) -> bool {
        let mut left = self.left.load(Ordering::Relaxed);
        while let Some(then) = change(left) {
            match self
                .left
                .compare_exchange_weak(left, then, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::Budget;

    #[test]
    fn hands_more_run_out_and_ten_writes_settled_earn_one() {
        let budget = Budget::default();
        assert_eq!((0..32).filter(|_| budget.spend()).count(), 32, "full");
        assert!(!budget.spend(), "spent");
        for _ in 0..9 {
            budget.earn();
        }
        assert!(!budget.spend(), "nine settled earn less than one");
        budget.earn();
        assert!(budget.spend(), "ten earn one");
        assert!(!budget.spend(), "and only one");
    }

    #[test]
    fn the_budget_holds_no_more_than_its_most() {
        let budget = Budget::default();
        for _ in 0..400 {
            budget.earn();
        }
        let spent = (0..100).filter(|_| budget.spend()).count();
        assert_eq!(spent, 32, "capped");
    }
}
