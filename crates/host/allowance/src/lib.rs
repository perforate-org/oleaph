//! How much of the memory of a node the keys and the graphs of its shards may
//! take together.
//!
//! Where a replica keeps them changes nothing of what its shard holds.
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

    /// How much further than they must those that let go of memory go, so that
    /// they do not have to again at once.
    #[must_use]
    pub const fn spare(&self) -> u64 {
        self.limit.div_euclid(16)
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

/// What can let go of memory, down to as much as it is told.
pub trait Shed {
    /// Why it could not.
    type Error;

    /// How many bytes it holds in memory.
    fn in_memory(&self) -> u64;

    /// Lets go of what it holds down to `room` bytes. It may block while it
    /// writes that to a disk.
    ///
    /// # Errors
    ///
    /// When it cannot: it holds what it held then.
    fn shed(&self, room: u64) -> Result<(), Self::Error>;
}

/// The shares of an [`Allowance`] that some have, each known by its `K`.
#[derive(Debug)]
pub struct Shares<K> {
    of: Allowance,
    each: BTreeMap<K, Share>,
}

impl<K: Ord + Copy> Shares<K> {
    /// Shares of `allowance`, which nobody has yet.
    #[must_use]
    pub const fn of(allowance: Allowance) -> Self {
        Self {
            of: allowance,
            each: BTreeMap::new(),
        }
    }

    /// Notes what each of `all` holds now, and has one that owes let go of
    /// that and some to spare. Those not among `all` any more have no share.
    pub fn round<S: Shed>(&mut self, all: &BTreeMap<K, S>) {
        self.each.retain(|one, _| all.contains_key(one));
        for (one, holds) in all {
            let share = self.each.entry(*one).or_insert_with(|| self.of.share());
            let held = holds.in_memory();
            let Standing::Owes(over) = share.note(held) else {
                continue;
            };
            let room = held.saturating_sub(over.saturating_add(self.of.spare()));
            // One that cannot let go holds on to it.
            drop(holds.shed(room));
            let _standing = share.note(holds.in_memory());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;

    use super::Standing::{Beyond, Owes, Within};
    use super::{Allowance, Shares, Shed};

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

    /// One that holds so many bytes, and lets go of all it is asked to, if it
    /// can.
    #[derive(Debug)]
    enum Holds {
        Can(Cell<u64>),
        Cannot(u64),
    }

    impl Shed for &Holds {
        type Error = &'static str;

        fn in_memory(&self) -> u64 {
            match self {
                Holds::Can(bytes) => bytes.get(),
                Holds::Cannot(bytes) => *bytes,
            }
        }

        fn shed(&self, room: u64) -> Result<(), &'static str> {
            match self {
                Holds::Can(bytes) => bytes.set(room),
                Holds::Cannot(_) => return Err("a full disk"),
            }
            Ok(())
        }
    }

    //= docs/cluster.md#memory
    //# When the graph of a shard takes the most, the parts of it that were not used lately stay on disk alone.
    #[test]
    fn the_largest_lets_go_until_there_is_room_to_spare() {
        let allowance = Allowance::new(160);
        assert_eq!(allowance.spare(), 10);
        let mut shares = Shares::of(allowance.clone());
        let [small, large] = [60, 100].map(|bytes| Holds::Can(Cell::new(bytes)));
        let mut all = BTreeMap::from([(1, &small), (2, &large)]);
        let held = || [&small, &large].map(|one| one.in_memory());
        shares.round(&all);
        assert_eq!(held(), [60, 100], "all of it has room");

        let other = allowance.share();
        assert_eq!(other.note(20), Beyond, "the largest holds more");
        shares.round(&all);
        assert_eq!(held(), [60, 70], "20 too many, and 10 to spare");
        shares.round(&all);
        assert_eq!(held(), [60, 70], "it has room again");

        let _gone = all.remove(&2);
        assert_eq!(other.note(100), Owes(70));
        shares.round(&all);
        assert_eq!(held(), [60, 70], "one that is gone takes nothing");
        assert_eq!(other.note(100), Within(0));
    }

    #[test]
    fn one_that_cannot_let_go_holds_on() {
        let allowance = Allowance::new(16);
        let mut shares = Shares::of(allowance.clone());
        let held = Holds::Cannot(100);
        shares.round(&BTreeMap::from([((), &held)]));
        assert_eq!((&held).in_memory(), 100);
        assert_eq!(allowance.share().note(0), Beyond, "and is known to");
    }
}
