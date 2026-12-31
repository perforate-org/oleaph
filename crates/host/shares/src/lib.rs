//! What Oleaph DB holds of those it serves, shared out among them.
//!
//! What a process holds of the requests of its clients, a member of the
//! commands that wait for a block, or a node of handshakes, has a bound, and whoever sends the most
//! must not take all there is within it. So how much one may hold depends on
//! how much is left ([`Portion`]): whoever holds much leaves room to those who
//! come next. As switches share their buffers among their ports, by "dynamic
//! thresholds" (Choudhury and Hahne, IEEE/ACM Transactions on Networking 6(2),
//! 1998). A bound that did not depend on what is left would be too small for
//! one alone, or soon used up by a few.

mod room;

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::Arc;

use parking_lot::Mutex;

pub use self::room::{Lease, Room};

/// How much each of those that something is shared among took of it.
#[derive(Debug)]
pub struct Taken<K>(BTreeMap<K, usize>);

impl<K> Default for Taken<K> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord> Taken<K> {
    /// How much `whom` took.
    #[must_use]
    pub fn by(&self, whom: &K) -> usize {
        self.0.get(whom).copied().unwrap_or(0)
    }

    /// `whom` takes `more`.
    pub fn add(&mut self, whom: K, more: usize) {
        let taken = self.0.entry(whom).or_default();
        *taken = taken.saturating_add(more);
    }

    /// `whom` gives `less` back.
    pub fn remove(&mut self, whom: K, less: usize) {
        let left = self.by(&whom).saturating_sub(less);
        if left > 0 {
            let _more = self.0.insert(whom, left);
        } else {
            let _all = self.0.remove(&whom);
        }
    }

    /// Whether nobody holds any.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// How much one may hold of a [`Store`], by how much that leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Portion {
    /// Half of what is left: one alone gets a third of the store, and each
    /// that comes after it a third of the rest.
    Half,
    /// As much as is left: one alone gets half of the store.
    Same,
    /// Half as much again as is left: one alone gets three fifths of it.
    HalfMore,
    /// Twice what is left: one alone gets two thirds of it.
    Twice,
}

impl Portion {
    /// How much one may hold with `left` left.
    #[must_use]
    pub fn of(self, left: usize) -> usize {
        let half = left.checked_div(2).unwrap_or(0);
        match self {
            Self::Half => half,
            Self::Same => left,
            Self::HalfMore => left.saturating_add(half),
            Self::Twice => left.saturating_mul(2),
        }
    }
}

/// Room for so many, bytes or whatever else, which those named by a `K` share.
#[derive(Debug)]
pub struct Store<K>(Arc<Mutex<Stored<K>>>);

/// Another handle of the same room.
impl<K> Clone for Store<K> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

#[derive(Debug)]
struct Stored<K> {
    most: usize,
    held: usize,
    taken: Taken<K>,
}

/// The store has no room for more of whom it was for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Full;

impl<K: Ord + Copy> Store<K> {
    /// Room for `most`.
    #[must_use]
    pub fn of(most: usize) -> Self {
        Self(Arc::new(Mutex::new(Stored {
            most,
            held: 0,
            taken: Taken::default(),
        })))
    }

    /// Makes it room for `most`. What it holds beyond that it keeps.
    pub fn allow(&self, most: usize) {
        self.0.lock().most = most;
    }

    /// How many it holds.
    #[must_use]
    pub fn held(&self) -> usize {
        self.0.lock().held
    }

    /// Nothing yet, for `whom`, who may hold `portion` in all.
    #[must_use]
    pub fn load(&self, whom: K, portion: Portion) -> Load<K> {
        Load {
            store: self.clone(),
            whom,
            portion,
            held: 0,
        }
    }
}

impl<K: Ord + Copy> Stored<K> {
    /// Holds `more` for `whom`, who may hold `portion`.
    fn take(&mut self, (whom, portion): (K, Portion), more: usize) -> Result<(), Full> {
        let held = self.held.saturating_add(more);
        let left = self.most.checked_sub(held).ok_or(Full)?;
        if self.taken.by(&whom).saturating_add(more) > portion.of(left) {
            return Err(Full);
        }
        self.held = held;
        self.taken.add(whom, more);
        Ok(())
    }

    fn give_back(&mut self, whom: K, less: usize) {
        self.held = self.held.saturating_sub(less);
        self.taken.remove(whom, less);
    }
}

/// What a [`Store`] holds for one of those that share it, until it is
/// dropped.
#[derive(Debug)]
pub struct Load<K: Ord + Copy> {
    store: Store<K>,
    whom: K,
    portion: Portion,
    held: usize,
}

impl<K: Ord + Copy> Load<K> {
    /// How many it holds.
    #[must_use]
    pub const fn held(&self) -> usize {
        self.held
    }

