//! Keys read from pages on their way to memory, while the keys go on changing.

use std::num::NonZeroUsize;

use super::refresh::Ticket;
use super::{bounds, reached, successor};
use crate::span::{End, Span};
use crate::state::medium::{Budget, Depth, History, Keys as _, Memory, Paged, PagedError, Version};

/// The keys of a span that memory is to hold, in a copy of the pages to read
/// them from.
///
/// They are read a stretch at a time on any thread, without a lock on the keys
/// as they are now; those then [take](super::Stratified::enter) each stretch.
/// To read a key and its versions from pages takes far longer than to put them
/// in memory.
#[derive(Debug)]
#[must_use]
pub struct Returning {
    pages: Paged,
    /// The keys still to read.
    left: Option<Span>,
    /// The version the pages hold no newer one than.
    newest: Version,
    ticket: Ticket,
}

impl Returning {
    pub(super) const fn new(pages: Paged, span: Span, newest: Version, ticket: Ticket) -> Self {
        Self {
            pages,
            left: Some(span),
            newest,
            ticket,
        }
    }

    /// These in `count` parts of about as many bytes each, or fewer, to be read
    /// side by side.
    ///
    /// # Errors
    ///
    /// When the pages cannot be read.
    pub fn parts(mut self, count: NonZeroUsize) -> Result<Vec<Self>, PagedError> {
        let all = self.pages.footprint(self.newest)?.bytes();
        let count = u64::try_from(count.get()).unwrap_or(u64::MAX);
        let mut parts = Vec::new();
        for at in 1..count {
            let bytes = all.checked_div(count).unwrap_or(all).saturating_mul(at);
            let Some(cut) = self.pages.reaching(bytes, self.newest)? else {
                break;
            };
            let Some(span) = self.left.as_ref().filter(|span| span.contains(&cut)) else {
                continue;
            };
            let below = Span::new(span.start(), End::Before(cut.to_vec()));
            let above = Span::new(cut.to_vec(), span.end().clone());
            if let Some(below) = below {
                let pages = self.pages.share();
                parts.push(Self::new(pages, below, self.newest, self.ticket.clone()));
                self.left = above;
            }
        }
        parts.push(self);
        Ok(parts)
    }

    /// Reads the next `budget` of its keys, or all there are left: none once
    /// it has read them all.
    ///
    /// # Errors
    ///
    /// When the pages cannot be read.
    pub fn read(&mut self, budget: Budget) -> Result<Option<Stretch>, PagedError> {
        let Some(span) = self.left.take() else {
            return Ok(None);
        };
        let (start, end) = bounds(&span);
        let mut failed = None;
        let mut last = None;
        let records = self.pages.range(start, end, Depth::whole(self.newest));
        let records = records.take(budget.get()).map_while(|record| {
            let (key, versions) = record.map_err(|error| failed = Some(error)).ok()?;
            last = Some(key.to_vec());
            Some((key.into_owned(), History::into_owned(versions)))
        });
        let keys = Memory::build(records);
        if let Some(error) = failed {
            return Err(error);
        }
        let last = last.as_deref().filter(|_| keys.len() >= budget.get());
        self.left = last.and_then(|last| Span::new(successor(last), span.end().clone()));
        let region = reached(&span, last);
        Ok(Some(Stretch {
            keys,
            region,
            ticket: self.ticket.clone(),
        }))
    }
}

/// Every key that pages held of a region, as a [`Returning`] read them.
#[derive(Debug)]
#[must_use]
pub struct Stretch {
    keys: Memory,
    region: Span,
    ticket: Ticket,
}

impl Stretch {
    /// Its keys and their region, if the pages are still those that `reading`
    /// tells.
    pub(super) fn of(self, reading: Option<&Ticket>) -> Option<(Memory, Span)> {
        (reading == Some(&self.ticket)).then_some((self.keys, self.region))
    }
}

/// What became of a [`Stretch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever reads apart does something about each: there is no other"
)]
pub enum Entered {
    /// Memory holds its keys, but for those that changed since: it holds
    /// those as they are.
    Taken,
    /// Nothing: the pages changed since it was begun.
    Stale,
}
