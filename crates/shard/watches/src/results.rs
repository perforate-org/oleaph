//! Results that are kept until something they were made from changes, and
//! which of them make room for others.
//!
//! What is dear to make, small and often asked for stays longest, by GDSF
//! (Cherkasova, "Improving WWW proxies performance with Greedy-Dual-Size-
//! Frequency caching policy", 1998): a result is worth its uses times what it
//! cost for each byte, on top of what the last that made room was worth. So one
//! that nobody asks for any more goes in the end, however dear it was.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use oleaph_storage::{Deadline, Version};

use crate::index::WatchId;
use crate::reads::Reads;

/// The bytes that the results of a shard take at most.
const MOST_BYTES: usize = 67_108_864;

/// The bytes that one result takes at most.
const MOST_RESULT: usize = 1_048_576;

/// The share of the room that one owner has while others want some too: one
/// in this many.
const SHARE: usize = 2;

/// How much finer a [`Worth`] is than one unit of fuel for a byte.
const FINE: u128 = 1024;

/// What a result is a result of: whose it is, and which of its results.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Name {
    owner: Arc<[u8]>,
    question: Arc<[u8]>,
}

impl Name {
    /// That of `question`, as `owner` asks it. Two versions of an app are two
    /// owners.
    pub(crate) fn new(owner: impl Into<Arc<[u8]>>, question: impl Into<Arc<[u8]>>) -> Self {
        Self {
            owner: owner.into(),
            question: question.into(),
        }
    }

    /// What there is in `owners` of the owner.
    fn owned<'a>(&self, owners: &'a mut Owners) -> Option<&'a mut Owned> {
        owners.get_mut(&self.owner)
    }

    /// The same, which is nothing yet if there is none.
    fn owning<'a>(&self, owners: &'a mut Owners) -> &'a mut Owned {
        owners.entry(Arc::clone(&self.owner)).or_default()
    }

    /// Forgets the owner in `owners`.
    fn disown(&self, owners: &mut Owners) {
        let _gone = owners.remove(&self.owner);
    }

    fn size(&self) -> usize {
        self.owner.len().saturating_add(self.question.len())
    }
}

/// A result, and all that says for whom it is right.
#[derive(Debug, Clone)]
pub(crate) struct Made {
    /// What it came to.
    result: Arc<[u8]>,
    /// The version it was made on.
    at: Version,
    /// The moment it was made for.
    since: Deadline,
    /// When the first of the values it was made from goes, if any does.
    until: Option<Deadline>,
    /// The fuel that making it burned.
    cost: u64,
}

impl Made {
    /// `result`, which burned `cost` to make on what is seen at the version
    /// `at` and the moment `since`.
    pub(crate) const fn new(
        result: Arc<[u8]>,
        (at, since): (Version, Deadline),
        cost: u64,
    ) -> Self {
        Self {
            result,
            at,
            since,
            until: None,
            cost,
        }
    }

    /// The same, which stands only until `until` if that is a moment.
    pub(crate) fn until(self, until: Option<Deadline>) -> Self {
        Self { until, ..self }
    }

    /// What it came to.
    pub(crate) fn into_result(self) -> Arc<[u8]> {
        self.result
    }

    /// When the first of the values it was made from goes, if any does.
    pub(crate) const fn ends(&self) -> Option<Deadline> {
        self.until
    }

    /// The version it was made on.
    pub(crate) const fn at(&self) -> Version {
        self.at
    }

    /// Whether one that sees just the version `at`, and the moment `now`, finds
    /// the same, whatever changed since.
    pub(crate) fn is_of(&self, at: Version, now: Deadline) -> bool {
        self.at == at && self.stands(at, now)
    }

    /// Whether one that sees the version `at` and the moment `now` finds the
    /// same, if nothing that it was made from has changed since.
    fn stands(&self, at: Version, now: Deadline) -> bool {
        let is_gone = self.until.is_some_and(|until| until.has_passed(now));
        self.at <= at && self.since <= now && !is_gone
    }
}

/// How dear it is to let go of a result: the least goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
struct Worth(u128);

#[derive(Debug)]
struct Kept {
    name: Name,
    made: Made,
    reads: Arc<Reads>,
    uses: u64,
    worth: Worth,
    size: usize,
}

