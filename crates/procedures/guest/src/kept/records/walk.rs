//! Reading records one after another.

use std::ops::Range;

use oleaph_data::Malformed;

use super::page::{Page, Place, Record};
use super::{Records, State};
use crate::error::Error;

/// The records from a place on.
#[derive(Debug)]
pub(super) struct Walk<'a> {
    records: &'a Records,
    /// The page at hand, unless they all are read, and the ones after it.
    page: Option<Page>,
    pages: Range<u32>,
    /// Where the next record is in it.
    place: Place,
}

impl<'a> Walk<'a> {
    /// The records that begin in `pages`.
    pub(super) fn over(records: &'a Records, pages: Range<u32>) -> Result<Self, Error> {
        let mut walk = Self {
            records,
            page: None,
            pages,
            place: Place::default(),
        };
        walk.page = walk.turn()?;
        walk.settle()?;
        Ok(walk)
    }

    /// The records from `number` on, or from the first there is after it.
    pub(super) fn from(records: &'a Records, state: &State, number: u64) -> Result<Self, Error> {
        let mut pages = state.pages.clone();
        if let Some(last) = state.last() {
            pages.start = records.find(pages.start..last, state.next, number)?;
        }
        let mut walk = Self::over(records, pages)?;
        walk.skip_to(number)?;
        Ok(walk)
    }

    /// The records from `place` in the first page on.
    pub(super) const fn at(mut self, place: Place) -> Self {
        self.place = place;
        self
    }

    /// Where the next record is: its page, and the place there. `None` when
    /// there is none.
    pub(super) fn place(&self) -> Option<(u32, Place)> {
        let at = self.pages.start.checked_sub(1)?;
        self.page.as_ref().map(|_| (at, self.place))
    }

    /// Goes on to the record `number`, if that is after the next.
    fn skip_to(&mut self, number: u64) -> Result<(), Error> {
        for _ in self.place.number()..number {
            let Some(page) = &self.page else {
                break;
            };
            self.place = page.after(self.place)?;
            self.settle()?;
        }
        Ok(())
    }

    /// The next record, if its number is before `end`.
    pub(super) fn step(&mut self, end: u64) -> Result<Option<Record>, Error> {
        let Some(page) = self.page.as_ref().filter(|_| self.place.number() < end) else {
            return Ok(None);
        };
        let (mut record, next) = page.read(self.place)?;
        self.place = next;
        while !record.is_whole() {
            self.page = self.turn()?;
            record.read_on(self.page.as_ref().ok_or(Malformed::Truncated)?);
        }
        self.settle()?;
        Ok(Some(record))
    }

    /// Turns pages until the next record begins in the one at hand.
    fn settle(&mut self) -> Result<(), Error> {
        while let Some(page) = &self.page
            && self.place.number() >= page.next()
        {
            self.page = self.turn()?;
        }
        Ok(())
    }

    /// The next page there is, whose first record is the next then.
    fn turn(&mut self) -> Result<Option<Page>, Error> {
        while let Some(at) = self.pages.next() {
            if let Some(page) = self.records.page(at)? {
                self.place = page.start();
                return Ok(Some(page));
            }
            // Many may have expired: the database knows the next at once.
            let living = self.records.living(&self.pages)?;
            self.pages.start = living.max(self.pages.start);
        }
        Ok(None)
    }
}
