//! Which pages an app lets the node keep, as far as it has seen.

use std::hash::{BuildHasher as _, RandomState};
use std::sync::atomic::{AtomicU8, Ordering};

use oleaph_shard::SpaceId;

use super::page::Drawn;
use super::slot::Expected;
use crate::asked::Kind;

/// How many habits are told apart.
const HABITS: usize = 4096;

/// How a page is drawn to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// As any request is answered: it names what it may be kept while.
    Plain,
    /// With all that is read watched.
    Watched,
}

/// What came of the last page that was drawn to keep, or for whoever asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Habit {
    /// It could not be kept, or there was none.
    Passing,
    /// It could be.
    Kept,
    /// It could be, as what it read is watched.
    Watched,
    /// It could be if that were.
    Unwatched,
}

impl Habit {
    const fn number(self) -> u8 {
        match self {
            Self::Passing => 0,
            Self::Kept => 1,
            Self::Watched => 2,
            Self::Unwatched => 3,
        }
    }

    const fn of(number: u8) -> Self {
        match number {
            1 => Self::Kept,
            2 => Self::Watched,
            3 => Self::Unwatched,
            _ => Self::Passing,
        }
    }
}

/// What became of the last page of each [`Kind`] in a space.
///
/// It is a guess, as a processor's of a branch: kinds may share a place, and
/// one may come to pages of both sorts. A wrong one costs a drawing and
/// never a wrong answer, so it takes no more room however many there are.
#[derive(Debug)]
pub(crate) struct Habits {
    kept: Box<[AtomicU8]>,
    /// Keyed at random, so that nobody can choose addresses that spoil the
    /// guesses for another's.
    hasher: RandomState,
}

impl Default for Habits {
    fn default() -> Self {
        Self {
            kept: (0..HABITS)
                .map(|_| AtomicU8::new(Habit::Passing.number()))
                .collect(),
            hasher: RandomState::new(),
        }
    }
}

impl Habits {
    /// What is to be expected of a page of `kind`.
    pub(super) fn expected(&self, kind: &(SpaceId, Kind<'_>)) -> Expected {
        match self.last(kind) {
            Habit::Kept | Habit::Watched => Expected::Kept,
            Habit::Passing | Habit::Unwatched => Expected::Unknown,
        }
    }

    /// How a page of `kind` is to be drawn to keep.
    pub(super) fn way(&self, kind: &(SpaceId, Kind<'_>)) -> Way {
        match self.last(kind) {
            Habit::Passing | Habit::Kept => Way::Plain,
            Habit::Watched | Habit::Unwatched => Way::Watched,
        }
    }

    fn last(&self, kind: &(SpaceId, Kind<'_>)) -> Habit {
        let place = self.place(kind);
        place.map_or(Habit::Passing, |place| {
            Habit::of(place.load(Ordering::Relaxed))
        })
    }

    /// Notes what drawing a page of `kind` came to.
    pub(super) fn learn(&self, kind: &(SpaceId, Kind<'_>), drawn: &Drawn) {
        let habit = match drawn {
            Drawn::Page(page) if page.is_of_this_run() => Habit::Watched,
            Drawn::Page(_) => Habit::Kept,
            Drawn::Unwatched(_) => Habit::Unwatched,
            Drawn::Passing(_) => Habit::Passing,
            // It tells nothing of pages that are drawn.
            Drawn::Failed(_) => return,
        };
        if let Some(place) = self.place(kind) {
            place.store(habit.number(), Ordering::Relaxed);
        }
    }

    fn place(&self, kind: &(SpaceId, Kind<'_>)) -> Option<&AtomicU8> {
        let places = u64::try_from(self.kept.len()).ok()?;
        let place = self.hasher.hash_one(kind).checked_rem(places)?;
        self.kept.get(usize::try_from(place).ok()?)
    }
}