/// The results of one owner.
#[derive(Debug, Default)]
struct Owned {
    /// By what they are worth.
    order: BTreeSet<(Worth, WatchId)>,
    size: usize,
}

/// The results of each owner.
type Owners = BTreeMap<Arc<[u8]>, Owned>;

/// The results that a shard keeps.
#[derive(Debug, Default)]
pub(crate) struct Results {
    ids: HashMap<Name, WatchId>,
    kept: HashMap<WatchId, Kept>,
    owners: Owners,
    size: usize,
    /// What the last that made room was worth.
    aged: Worth,
}

impl Results {
    pub(crate) fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// About how many bytes they take.
    #[cfg(test)]
    pub(crate) const fn taken(&self) -> usize {
        self.size
    }

    /// The result of `name` for one that sees the version `at` and the moment
    /// `now`.
    /// `seen` is told what it was made from.
    pub(crate) fn find(
        &mut self,
        name: &Name,
        (at, now): (Version, Deadline),
        seen: impl FnOnce(&Reads, &Made),
    ) -> Option<Made> {
        let id = *self.ids.get(name)?;
        let aged = self.aged;
        let kept = self.kept.get_mut(&id)?;
        if !kept.made.stands(at, now) {
            return None;
        }
        let made = kept.made.clone();
        seen(&kept.reads, &made);
        let owned = name.owned(&mut self.owners)?;
        let _was = owned.order.remove(&(kept.worth, id));
        kept.uses = kept.uses.saturating_add(1);
        kept.worth = worth(aged, kept);
        let _new = owned.order.insert((kept.worth, id));
        Some(made)
    }

    /// The room that `made` takes under `name`, made from `reads`: `None` when
    /// that is more than one result may take.
    pub(crate) fn room(name: &Name, made: &Made, reads: &Reads) -> Option<usize> {
        let size = size_of::<Kept>()
            .saturating_add(name.size())
            .saturating_add(made.result.len())
            .saturating_add(reads.room());
        (size <= MOST_RESULT).then_some(size)
    }

    /// Keeps `made` as `id`, which takes `size`. Whoever calls has made room,
    /// and let go of another of that name.
    pub(crate) fn keep(
        &mut self,
        id: WatchId,
        (name, made): (Name, Made),
        reads: Arc<Reads>,
        size: usize,
    ) {
        let mut kept = Kept {
            name,
            made,
            reads,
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

    /// The one of `name`, right or not.
    pub(crate) fn id(&self, name: &Name) -> Option<WatchId> {
        self.ids.get(name).copied()
    }

    /// Whether that of `name` is as late as `made`, and stands for as long.
    pub(crate) fn has_later(&self, name: &Name, made: &Made) -> bool {
        let kept = self.ids.get(name).and_then(|id| self.kept.get(id));
        kept.is_some_and(|kept| (kept.made.at, kept.made.since) >= (made.at, made.since))
    }

    /// Which one is to go for `size` more of `name`'s owner to fit; `None` when
    /// there is room.
    pub(crate) fn crowded(&mut self, name: &Name, size: usize) -> Option<WatchId> {
        if self.size.saturating_add(size) <= MOST_BYTES {
            return None;
        }
        let share = MOST_BYTES.div_euclid(SHARE);
        let own = name.owned(&mut self.owners);
        let own = own.map(|owned| &*owned);
        let own = own.filter(|owned| owned.size.saturating_add(size) > share);
        let least = |owned: &Owned| owned.order.first().copied();
        let (worth, id) = own
            .and_then(least)
            .or_else(|| self.owners.values().filter_map(least).min())?;
        self.aged = self.aged.max(worth);
        Some(id)
    }

    /// Lets go of `id`, and tells what it was made from.
    pub(crate) fn let_go(&mut self, id: WatchId) -> Option<Arc<Reads>> {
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
        Some(kept.reads)
    }
}

/// What `kept` is worth now that the last to make room was worth `aged`.
fn worth(aged: Worth, kept: &Kept) -> Worth {
    let size = u128::try_from(kept.size).unwrap_or(u128::MAX).max(1);
    let dear = u128::from(kept.made.cost.max(1))
        .saturating_mul(u128::from(kept.uses))
        .saturating_mul(FINE);
    Worth(aged.0.saturating_add(dear.div_euclid(size)))
}

#[cfg(test)]
mod tests;
