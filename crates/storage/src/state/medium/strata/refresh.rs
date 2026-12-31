//! A checkpoint's keys, put into pages on a copy while the keys go on
//! changing.

use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::Order;
use oleaph_cow::CowMap;

use super::IN_MEMORY;
use super::changed::{Changed, Held, Since, Took};
use crate::state::medium::{History, Keys as _, Memory, Paged, PagedError, Sure as _};

/// Which refresh the keys in memory wait for: those of one share it.
#[derive(Debug, Clone, Default)]
pub(super) struct Ticket(Arc<()>);

impl PartialEq for Ticket {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A copy of keys kept in memory over pages, to bring its pages up to date.
///
/// It holds them as they were when
/// [`Medium::refresh`](super::Medium::refresh) took it. What changed of them
/// goes into its pages on any thread, without a lock on the keys; then the
/// keys [adopt](super::Medium::adopt) its pages.
#[derive(Debug)]
#[must_use]
pub struct Refresh {
    pages: Paged,
    memory: Memory,
    changed: Changed,
    ticket: Ticket,
}

impl Refresh {
    pub(super) fn new((pages, memory, changed): (Paged, Memory, Changed), ticket: Ticket) -> Self {
        Self {
            pages,
            memory,
            changed,
            ticket,
        }
    }

    /// Has the pages hold every key as memory does.
    ///
    /// # Errors
    ///
    /// When the pages cannot be read, or keep a key.
    pub fn run(self) -> Result<Refreshed, PagedError> {
        let Self {
            mut pages,
            memory,
            changed,
            ticket,
        } = self;
        let mut kept = CowMap::default();
        let everywhere = (Bound::Unbounded, Bound::Unbounded);
        for (key, held) in changed.walk(Order::Ascending, everywhere) {
            if changed.is_kept(key) {
                kept.update(key, |kept| *kept = held.whole().into_owned());
                continue;
            }
            let versions = memory.versions(key, IN_MEMORY).sure();
            let versions = versions.map(History::into_versions);
            pages.set(key, versions.as_deref())?;
            let holds = versions.map_or(Held::Nothing, |versions| Held::of(key, &versions));
            kept.update(key, |kept| *kept = holds);
        }
        if let Some(from) = changed.from() {
            for record in memory.range(Bound::Included(from), Bound::Unbounded, IN_MEMORY) {
                let (key, versions) = record.sure();
                pages.set(&key, Some(&versions.into_versions()))?;
            }
        }
        Ok(Refreshed {
            pages,
            took: Took::new(kept),
            ticket,
        })
    }
}

/// A [`Refresh`] whose pages hold every key as it was.
#[derive(Debug)]
#[must_use]
pub struct Refreshed {
    pages: Paged,
    took: Took,
    ticket: Ticket,
}

impl Refreshed {
    /// Whether it is of the refresh that `awaited` waits for.
    pub(super) fn answers(&self, awaited: Option<&Ticket>) -> bool {
        awaited == Some(&self.ticket)
    }

    /// The pages, and the keys that had changed, each with what those hold.
    pub(super) fn into_parts(self) -> (Paged, Took) {
        (self.pages, self.took)
    }

    /// All of it, to be dropped.
    pub(in crate::state) fn into_outgrown(self) -> Outgrown {
        Outgrown::new(self.pages, self.took)
    }

    /// How the keys are to go on that changed `since` it began.
    pub(super) const fn trails(self, since: Since) -> Trailing {
        Trailing {
            refreshed: self,
            since,
        }
    }

    /// Whether its keys are to [trail](Self::trails) once more, with `since`
    /// changed since they last did: to note many while entries wait takes
    /// long, and there are fewer each time unless keys change faster than
    /// they are noted.
    pub(super) const fn is_behind(&self, since: usize) -> bool {
        is_worth_noting(since, self.took.last())
    }
}

/// Whether `since` keys, which changed since `last` were noted, are to be
/// noted apart from the entries: they are many, and yet far fewer than
/// those.
const fn is_worth_noting(since: usize, last: usize) -> bool {
    since > FEW && since < last >> 1
}

/// How many keys that changed during a refresh are noted while the entries
/// that change them wait: that takes a fraction of a millisecond.
const FEW: usize = 256;

/// A [`Refreshed`] to note what changed since it began, outside any lock on
/// the keys: many did.
#[derive(Debug)]
#[must_use]
pub struct Trailing {
    refreshed: Refreshed,
    since: Since,
}

impl Trailing {
    /// Notes them.
    pub fn run(self) -> Refreshed {
        let Self {
            mut refreshed,
            since,
        } = self;
        refreshed.took.note(since);
        refreshed
    }
}

/// What a store let go of, to be dropped outside any lock on it: that takes
/// as long as there is of it.
#[derive(Debug)]
#[must_use = "it is dropped once no lock is held"]
pub struct Outgrown {
    _pages: Paged,
    _took: Took,
}

impl Outgrown {
    pub(super) const fn new(pages: Paged, took: Took) -> Self {
        Self {
            _pages: pages,
            _took: took,
        }
    }
}

/// What became of a [`Refreshed`].
#[derive(Debug)]
#[must_use]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever refreshes does something about each: there is no other"
)]
pub enum Adopted {
    /// The store holds every key as it was when the refresh began, until
    /// it is changed again: a checkpoint is to be frozen first.
    Taken(Outgrown),
    /// Nothing yet: many keys changed since the refresh began, and it is to
    /// be adopted once it noted them.
    Behind(Trailing),
    /// Nothing: the keys were split or replaced since, or refreshed anew.
    Stale(Outgrown),
}

#[cfg(test)]
mod tests {
    use super::{FEW, is_worth_noting};

    #[test]
    fn keys_are_noted_apart_while_they_are_many_and_get_fewer() {
        let (many, last) = (FEW + 1, 2 * FEW + 4);
        assert!(is_worth_noting(many, last), "under half of the last");
        assert!(!is_worth_noting(FEW, last), "few are noted at once");
        assert!(!is_worth_noting(many, 2 * many), "half of the last");
        assert!(!is_worth_noting(last, last), "no fewer than the last");
    }
}
