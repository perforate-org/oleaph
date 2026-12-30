//! A checkpoint's keys, put into pages on a copy while the keys go on
//! changing.

use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::Order;
use oleaph_cow::CowMap;

use super::IN_MEMORY;
use super::changed::{Changed, Held};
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
            kept,
            ticket,
        })
    }
}

/// A [`Refresh`] whose pages hold every key as it was.
#[derive(Debug)]
#[must_use]
pub struct Refreshed {
    pages: Paged,
    /// The keys that had changed, each with what the pages hold now.
    kept: CowMap<Held>,
    ticket: Ticket,
}

impl Refreshed {
    /// Whether it is of the refresh that `awaited` waits for.
    pub(super) fn answers(&self, awaited: Option<&Ticket>) -> bool {
        awaited == Some(&self.ticket)
    }

    /// The pages, and the keys that had changed, each with what those hold.
    pub(super) fn into_parts(self) -> (Paged, CowMap<Held>) {
        (self.pages, self.kept)
    }
}

/// What became of a [`Refreshed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[must_use]
pub enum Adopted {
    /// The store holds every key as it was when the refresh began, until
    /// it is changed again: a checkpoint is to be frozen first.
    Taken,
    /// Nothing: the keys were split or replaced since, or refreshed anew.
    Stale,
}
