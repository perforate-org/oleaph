//! What is kept in a room of a size, and which of it makes room for others.
//!
//! What is dear to make, small and often asked for stays longest, by GDSF
//! (Cherkasova, "Improving WWW proxies performance with Greedy-Dual-Size-
//! Frequency caching policy", 1998): a thing is worth its uses times what it
//! cost for each byte, on top of what the last that made room was worth. So one
//! that nobody asks for any more goes in the end, however dear it was.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::Arc;

/// The share of the room that one owner has while others want some too: one
/// in this many.
pub(crate) const SHARE: usize = 2;

/// How much finer a [`Worth`] is than one unit of cost for a byte.
const FINE: u128 = 1024;

/// What a thing is known by: whose it is, and which of theirs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name {
    owner: Arc<[u8]>,
    question: Arc<[u8]>,
}

impl Name {
    /// That of `question`, as `owner` asks it. Two versions of an app are two
    /// owners.
    #[must_use]
    pub fn new(owner: impl Into<Arc<[u8]>>, question: impl Into<Arc<[u8]>>) -> Self {
        Self {
            owner: owner.into(),
            question: question.into(),
        }
    }

    /// That of `question`, as the same owner asks it.
    pub(crate) fn beside(&self, question: Arc<[u8]>) -> Self {
        Self {
            owner: Arc::clone(&self.owner),
            question,
        }
    }

    /// What is asked.
    pub(crate) fn question(&self) -> Arc<[u8]> {
        Arc::clone(&self.question)
    }

    /// The bytes that it takes.
    #[must_use]
    pub fn size(&self) -> usize {
        self.owner.len().saturating_add(self.question.len())
    }

    /// What there is in `owners` of the owner.
    fn owned<'a, I>(&self, owners: &'a mut Owners<I>) -> Option<&'a mut Owned<I>> {
        owners.get_mut(&self.owner)
    }

    /// The same, which is nothing yet if there is none.
    fn owning<'a, I>(&self, owners: &'a mut Owners<I>) -> &'a mut Owned<I> {
        owners.entry(Arc::clone(&self.owner)).or_default()
    }

    /// Forgets the owner in `owners`.
    fn disown<I>(&self, owners: &mut Owners<I>) {
        let _gone = owners.remove(&self.owner);
    }
}

/// How dear it is to let go of a thing: the least goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
struct Worth(u128);

#[derive(Debug)]
struct Kept<T> {
    name: Name,
    thing: T,
    cost: u64,
    uses: u64,
    worth: Worth,
    size: usize,
}

/// What one owner has.
#[derive(Debug)]
struct Owned<I> {
    /// By what each is worth.
    order: BTreeSet<(Worth, I)>,
    size: usize,
}

impl<I> Default for Owned<I> {
    fn default() -> Self {
        Self {
            order: BTreeSet::new(),
            size: 0,
        }
    }
}

/// What each owner has.
type Owners<I> = BTreeMap<Arc<[u8]>, Owned<I>>;

/// Things that are kept under names, each told from all others there ever were
/// by an `I`.
#[derive(Debug)]
pub struct Room<I, T> {
    ids: HashMap<Name, I>,
    kept: HashMap<I, Kept<T>>,
    owners: Owners<I>,
    size: usize,
    /// The bytes that all take at most.
    most: usize,
    /// What the last that made room was worth.
    aged: Worth,
}

impl<I: Copy + Ord + Hash, T> Room<I, T> {
    /// One for `most` bytes, with nothing in it.
    #[must_use]
    pub fn new(most: usize) -> Self {
        Self {
            ids: HashMap::new(),
            kept: HashMap::new(),
            owners: Owners::new(),
            size: 0,
            most,
            aged: Worth::default(),
        }
    }

    /// Whether nothing is in it.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// About how many bytes all take.
    #[cfg(test)]
    pub(crate) const fn taken(&self) -> usize {
        self.size
    }

