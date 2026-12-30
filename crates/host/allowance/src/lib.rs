//! How much of the memory of a node the keys of its shards may take together.
//!
//! Where a replica keeps its keys changes nothing of what its shard holds.
//! So each node decides alone: while its replicas take more than it allows,
//! the one that takes the most lets some go to its disk.

use std::collections::BTreeMap;
use std::sync::Arc;

use parking_lot::Mutex;

/// The bytes that the keys of all replicas with a [`Share`] of it may take in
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

    /// A share of it, for one replica, which holds nothing yet.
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

/// What one replica takes of an [`Allowance`], and its copies with it:
/// nothing once all of them are dropped.
#[derive(Debug, Clone)]
pub struct Share(Arc<Entry>);

/// Where a replica stands among those of its [`Allowance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Standing {
    /// All of them hold so many bytes less than they may together.
    Within(u64),
    /// They hold too much, but another holds more than it, and lets go first.
    Beyond,
    /// They hold so many bytes too much, and none of the others holds more
    /// than it: it is the one to let some go.
    Owes(u64),
}

impl Share {
    /// Notes that the replica holds `bytes` now, and says where it stands.
    #[must_use]
    pub fn note(&self, bytes: u64) -> Standing {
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
        match all.checked_sub(of.limit) {
            None | Some(0) => Standing::Within(of.limit.saturating_sub(all)),
            Some(over) if is_most => Standing::Owes(over),
            Some(_) => Standing::Beyond,
        }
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
    use super::Standing::{Beyond, Owes, Within};

    //= docs/cluster.md#memory
    //# Past the limit, the shard that takes the most memory keeps on disk alone the keys that were not used lately.
    #[test]
    fn the_one_that_holds_the_most_lets_some_go() {
        let allowance = Allowance::new(100);
        assert_eq!(allowance.limit(), 100);
        let [one, other] = [allowance.share(), allowance.share()];
        assert_eq!(one.note(60), Within(40));
        assert_eq!(other.note(40), Within(0), "all that they may");
        assert_eq!(other.note(41), Beyond, "too much, but one holds more");
        assert_eq!(one.note(60), Owes(1));
        assert_eq!(one.note(41), Within(18));
        assert_eq!(other.note(60), Owes(1));
        assert_eq!(
            one.note(60),
            Beyond,
            "as much as the other, which came later"
        );
        drop(one);
        assert_eq!(other.note(100), Within(0), "all of it is its own");
        let next = allowance.share();
        assert_eq!(next.note(1), Beyond, "the other holds more");
        assert_eq!(other.note(100), Owes(1));
    }

    #[test]
    fn without_a_limit_none_lets_anything_go() {
        let share = Allowance::default().share();
        assert_eq!(share.note(u64::MAX), Within(0));
    }

    #[test]
    fn a_state_is_the_same_whatever_its_replica_holds() {
        let allowance = Allowance::new(100);
        let [one, other] = [allowance.share(), allowance.share()];
        assert_eq!(one.note(60), Within(40));
        assert_eq!(one, other);
    }
}
