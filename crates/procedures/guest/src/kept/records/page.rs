//! One page of records.
//!
//! ```text
//! page:   first: u64 | count, times: u16 | begins, length: u32 | came, last: u64 | body
//! body:   end of the record before | record* | begin of the last one
//! record: length: varint | after: varint | bytes
//! ```
//!
//! `first` is the number of the first record that begins in the page, at the
//! byte `begins` of the body, and `count` how many do. `came` is when the first
//! of them came, `last` when the last did, and `after` how much later than the
//! one before it a record came.
//!
//! A page is of 4 KiB at most as it is filled. A change may make the records of
//! one longer, so that it takes more: `times` is how often one did that, by which
//! who knew a place in it before is told that the place may be another's. The [`Format`] that it says is that of the
//! records that begin in it, to their ends: the end of the record before is as
//! the page says in which that begins. Integers are little-endian, times in
//! milliseconds.

use oleaph_data::{Format, Malformed};

use crate::area::pages::{Held, Pages, Slot};
use crate::error::Error;

/// The bytes before the body.
const HEAD: usize = 36;

/// The most bytes that a body is filled up to.
pub(super) const ROOM: usize = Pages::SIZE.saturating_sub(HEAD);

/// The most bytes that a body is taken to have whose end is zeros that are not
/// kept.
const LONGEST: usize = 16 << 20;

/// A page of records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Page {
    format: Format,
    first: u64,
    count: u16,
    times: u16,
    begins: usize,
    came: u64,
    last: u64,
    body: Vec<u8>,
}

/// Where a record begins in a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Place {
    number: u64,
    /// The byte of the body.
    at: usize,
    /// When the record before it in the page came, or for the first when that
    /// did.
    came: u64,
}

impl Place {
    /// The place of the record `number` at the byte `at`, for who does not ask
    /// when it came.
    pub(super) const fn new(number: u64, at: usize) -> Self {
        Self {
            number,
            at,
            came: 0,
        }
    }

    pub(super) const fn number(self) -> u64 {
        self.number
    }

    pub(super) const fn at(self) -> usize {
        self.at
    }
}

/// A record as it is read.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Record {
    format: Format,
    number: u64,
    came: u64,
    bytes: Vec<u8>,
    /// How many bytes of it are in the pages after.
    missing: usize,
}

impl Record {
    pub(super) const fn number(&self) -> u64 {
        self.number
    }

    /// When it came.
    pub(super) const fn came(&self) -> u64 {
        self.came
    }

    /// How many bytes of it are read.
    pub(super) const fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether all of it is read.
    pub(super) const fn is_whole(&self) -> bool {
        self.missing == 0
    }

    /// Reads on in `page`, the one after.
    pub(super) fn read_on(&mut self, page: &Page) {
        let part = page.body.get(..self.missing.min(page.begins));
        let part = part.unwrap_or_default();
        self.bytes.extend_from_slice(part);
        self.missing = self.missing.saturating_sub(part.len());
    }

    /// The format that its bytes are in, and them.
    pub(super) fn into_bytes(self) -> (Format, Vec<u8>) {
        (self.format, self.bytes)
    }
}

/// What a page gets of a record that is added to it.
#[derive(Debug)]
struct Begin {
    /// The bytes before those of the record.
    head: Vec<u8>,
    came: u64,
    last: u64,
}

impl Page {
    /// A page of nothing, whose first record is to be `first`, in `format`.
    pub(super) const fn new(format: Format, first: u64) -> Self {
        Self {
            format,
            first,
            count: 0,
            times: 0,
            begins: 0,
            came: 0,
            last: 0,
            body: Vec::new(),
        }
    }

    /// The page `at` of `pages`, unless it is not there any more.
    pub(super) fn at(pages: &Pages, at: u32) -> Result<Option<Self>, Error> {
        Ok(Self::decode(&pages.get(Slot::Page(at))?))
    }

