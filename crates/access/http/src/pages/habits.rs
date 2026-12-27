//! Which pages an app lets the node keep, as far as it has seen.

use std::hash::{BuildHasher as _, RandomState};
use std::sync::atomic::{AtomicBool, Ordering};

use oleaph_shard::NamespaceId;

use super::page::Drawn;
use super::slot::Expected;
use crate::asked::Kind;

/// How many habits are told apart.
const HABITS: usize = 4096;

/// Whether the last page of each [`Kind`] in a namespace that was drawn to keep could be.
///
/// It is a guess, as a processor's of a branch: kinds may share a place, and
/// one may come to pages of both sorts. A wrong one costs a drawing and
/// never a wrong answer, so it takes no more room however many there are.
#[derive(Debug)]
pub(crate) struct Habits {
    kept: Box<[AtomicBool]>,
    /// Keyed at random, so that nobody can choose addresses that spoil the
    /// guesses for another's.
    hasher: RandomState,
}

impl Default for Habits {
    fn default() -> Self {
        Self {
            kept: (0..HABITS).map(|_| AtomicBool::new(false)).collect(),
            hasher: RandomState::new(),
        }
    }
}

impl Habits {
    /// What is to be expected of a page of `kind`.
    pub(super) fn expected(&self, kind: &(NamespaceId, Kind<'_>)) -> Expected {
        let kept = self.place(kind);
        if kept.is_some_and(|kept| kept.load(Ordering::Relaxed)) {
            Expected::Kept
        } else {
            Expected::Unknown
        }
    }

    /// Notes what drawing a page of `kind` to keep came to.
    pub(super) fn learn(&self, kind: &(NamespaceId, Kind<'_>), drawn: &Drawn) {
        let may = match drawn {
            Drawn::Page(_) => true,
            Drawn::Passing(_) => false,
            // It tells nothing of pages that are drawn.
            Drawn::Failed(_) => return,
        };
        if let Some(kept) = self.place(kind) {
            kept.store(may, Ordering::Relaxed);
        }
    }

    fn place(&self, kind: &(NamespaceId, Kind<'_>)) -> Option<&AtomicBool> {
        let places = u64::try_from(self.kept.len()).ok()?;
        let place = self.hasher.hash_one(kind).checked_rem(places)?;
        self.kept.get(usize::try_from(place).ok()?)
    }
}
