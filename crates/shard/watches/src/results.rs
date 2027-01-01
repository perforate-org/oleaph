//! Results that are kept until something they were made from changes.

use std::sync::Arc;

use blake3::Hash;
use oleaph_storage::{Deadline, Version};

pub(crate) use self::origin::{Origin, Other};
use crate::index::WatchId;
use crate::reads::Recorded;
use crate::room::{Name, Room};

mod origin;
pub(crate) mod underway;

/// The bytes that the results of a shard take at most.
const MOST_BYTES: usize = 67_108_864;

/// The bytes that one result takes at most.
const MOST_RESULT: usize = 1_048_576;

/// A result, and all that says for whom it is right.
#[derive(Debug, Clone)]
pub(crate) struct Made {
    /// What it came to.
    result: Arc<[u8]>,
    /// The hash of that, by which one that was made from it knows it again.
    came: Hash,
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
    pub(crate) fn new(result: Arc<[u8]>, (at, since): (Version, Deadline), cost: u64) -> Self {
        Self {
            came: blake3::hash(&result),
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

/// What is known of a result for one who asks.
#[derive(Debug)]
pub(crate) enum Look {
    /// It is there, and this is it.
    Stands(Made),
    /// It is there, and stands if the result for this question, which is not,
    /// comes to what it came to before.
    First(Arc<[u8]>),
    /// It is not there.
    Gone,
}

/// How deep one result is made from another at most for a look at them.
const DEEPEST: u8 = 8;

/// The results that a shard keeps, each with what it was made from.
#[derive(Debug)]
pub(crate) struct Results(Room<WatchId, (Made, Arc<Origin>)>);

impl Default for Results {
    fn default() -> Self {
        Self(Room::new(MOST_BYTES))
    }
}

impl Results {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// About how many bytes they take.
    #[cfg(test)]
    pub(crate) const fn taken(&self) -> usize {
        self.0.taken()
    }

    /// What is known of the result of `name` for one that sees the version and the
    /// moment `seen`, and what fell, which whoever calls lets go of. What was read
    /// for one that stands, and for those that it was made from, is added to
    /// `read`.
    pub(crate) fn look(
        &mut self,
        name: &Name,
        seen: (Version, Deadline),
        read: Option<&mut Recorded>,
    ) -> (Look, Vec<WatchId>) {
        let mut looking = Looking {
            seen,
            read,
            fell: Vec::new(),
        };
        let look = looking.at(self, name, DEEPEST);
        (look, looking.fell)
    }

    /// The room that `made` takes under `name`, made from `origin`: `None` when
    /// that is more than one result may take.
    pub(crate) fn room(name: &Name, made: &Made, origin: &Origin) -> Option<usize> {
        let size = made.result.len().saturating_add(origin.room());
        let size = Room::<WatchId, (Made, Arc<Origin>)>::room(name, size);
        (size <= MOST_RESULT).then_some(size)
    }

    /// Keeps `made` as `id`, which takes `size`. Whoever calls has made room,
    /// and let go of another of that name.
    pub(crate) fn keep(
        &mut self,
        id: WatchId,
        (name, made): (Name, Made),
        origin: Arc<Origin>,
        size: usize,
    ) {
        let cost = made.cost;
        self.0.keep(id, (name, (made, origin)), (size, cost));
    }

    /// The one of `name`, right or not.
    pub(crate) fn id(&self, name: &Name) -> Option<WatchId> {
        self.0.get(name).map(|(id, _)| id)
    }

    /// Whether that of `name` is as late as `made`, and stands for as long.
    pub(crate) fn has_later(&self, name: &Name, made: &Made) -> bool {
        let kept = self.0.get(name);
        kept.is_some_and(|(_, (kept, _))| (kept.at, kept.since) >= (made.at, made.since))
    }

    /// Which one is to go for `size` more of `name`'s owner to fit; `None` when
    /// there is room.
    pub(crate) fn crowded(&mut self, name: &Name, size: usize) -> Option<WatchId> {
        self.0.crowded(name, size)
    }

    /// Lets go of `id`, and tells what it was made from.
    pub(crate) fn let_go(&mut self, id: WatchId) -> Option<Arc<Origin>> {
        self.0.let_go(id).map(|(_, origin)| origin)
    }
}

/// A look at the results, for one that sees a version and a moment.
struct Looking<'read> {
    seen: (Version, Deadline),
    /// What was read for those that stand, if someone wants to know.
    read: Option<&'read mut Recorded>,
    /// Those that were made from others which came to something else since.
    fell: Vec<WatchId>,
}

impl Looking<'_> {
    /// At that of `name` in `results`, and no more than `deep` beneath it.
    fn at(&mut self, results: &mut Results, name: &Name, deep: u8) -> Look {
        let (at, now) = self.seen;
        let found = results.0.find(name, |id, (made, origin)| {
            let found = || (id, made.clone(), Arc::clone(origin));
            made.stands(at, now).then(found)
        });
        let Some((id, made, origin)) = found else {
            return Look::Gone;
        };
        for (beneath, other) in origin.others(name) {
            let deep = deep.checked_sub(1);
            let look = deep.map_or(Look::Gone, |deep| self.at(results, &beneath, deep));
            match look {
                Look::Stands(another) if other.is(&another) => {}
                Look::Stands(_) => {
                    self.fell.push(id);
                    return Look::Gone;
                }
                Look::First(_) | Look::Gone => return Look::First(Arc::clone(other.question())),
            }
        }
        if let Some(read) = &mut self.read {
            read.add(origin.reads(), made.ends());
        }
        Look::Stands(made)
    }
}

#[cfg(test)]
mod tests;
