//! What a result was made from.

use std::sync::Arc;

use blake3::Hash;
use oleaph_storage::Version;

use super::Made;
use crate::index::{Lookers, WatchId};
use crate::reads::Reads;
use crate::recent::Recent;
use crate::room::Name;

/// What a result was made from: what was read for it, and the other results
/// that were asked for. What those were made from is not in here: it may change,
/// and the result still stands if they come to the same.
#[derive(Debug, Clone, Default)]
pub(crate) struct Origin {
    reads: Reads,
    /// In the order that they were asked for: what came of one may have
    /// decided whether the next was.
    others: Box<[Other]>,
}

/// Another result that one was made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Other {
    question: Arc<[u8]>,
    /// What it came to.
    came: Hash,
}

impl Other {
    /// What `made` came to, for `question`.
    pub(crate) const fn new(question: Arc<[u8]>, made: &Made) -> Self {
        Self {
            question,
            came: made.came,
        }
    }

    /// What was asked for.
    pub(crate) const fn question(&self) -> &Arc<[u8]> {
        &self.question
    }

    /// The name that it has beside `name`.
    fn beside(&self, name: &Name) -> Name {
        name.beside(Arc::clone(&self.question))
    }

    /// About how many bytes it takes.
    fn room(&self) -> usize {
        size_of::<Self>().saturating_add(self.question.len())
    }

    /// Whether `made` came to the same.
    pub(super) fn is(&self, made: &Made) -> bool {
        self.came == made.came
    }
}

impl Origin {
    pub(crate) fn new(reads: Reads, others: Vec<Other>) -> Self {
        Self {
            reads,
            others: others.into(),
        }
    }

    /// What was read for it.
    pub(crate) const fn reads(&self) -> &Reads {
        &self.reads
    }

    /// Adds what was read for it to `reads`.
    pub(crate) fn add_to(&self, reads: &mut Reads) {
        reads.add(&self.reads);
    }

    /// Whether some change since `at`, of those that `recent` has, may have
    /// changed what was read for it.
    pub(crate) fn has_changed(&self, recent: &Recent, at: Version) -> bool {
        recent.changed(&self.reads, at, |_| false)
    }

    /// Has `lookers` find the result `id`, which was made from this, by what was
    /// read for it.
    pub(crate) fn enter(&self, id: WatchId, lookers: &mut Lookers) {
        lookers.add(id, &self.reads);
    }

    /// Takes it out of them.
    pub(crate) fn leave(&self, id: WatchId, lookers: &mut Lookers) {
        lookers.remove(id, &self.reads);
    }

    /// The other results, each by the name that it has beside `name`, that of
    /// the one that was made from them.
    pub(super) fn others(&self, name: &Name) -> impl Iterator<Item = (Name, &Other)> {
        let others = self.others.iter();
        others.map(move |other| (other.beside(name), other))
    }

    /// Whether it was made from no other.
    pub(crate) const fn is_alone(&self) -> bool {
        self.others.is_empty()
    }

    /// About how many bytes it takes, in the indexes too.
    pub(super) fn room(&self) -> usize {
        let others = self.others.iter().map(Other::room);
        others.fold(self.reads.room(), usize::saturating_add)
    }
}
