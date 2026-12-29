//! Records in the order they came: bytes one after another, over pages.
//!
//! A record runs on over as many pages as it needs, so no page is left part
//! empty. Adding one writes the last page and, only when that is full, a new
//! one and the [`State`]. Records are numbered from 0, and no number is used
//! again.

pub(crate) mod journal;
mod page;
pub(crate) mod queue;
mod walk;

use std::iter::repeat_n;
use std::ops::Range;
use std::time::Duration;

use oleaph_data::Map;

use crate::area::pages::{Pages, Slot};
use crate::error::{Error, Refusal};
use page::{Page, Place, ROOM, taken};

/// The records under a prefix.
#[derive(Debug, Clone)]
struct Records(Pages);

/// What is known of records beside their pages.
///
/// ```text
/// state: end, start: u32 | next, head: u64 | at: u16
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct State {
    /// The pages there are. Those that expired may be among them.
    pages: Range<u32>,
    /// The number after the last record's.
    next: u64,
    /// Where the first record of a queue is, in its first page.
    head: Place,
}

/// Whether what was added took pages that [`State`] does not have yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grown {
    No,
    By(u32),
}

impl State {
    fn encode(&self) -> Vec<u8> {
        let at = u16::try_from(self.head.at()).unwrap_or(u16::MAX);
        let mut bytes = Vec::new();
        for page in [self.pages.end, self.pages.start] {
            bytes.extend_from_slice(&page.to_le_bytes());
        }
        for number in [self.next, self.head.number()] {
            bytes.extend_from_slice(&number.to_le_bytes());
        }
        bytes.extend_from_slice(&at.to_le_bytes());
        bytes
    }

    fn decode(mut bytes: &[u8]) -> Self {
        let [end, start] = std::array::from_fn(|_| u32::from_le_bytes(taken(&mut bytes)));
        let [next, number] = std::array::from_fn(|_| u64::from_le_bytes(taken(&mut bytes)));
        let at = usize::from(u16::from_le_bytes(taken(&mut bytes)));
        Self {
            pages: start..end,
            next,
            head: Place::new(number, at),
        }
    }

    /// The last page there is, or was.
    fn last(&self) -> Option<u32> {
        let last = self.pages.end.checked_sub(1)?;
        (last >= self.pages.start).then_some(last)
    }
}

impl Records {
    const fn of(map: Map<u32, Vec<u8>>) -> Self {
        Self(Pages::of(map))
    }

    fn prefix(&self) -> &[u8] {
        self.0.prefix()
    }

    fn state(&self) -> Result<State, Error> {
        let held = self.0.get(Slot::Extent).map_err(Refusal::from)?;
        let mut state = State::decode(&held);
        if let Some(last) = self.last(&state)? {
            // A record that took no new page is told of by the last alone.
            state.next = last.next();
        }
        Ok(state)
    }

    fn hold(&self, state: &State) -> Result<(), Error> {
        let slots = vec![(Slot::Extent, state.encode())];
        Ok(self.0.put(slots, None).map_err(Refusal::from)?)
    }

    /// The page `at`, unless it expired.
    fn page(&self, at: u32) -> Result<Option<Page>, Error> {
        let held = self.0.get(Slot::Page(at)).map_err(Refusal::from)?;
        Ok(Page::decode(&held))
    }

    /// The first of `pages` that has not expired, or their end.
    fn living(&self, pages: &Range<u32>) -> Result<u32, Error> {
        Ok(self.0.first(pages)?.unwrap_or(pages.end))
    }

    fn last(&self, state: &State) -> Result<Option<Page>, Error> {
        state.last().map_or(Ok(None), |last| self.page(last))
    }