    /// Nothing yet, for the same one, of the same store.
    #[must_use]
    pub fn another(&self) -> Self {
        self.store.load(self.whom, self.portion)
    }

    /// Holds `many` from now on, instead of what it held.
    ///
    /// # Errors
    ///
    /// When the store has no room for that: it holds what it held.
    pub fn hold(&mut self, many: usize) -> Result<(), Full> {
        if let Some(more) = many.checked_sub(self.held).filter(|more| *more > 0) {
            let whom = (self.whom, self.portion);
            self.store.0.lock().take(whom, more)?;
        } else {
            let less = self.held.saturating_sub(many);
            self.store.0.lock().give_back(self.whom, less);
        }
        self.held = many;
        Ok(())
    }
}

impl<K: Ord + Copy> Drop for Load<K> {
    fn drop(&mut self) {
        let _less = self.hold(0);
    }
}

/// Holds something for one of those that share it, whoever they are, until it
/// is dropped.
pub trait Hold: Debug + Send {
    /// Holds `many` from now on, instead of what it held.
    ///
    /// # Errors
    ///
    /// When there is no room for that: it holds what it held.
    fn reserve(&mut self, many: usize) -> Result<(), Full>;

    /// Nothing yet, for the same one, of what the same share.
    fn beside(&self) -> Box<dyn Hold>;
}

impl<K: Ord + Copy + Debug + Send + 'static> Hold for Load<K> {
    fn reserve(&mut self, many: usize) -> Result<(), Full> {
        self.hold(many)
    }

    fn beside(&self) -> Box<dyn Hold> {
        Box::new(self.another())
    }
}

#[cfg(test)]
mod tests {
    use super::{Full, Load, Portion, Store, Taken};

    /// The most that `load` can hold.
    fn most(load: &mut Load<u8>) -> usize {
        let more = (0..=10_000).take_while(|bytes| load.hold(*bytes).is_ok());
        more.last().unwrap()
    }

    //= docs/protection.md#memory-for-requests
    //# **Who holds much leaves as much again.** Those from one address or
    //# network hold at most half of what is left
    #[test]
    fn whoever_holds_much_leaves_as_much_again() {
        let store = Store::of(900);
        let mut first = store.load(1, Portion::Half);
        assert_eq!(most(&mut first), 300, "a third");
        assert_eq!(first.hold(301), Err(Full));
        let mut again = store.load(1, Portion::Half);
        assert_eq!(again.hold(1), Err(Full), "in all");
        assert_eq!(store.held(), 300, "it holds what it held");

        let mut others: Vec<_> = (2..=10)
            .map(|whom| store.load(whom, Portion::Half))
            .collect();
        for other in &mut others {
            assert!(most(other) > 0, "some is left to each");
        }
        drop(others);
        first.hold(100).unwrap();
        again.hold(200).unwrap();
        drop((first, again));
        assert_eq!(store.held(), 0, "all is given back");
        assert!(store.0.lock().taken.is_empty());
    }

    //= docs/protection.md#writes-that-wait-for-a-committee
    //# **Who holds much leaves as much again.** Those who write to one
    //# space hold at most as much as they leave to others
    #[test]
    fn one_may_hold_as_much_as_it_leaves() {
        let store = Store::of(900);
        let mut one = store.load(0, Portion::Same);
        assert_eq!(most(&mut one), 450);
        assert_eq!(most(&mut store.load(1, Portion::Half)), 150);
        store.allow(600);
        assert_eq!(one.hold(451), Err(Full));
        assert_eq!(one.hold(450), Ok(()), "it keeps what it has");
        one.hold(200).unwrap();
        assert_eq!(most(&mut one), 300);
    }

    #[test]
    fn another_load_is_of_the_same_one() {
        let store = Store::of(900);
        let mut one = store.load(1, Portion::Half);
        one.hold(200).unwrap();
        let mut another = one.another();
        assert_eq!((one.held(), another.held()), (200, 0));
        assert_eq!(most(&mut another), 100, "a third in all");
        assert_eq!((one.held(), another.held()), (200, 100));
        drop(one);
        assert_eq!(most(&mut another), 300);
    }

    #[test]
    fn one_may_hold_more_than_it_leaves() {
        for (portion, held) in [(Portion::HalfMore, 540), (Portion::Twice, 600)] {
            assert_eq!(most(&mut Store::of(900).load(0, portion)), held);
        }
    }

    #[test]
    fn whoever_gave_all_back_is_forgotten() {
        let mut taken = Taken::default();
        taken.add("a", 2);
        taken.add("a", 1);
        taken.remove("a", 1);
        assert_eq!((taken.by(&"a"), taken.by(&"b")), (2, 0));
        assert!(!taken.is_empty());
        taken.remove("a", 2);
        assert!(taken.is_empty());
    }
}