    /// How many have something in it.
    #[cfg(test)]
    pub(crate) fn owners(&self) -> usize {
        self.owners.len()
    }

    /// The one of `name`.
    #[must_use]
    pub fn get(&self, name: &Name) -> Option<(I, &T)> {
        let id = *self.ids.get(name)?;
        Some((id, &self.kept.get(&id)?.thing))
    }

    /// What `find` finds in the one of `name`, which is a use of it if that is
    /// something.
    pub fn find<R>(&mut self, name: &Name, find: impl FnOnce(I, &T) -> Option<R>) -> Option<R> {
        let id = *self.ids.get(name)?;
        let aged = self.aged;
        let kept = self.kept.get_mut(&id)?;
        let found = find(id, &kept.thing)?;
        let owned = name.owned(&mut self.owners)?;
        let _was = owned.order.remove(&(kept.worth, id));
        kept.uses = kept.uses.saturating_add(1);
        kept.worth = worth(aged, kept);
        let _new = owned.order.insert((kept.worth, id));
        Some(found)
    }

    /// The bytes that something of `size` takes under `name`.
    #[must_use]
    pub fn room(name: &Name, size: usize) -> usize {
        size_of::<Kept<T>>()
            .saturating_add(name.size())
            .saturating_add(size)
    }

    /// Keeps `thing`, which was made at `cost`, as `id`. It takes `size`.
    /// Whoever calls has made room ([`Room::crowded`]), and let go of another
    /// of that name.
    pub fn keep(&mut self, id: I, (name, thing): (Name, T), (size, cost): (usize, u64)) {
        let mut kept = Kept {
            name,
            thing,
            cost,
            uses: 1,
            worth: Worth::default(),
            size,
        };
        kept.worth = worth(self.aged, &kept);
        let owned = kept.name.owning(&mut self.owners);
        let _new = owned.order.insert((kept.worth, id));
        owned.size = owned.size.saturating_add(size);
        self.size = self.size.saturating_add(size);
        let _former = self.ids.insert(kept.name.clone(), id);
        let _none = self.kept.insert(id, kept);
    }

    /// Which one is to go for `size` more of `name`'s owner to fit; `None` when
    /// there is room.
    pub fn crowded(&mut self, name: &Name, size: usize) -> Option<I> {
        if self.size.saturating_add(size) <= self.most {
            return None;
        }
        let share = self.most.div_euclid(SHARE);
        let own = name.owned(&mut self.owners);
        let own = own.map(|owned| &*owned);
        let own = own.filter(|owned| owned.size.saturating_add(size) > share);
        let least = |owned: &Owned<I>| owned.order.first().copied();
        let (worth, id) = own
            .and_then(least)
            .or_else(|| self.owners.values().filter_map(least).min())?;
        self.aged = self.aged.max(worth);
        Some(id)
    }

    /// Lets go of `id`.
    pub fn let_go(&mut self, id: I) -> Option<T> {
        let kept = self.kept.remove(&id)?;
        let _id = self.ids.remove(&kept.name);
        self.size = self.size.saturating_sub(kept.size);
        if let Some(owned) = kept.name.owned(&mut self.owners) {
            let _was = owned.order.remove(&(kept.worth, id));
            owned.size = owned.size.saturating_sub(kept.size);
            if owned.order.is_empty() {
                kept.name.disown(&mut self.owners);
            }
        }
        Some(kept.thing)
    }
}

/// What `kept` is worth now that the last to make room was worth `aged`.
fn worth<T>(aged: Worth, kept: &Kept<T>) -> Worth {
    let size = u128::try_from(kept.size).unwrap_or(u128::MAX).max(1);
    let dear = u128::from(kept.cost.max(1))
        .saturating_mul(u128::from(kept.uses))
        .saturating_mul(FINE);
    Worth(aged.0.saturating_add(dear.div_euclid(size)))
}