    /// Adds `values`, which come at `now`, after the last record of `state`,
    /// and has their pages expire once they have been there for `lives`.
    fn append(
        &self,
        state: &mut State,
        values: impl IntoIterator<Item = Vec<u8>>,
        (now, lives): (u64, Option<Duration>),
    ) -> Result<Grown, Error> {
        let had = state.pages.end;
        let last = state.last().zip(self.last(state)?);
        let (mut at, mut page) = last.unwrap_or_else(|| (had, Page::new(state.next)));
        let mut written = Vec::new();
        let mut full = |filled: &mut Page, next| {
            written.push((
                Slot::Page(at),
                std::mem::replace(filled, Page::new(next)).encode(),
            ));
            at = at.checked_add(1)?;
            Some(())
        };
        for bytes in values {
            let mut rest = page.add(&bytes, now);
            if rest.is_none() {
                full(&mut page, state.next).ok_or(Error::OutOfBounds)?;
                rest = page.add(&bytes, now);
            }
            state.next = state.next.checked_add(1).ok_or(Error::OutOfBounds)?;
            for part in rest.unwrap_or_default().chunks(ROOM) {
                full(&mut page, state.next).ok_or(Error::OutOfBounds)?;
                page.run_on(part);
            }
        }
        written.push((Slot::Page(at), page.encode()));
        self.0.put(written, lives).map_err(Refusal::from)?;
        state.pages.end = at.checked_add(1).ok_or(Error::OutOfBounds)?;
        Ok(match state.pages.end.checked_sub(had) {
            None | Some(0) => Grown::No,
            Some(by) => Grown::By(by),
        })
    }

    /// Lets go of the pages before `start`, and keeps `state`.
    fn release(&self, state: &mut State, start: u32) -> Result<(), Error> {
        let gone = state.pages.start..start;
        state.pages.start = start;
        self.hold(state)?;
        self.drop_all(&gone)
    }

    fn drop_all(&self, pages: &Range<u32>) -> Result<(), Error> {
        if !pages.is_empty() {
            self.0.drop_all(pages).map_err(Refusal::from)?;
        }
        Ok(())
    }

    /// Lets go of every record and of their numbers, so that nothing is left.
    fn erase(&self) -> Result<(), Error> {
        let gone = self.state()?.pages;
        self.hold(&State::default())?;
        self.drop_all(&gone)
    }

    /// Lets go of every record.
    fn clear(&self) -> Result<(), Error> {
        let mut state = self.state()?;
        state.head = Place::new(state.next, 0);
        let end = state.pages.end;
        self.release(&mut state, end)
    }

    /// The page of `pages` in which the record `number` begins, or the first
    /// one after it; the end of `pages`, where the record before `end` begins
    /// at the earliest, when none of them does.
    ///
    /// Records are often about as long as each other, so it guesses the page
    /// from the number: the second or the third time it is mostly right. Where
    /// it is not, it also halves what is left, so as not to go on for long.
    fn find(&self, pages: Range<u32>, end: u64, number: u64) -> Result<u32, Error> {
        // Which record begins at the start of `low` and of `high`, or before.
        let (mut low, mut high) = ((0, 0), (pages.end, end));
        let looks = [Look::Guess; 3].into_iter();
        let in_turn = repeat_n([Look::Halve, Look::Guess], HALVES).flatten();
        for look in looks.chain(in_turn) {
            let least = low.0.max(pages.start);
            if least >= high.0 {
                break;
            }
            let most = high.0.saturating_sub(1);
            let at = match look {
                Look::Guess => between(low, high, number).clamp(least, most),
                Look::Halve => least.midpoint(most),
            };
            let Some(page) = self.page(at)? else {
                // It expired, and so did those before it.
                low.0 = at.saturating_add(1);
                continue;
            };
            let begin = page.start().number()..page.next();
            if begin.contains(&number) {
                return Ok(at);
            }
            if number < begin.start {
                high = (at, begin.start);
            } else {
                low = (at.saturating_add(1), begin.end);
            }
        }
        Ok(high.0)
    }
}

/// Where to look for a record next.
#[derive(Debug, Clone, Copy)]
enum Look {
    Guess,
    Halve,
}

/// How often pages can be halved until none is left.
const HALVES: usize = 33;

/// The page that `number` lies in when records lie evenly between two pages,
/// each with the number of the record that begins it.
fn between(low: (u32, u64), high: (u32, u64), number: u64) -> u32 {
    let pages = u128::from(high.0.saturating_sub(low.0));
    let records = u128::from(high.1.saturating_sub(low.1)).max(1);
    let before = u128::from(number.saturating_sub(low.1));
    let after = before.saturating_mul(pages).div_euclid(records);
    low.0
        .saturating_add(u32::try_from(after).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests;
