//! Where a ledger keeps its keys, and how much of the memory of a node those
//! of its ledgers may take together.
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

/// Where a [`Ledger`](super::Ledger) keeps its keys.
///
/// Both are kept through a restart alike. What is in files already is read
/// from there with either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum KeysIn {
    /// In memory, all of them.
    #[default]
    Memory,
    /// In files, but for those that changed lately, and read from them as
    /// they are needed.
    Files(Slack),
}

/// How many bytes of keys may change before some are written into files.
///
/// A file is written whole, whatever part of it changed. So the more may
/// wait, the more of each file changed by the time it is written, and the
/// less is written in all: with changes all over the keys, about as many
/// times what changed as all of them take what may wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slack {
    least: u64,
}

impl Slack {
    /// Enough that a small shard stays in memory whole.
    pub const DEFAULT: Self = Self::at_least(32 << 20);

    /// The part of all keys that may wait: one in this many bytes.
    const PART: u64 = 16;

    /// As [`Slack::DEFAULT`], but that it is `least` bytes for a small
    /// shard.
    #[must_use]
    pub const fn at_least(least: u64) -> Self {
        Self { least }
    }

    /// How many bytes may wait of a shard whose keys take `held`.
    pub(super) fn of(self, held: u64) -> u64 {
        self.least.max(held.div_ceil(Self::PART))
    }
}

#[cfg(test)]
mod tests {
    use super::{Allowance, Slack};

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

    #[test]
    fn a_part_of_a_large_shard_may_wait_and_all_of_a_small_one() {
        let slack = Slack::at_least(100);
        assert_eq!([slack.of(0), slack.of(1_600)], [100, 100]);
        assert_eq!(slack.of(3_200), 200, "a sixteenth");
        assert_eq!(Slack::DEFAULT.of(0), 32 * 1024 * 1024);
    }
}
