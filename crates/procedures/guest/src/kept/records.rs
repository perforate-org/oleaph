//! Records in the order they came: bytes one after another, over pages.
//!
//! A record runs on over as many pages as it needs, so no page is left part
//! empty: but for those before the first of the pages that lie
//! [together](oleaph_data::together), which no record runs over. Adding one
//! writes the last page and, only when that is full, a new one and the
//! [`State`]. Records are numbered from 0, and no number is used again.
//!
//! When the app changes what its records are, each page is rewritten where it
//! lies, with the numbers that it has ([`rewritten`]).

pub(crate) mod journal;
mod page;
pub(crate) mod queue;
mod rewritten;
mod walk;

use std::iter::repeat_n;
use std::ops::Range;
use std::time::Duration;

use oleaph_data::{Format, Map, TOGETHER, Value, marked};

#[cfg(not(any(test, feature = "testing")))]
use crate::__bindings::oleaph::db::formats;
#[cfg(any(test, feature = "testing"))]
use crate::area::memory::formats;
use crate::area::pages::{Held, Pages, Slot};
use crate::error::{Error, Refusal};
use page::{Page, Place, ROOM, Record, taken};

/// The records under a prefix.
#[derive(Debug)]
pub(crate) struct Records<V> {
    pages: Pages,
    /// How a record is kept in each format: as a value of this map is.
    values: Map<u32, V>,
}

impl<V> Clone for Records<V> {
    fn clone(&self) -> Self {
        Self {
            pages: self.pages.clone(),
            values: self.values.clone(),
        }
    }
}

/// What is known of records beside their pages.
///
/// ```text
/// state: end, start: u32 | next, head: u64 | at: u32 | times: u16
/// ```
///
/// `at` is where the record `head` begins in the first page, as that was when it
/// was [rewritten](Page::times) so often: later, the record is looked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct State {
    /// The pages there are. Those that expired may be among them.
    pages: Range<u32>,
    /// The number after the last record's.
    next: u64,
    /// Where the first record of a queue is, in its first page.
    head: Place,
    times: u16,
}

/// Whether what was added took pages that [`State`] does not have yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grown {
    No,
    By(u32),
}

impl State {
    /// How many bytes it takes.
    const LEN: usize = 30;

    fn encode(&self) -> Vec<u8> {
        let at = u32::try_from(self.head.at()).unwrap_or(u32::MAX);
        let mut bytes = Vec::new();
        for page in [self.pages.end, self.pages.start] {
            bytes.extend_from_slice(&page.to_le_bytes());
        }
        for number in [self.next, self.head.number()] {
            bytes.extend_from_slice(&number.to_le_bytes());
        }
        bytes.extend_from_slice(&at.to_le_bytes());
        bytes.extend_from_slice(&self.times.to_le_bytes());
        bytes
    }

    fn decode(mut bytes: &[u8]) -> Self {
        let [end, start] = std::array::from_fn(|_| u32::from_le_bytes(taken(&mut bytes)));
        let [next, number] = std::array::from_fn(|_| u64::from_le_bytes(taken(&mut bytes)));
        let at = u32::from_le_bytes(taken(&mut bytes));
        let at = usize::try_from(at).unwrap_or(usize::MAX);
        Self {
            pages: start..end,
            next,
            head: Place::new(number, at),
            times: u16::from_le_bytes(taken(&mut bytes)),
        }
    }

    /// The last page there is, or was.
    fn last(&self) -> Option<u32> {
        let last = self.pages.end.checked_sub(1)?;
        (last >= self.pages.start).then_some(last)
    }
}

impl<V: Value> Records<V> {
    /// Those whose pages have the keys of `values`, and which are kept as its
    /// values are.
    pub(crate) fn of(values: Map<u32, V>) -> Self {
        Self {
            pages: Pages::of(Map::under(values.prefix().to_vec())),
            values,
        }
    }

    /// Those whose pages' keys begin with `prefix`, kept as these are.
    pub(crate) fn moved(&self, prefix: Vec<u8>) -> Self {
        Self::of(self.values.moved(prefix))
    }

    /// The map that says how they are kept.
    pub(crate) const fn values(&self) -> &Map<u32, V> {
        &self.values
    }

    fn prefix(&self) -> &[u8] {
        self.pages.prefix()
    }

    /// The format that the app is to write them in.
    fn format(&self) -> Format {
        // Only what changed has more than one to choose from.
        let asked = self.values.is_changed().then(formats::writing).flatten();
        asked.map_or_else(
            || self.values.newest(),
            |asked| self.values.at(Format::new(asked)),
        )
    }

    /// Has what `slot` of the pages holds be in `format`.
    pub(crate) fn rewrite(&self, slot: Slot, format: Format) -> Result<(), Error> {
        rewritten::slot((&self.pages, &self.values), slot, format)
    }

    /// The value that `record` is.
    fn value(&self, record: Record) -> Result<V, Error> {
        let (format, bytes) = record.into_bytes();
        Ok(if format == self.values.newest() {
            V::from_bytes(bytes)?
        } else {
            self.values.read(&marked(format, bytes))?
        })
    }

    fn state(&self) -> Result<State, Error> {
        self.values.said()?;
        let mut state = State::decode(&self.pages.beside::<{ State::LEN }>()?);
        if let Some(last) = self.last(&state)? {
            // A record that took no new page is told of by the last alone.
            state.next = last.next();
        }
        Ok(state)
    }

    fn hold(&self, state: &State) -> Result<(), Error> {
        self.pages.put_beside(self.format(), &state.encode())
    }