    /// The page that `held` encodes: `None` for no bytes, as every page has
    /// some.
    pub(super) fn decode(held: &Held) -> Option<Self> {
        if held.is_empty() {
            return None;
        }
        let mut rest = held.bytes();
        let first = u64::from_le_bytes(taken(&mut rest));
        let [count, times] = std::array::from_fn(|_| u16::from_le_bytes(taken(&mut rest)));
        let [begins, length] = std::array::from_fn(|_| long(u32::from_le_bytes(taken(&mut rest))));
        let [came, last] = std::array::from_fn(|_| u64::from_le_bytes(taken(&mut rest)));
        let mut body = rest.to_vec();
        body.resize(length.min(rest.len().max(LONGEST)), 0);
        Some(Self {
            format: held.format(),
            first,
            count,
            times,
            begins,
            came,
            last,
            body,
        })
    }

    pub(super) fn encode(&self) -> Held {
        let mut bytes = Vec::with_capacity(HEAD.saturating_add(self.body.len()));
        bytes.extend_from_slice(&self.first.to_le_bytes());
        for count in [self.count, self.times] {
            bytes.extend_from_slice(&count.to_le_bytes());
        }
        for place in [self.begins, self.body.len()] {
            let place = u32::try_from(place).unwrap_or(u32::MAX);
            bytes.extend_from_slice(&place.to_le_bytes());
        }
        for time in [self.came, self.last] {
            bytes.extend_from_slice(&time.to_le_bytes());
        }
        bytes.extend_from_slice(&self.body);
        Held::new(self.format, bytes)
    }

    /// How often its records were written again in another format.
    pub(super) const fn times(&self) -> u16 {
        self.times
    }

    /// The page that is to hold its records in `format`: so far only the end of
    /// the one before.
    pub(super) fn anew(&self, format: Format) -> Self {
        let mut anew = Self::new(format, self.first);
        anew.times = self.times.wrapping_add(1);
        anew.run_on(self.body.get(..self.begins).unwrap_or_default());
        anew
    }

    /// The format of the records that begin in it.
    pub(super) const fn format(&self) -> Format {
        self.format
    }

    /// Where the first record that begins in it does.
    pub(super) const fn start(&self) -> Place {
        Place {
            number: self.first,
            at: self.begins,
            came: self.came,
        }
    }

    /// The number after that of the last record that begins in it.
    pub(super) fn next(&self) -> u64 {
        self.first.saturating_add(u64::from(self.count))
    }

    /// When the last record that begins in it came.
    pub(super) const fn last(&self) -> u64 {
        self.last
    }

    /// What it gets of a record of `len` bytes that comes at `now`.
    fn begin(&self, len: usize, now: u64) -> Begin {
        // The first record says nothing of the one before the page.
        let (came, last) = match self.count {
            0 => (now, now),
            _ => (self.came, self.last.max(now)),
        };
        let mut head = Vec::new();
        put_varint(u64::try_from(len).unwrap_or(u64::MAX), &mut head);
        put_varint(last.saturating_sub(self.last.max(came)), &mut head);
        Begin { head, came, last }
    }

    /// How many more pages a record of `len` bytes takes that comes at `now`
    /// and begins in this one: `None` when there is no room for its beginning.
    pub(super) fn runs_on(&self, len: usize, now: u64) -> Option<u32> {
        let begun = self.begin(len, now).head.len();
        let room = ROOM.checked_sub(self.body.len())?.checked_sub(begun)?;
        let pages = len.saturating_sub(room).div_ceil(ROOM);
        Some(u32::try_from(pages).unwrap_or(u32::MAX))
    }

