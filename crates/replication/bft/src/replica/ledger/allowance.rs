//! How much of the memory of a node its ledgers' keys may take together.
//!
//! Where a member keeps its keys changes neither what its shard holds nor
//! any hash of it. So each node decides alone: while the shards it is seated
//! at take more than it allows, the one that takes the most writes keys into
//! files, some at a time, those that changed lately last.

use std::collections::BTreeMap;
use std::sync::Arc;

use parking_lot::Mutex;

/// The bytes that the keys of all ledgers with a [`Share`] of it may take in
/// memory together. A copy is of the same allowance.
///
/// Without a limit, which is the default, all of them stay in memory.
#[derive(Debug, Clone)]
pub struct Allowance {
    limit: u64,
    /// What each share holds.
    held: Arc<Mutex<BTreeMap<u64, u64>>>,
}

impl Allowance {
    /// One of `limit` bytes.
    #[must_use]
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            held: Arc::default(),
        }
    }

    /// How many bytes it is of: [`u64::MAX`] without a limit.
    #[must_use]
    pub const fn limit(&self) -> u64 {
        self.limit
    }

    /// A share of it, for one ledger, which holds nothing yet.
    #[must_use]
    pub fn share(&self) -> Share {
        let mut held = self.held.lock();
        let last = held.last_key_value().map_or(0, |(last, _)| *last);
        let id = last.saturating_add(1);
        let _none = held.insert(id, 0);
        drop(held);
        Share(Arc::new(Entry {
            of: self.clone(),
            id,
        }))
    }
}

impl Default for Allowance {
    fn default() -> Self {
        Self::new(u64::MAX)
    }
}

/// What one ledger takes of an [`Allowance`], and its copies with it:
/// nothing once all of them are dropped.
#[derive(Debug, Clone)]
pub struct Share(Arc<Entry>);

impl Share {
    /// Notes that the ledger holds `bytes` now, and says whether it is the
    /// one to let some go: the ledgers hold more than they may together, and
    /// none of the others more than it.
    pub(super) fn owes(&self, bytes: u64) -> bool {
        let Entry { of, id } = &*self.0;
        let mut held = of.held.lock();
        let _before = held.insert(*id, bytes);
        let all = held
            .values()
            .fold(0, |all: u64, one| all.saturating_add(*one));
        // Of several that hold the most, the last to come.
        let most = held.iter().max_by_key(|(_, held)| **held);
        let is_most = most.is_some_and(|(most, _)| most == id);
        drop(held);
        is_most && all > of.limit
    }
}

/// One of an allowance without a limit.
impl Default for Share {
    fn default() -> Self {
        Allowance::default().share()
    }
}

/// Always alike: it is not of the state.
impl PartialEq for Share {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Share {}

/// A share's place in its allowance.
#[derive(Debug)]
struct Entry {
    of: Allowance,
    id: u64,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let _held = self.of.held.lock().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::Allowance;

    //= docs/bft.md#memory
    //# Past the limit, the shard that takes the most writes keys into files under
    //# `<dir>`
    #[test]
    fn the_ledger_that_holds_the_most_lets_some_go() {
        let allowance = Allowance::new(100);
        assert_eq!(allowance.limit(), 100);
        let [one, other] = [allowance.share(), allowance.share()];
        assert!(!one.owes(60));
        assert!(!other.owes(40), "all that they may");
        assert!(!other.owes(41), "too much, but the other holds more");
        assert!(one.owes(60));
        assert!(!one.owes(41), "as much as the other, which came later");
        assert!(other.owes(60));
        drop(one);
        assert!(!other.owes(100), "all of it is its own");
        let next = allowance.share();
        assert!(!next.owes(1), "the other holds more");
        assert!(other.owes(100));
    }

    #[test]
    fn without_a_limit_none_lets_anything_go() {
        assert!(!Allowance::default().share().owes(u64::MAX));
    }
}