    /// The page `at`, unless it expired.
    fn page(&self, at: u32) -> Result<Option<Page>, Error> {
        Page::at(&self.pages, at)
    }

    /// The first of `pages` that has not expired, or their end.
    fn living(&self, pages: &Range<u32>) -> Result<u32, Error> {
        Ok(self.pages.first(pages)?.unwrap_or(pages.end))
    }

    fn last(&self, state: &State) -> Result<Option<Page>, Error> {
        state.last().map_or(Ok(None), |last| self.page(last))
    }

    /// Adds `values`, which come at `now`, after the last record of `state`,
    /// and has their pages expire once they have been there for `lives`.
    fn append<'value>(
        &self,
        state: &mut State,
        values: impl IntoIterator<Item = &'value V>,
        (now, lives): (u64, Option<Duration>),
    ) -> Result<Grown, Error>
    where
        V: 'value,
    {
        let had = state.pages.end;
        let format = self.format();
        let mut adding = match state.last().zip(self.last(state)?) {
            None => Adding::new(had, Page::new(format, state.next)),
            Some((at, page)) if page.format() == format => Adding::new(at, page),
            // No record runs on past the last page, so that one is all.
            Some((at, page)) => {
                let own = (&self.pages, &self.values);
                Adding::new(at, rewritten::page(own, (at, &page), format)?.0)
            }
        };
        for value in values {
            let bytes = rewritten::laid(&self.values, value, format)?;
            adding.add(&bytes, now)?;
            state.next = state.next.checked_add(1).ok_or(Error::OutOfBounds)?;
        }
        let (end, written) = adding.ended()?;
        self.pages.put(written, lives)?;
        state.pages.end = end;
        Ok(match end.checked_sub(had) {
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
            self.pages.drop_all(pages).map_err(Refusal::from)?;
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
        (state.head, state.times) = (Place::new(state.next, 0), 0);
        let end = state.pages.end;
        self.release(&mut state, end)
    }

    /// The first of `pages` that is there, and it: their end, if none is.
    fn next_page(&self, pages: Range<u32>) -> Result<(u32, Option<Page>), Error> {
        let at = self.living(&pages)?;
        let page = pages.contains(&at).then(|| self.page(at)).transpose()?;
        Ok((at, page.flatten()))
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
            // It may have expired, or hold nothing as the records before it end
            // too near to where those pages end that lie together.
            let (found, page) = match self.page(at)? {
                Some(page) => (at, Some(page)),
                None => self.next_page(at.saturating_add(1)..high.0)?,
            };
            let begin = page.map_or(high.1..high.1, |page| page.start().number()..page.next());
            if begin.contains(&number) {
                return Ok(found);
            }
            if number < begin.start {
                high = (at, begin.start);
            } else {
                low = (found.saturating_add(1), begin.end);
            }
        }
        Ok(high.0)
    }
}

/// The last page as records are added to it, and those that it filled.
#[derive(Debug)]
struct Adding {
    at: u32,
    page: Page,
    filled: Vec<(Slot, Held)>,
}

impl Adding {
    const fn new(at: u32, page: Page) -> Self {
        Self {
            at,
            page,
            filled: Vec::new(),
        }
    }

    /// Adds a record of `bytes` that comes at `now`.
    fn add(&mut self, bytes: &[u8], now: u64) -> Result<(), Error> {
        let begins = self.begins(bytes.len(), now)?;
        if begins != self.at {
            self.turn(begins);
        }
        let rest = self.page.add(bytes, now);
        for part in rest.ok_or(Error::OutOfBounds)?.chunks(ROOM) {
            self.turn(self.at.checked_add(1).ok_or(Error::OutOfBounds)?);
            self.page.run_on(part);
        }
        Ok(())
    }

    /// The page in which a record of `len` bytes is to begin that comes at
    /// `now`: one from which it does not run on past the pages that lie
    /// together.
    fn begins(&self, len: usize, now: u64) -> Result<u32, Error> {
        let ends = |at: u32, runs_on: u32| at.checked_rem(TOGETHER)?.checked_add(runs_on);
        let fits = |at, runs_on| ends(at, runs_on).is_some_and(|end| end < TOGETHER);
        if self
            .page
            .runs_on(len, now)
            .is_some_and(|on| fits(self.at, on))
        {
            return Ok(self.at);
        }
        let anew = Page::new(self.page.format(), self.page.next());
        let runs_on = anew.runs_on(len, now).filter(|on| fits(0, *on));
        let runs_on = runs_on.ok_or(Error::RecordTooLong)?;
        let next = self.at.checked_add(1).ok_or(Error::OutOfBounds)?;
        if fits(next, runs_on) {
            return Ok(next);
        }
        next.checked_next_multiple_of(TOGETHER)
            .ok_or(Error::OutOfBounds)
    }

    /// Goes on in the page `at`.
    fn turn(&mut self, at: u32) {
        let new = Page::new(self.page.format(), self.page.next());
        let filled = std::mem::replace(&mut self.page, new);
        if !filled.is_blank() {
            self.filled.push((Slot::Page(self.at), filled.encode()));
        }
        self.at = at;
    }

    /// The page after the last, and all that is to be written.
    fn ended(mut self) -> Result<(u32, Vec<(Slot, Held)>), Error> {
        let end = self.at.checked_add(1).ok_or(Error::OutOfBounds)?;
        self.filled.push((Slot::Page(self.at), self.page.encode()));
        Ok((end, self.filled))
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