    /// Adds a record of `bytes` that comes at `now`, up to the end of the page
    /// as one is filled: what of them is left for the pages after. `None` when
    /// the page has no room for its beginning.
    pub(super) fn add<'bytes>(&mut self, bytes: &'bytes [u8], now: u64) -> Option<&'bytes [u8]> {
        let begin = self.begin(bytes.len(), now);
        let room = ROOM.checked_sub(self.body.len())?;
        let room = room.checked_sub(begin.head.len())?;
        let (part, rest) = bytes.split_at_checked(room).unwrap_or((bytes, &[]));
        self.start_with(&begin, part)?;
        Some(rest)
    }

    /// Adds a record of `len` bytes that came at `came`, of which `part` is to
    /// lie in this page, however long that is.
    pub(super) fn add_part(&mut self, (part, len): (&[u8], usize), came: u64) -> Option<()> {
        self.start_with(&self.begin(len, came), part)
    }

    fn start_with(&mut self, begin: &Begin, part: &[u8]) -> Option<()> {
        let count = self.count.checked_add(1)?;
        if self.count == 0 {
            self.begins = self.body.len();
        }
        self.count = count;
        (self.came, self.last) = (begin.came, begin.last);
        self.body.extend_from_slice(&begin.head);
        self.body.extend_from_slice(part);
        Some(())
    }

    /// Has the page, which is new, begin with `part` of a record.
    pub(super) fn run_on(&mut self, part: &[u8]) {
        self.body.extend_from_slice(part);
        self.begins = self.body.len();
    }

    /// The same page with `part` as the end of the record before.
    pub(super) fn after_part(&self, part: &[u8]) -> Self {
        let own = self.body.get(self.begins..).unwrap_or_default();
        Self {
            times: self.times.wrapping_add(1),
            begins: part.len(),
            body: [part, own].concat(),
            ..*self
        }
    }

    /// Whether nothing is in it.
    pub(super) const fn is_blank(&self) -> bool {
        self.body.is_empty()
    }

    /// The record at `place`, as far as it lies in the page, and the place
    /// after it.
    ///
    /// # Errors
    ///
    /// When none begins there.
    pub(super) fn read(&self, place: Place) -> Result<(Record, Place), Malformed> {
        let (bytes, missing, next) = self.begun(place)?;
        let record = Record {
            format: self.format,
            number: place.number,
            came: next.came,
            bytes: bytes.to_vec(),
            missing,
        };
        Ok((record, next))
    }

    /// The place after the record at `place`.
    ///
    /// # Errors
    ///
    /// When none begins there.
    pub(super) fn after(&self, place: Place) -> Result<Place, Malformed> {
        self.begun(place).map(|(_, _, next)| next)
    }

    /// What of the record at `place` lies in the page, how many bytes do not,
    /// and the place after it.
    fn begun(&self, place: Place) -> Result<(&[u8], usize, Place), Malformed> {
        let mut rest = self.body.get(place.at..).unwrap_or_default();
        let length = varint(&mut rest).ok_or(Malformed::Truncated)?;
        let after = varint(&mut rest).ok_or(Malformed::Truncated)?;
        let length = usize::try_from(length).map_err(|_| Malformed::Truncated)?;
        let (bytes, behind) = rest.split_at_checked(length).unwrap_or((rest, &[]));
        let next = Place {
            number: place.number.saturating_add(1),
            at: self.body.len().saturating_sub(behind.len()),
            came: place.came.saturating_add(after),
        };
        Ok((bytes, length.saturating_sub(bytes.len()), next))
    }
}

/// `count` as a place in memory.
fn long(count: u32) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

/// The first `N` of `bytes`, which are taken off it: zeros where it ends, as
/// a page keeps none there.
pub(super) fn taken<const N: usize>(bytes: &mut &[u8]) -> [u8; N] {
    let (part, rest) = bytes.split_at_checked(N).unwrap_or((bytes, &[]));
    *bytes = rest;
    let mut taken = [0; N];
    for (to, from) in taken.iter_mut().zip(part) {
        *to = *from;
    }
    taken
}

/// Appends `value`, seven bits to a byte, the lowest first, each byte but the
/// last with its top bit set.
fn put_varint(value: u64, out: &mut Vec<u8>) {
    for shift in (0..u64::BITS).step_by(7) {
        let left = value >> shift;
        let [low, ..] = left.to_le_bytes();
        if left < 0x80 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

/// The integer that `bytes` begin with, which is taken off them.
fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..u64::BITS).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7F) << shift;
        if *byte < 0x80 {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests;
