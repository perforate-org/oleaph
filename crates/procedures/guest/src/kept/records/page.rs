//! One page of records.
//!
//! ```text
//! page:   first: u64 | count, begins, length: u16 | came, last: u64 | body
//! body:   end of the record before | record* | begin of the last one
//! record: length: varint | after: varint | bytes
//! ```
//!
//! `first` is the number of the first record that begins in the page, at the
//! byte `begins` of the body, and `count` how many do. `came` is when the first
//! of them came, `last` when the last did, and `after` how much later than the
//! one before it a record came. Integers are little-endian, times in
//! milliseconds.

use oleaph_data::Malformed;

use crate::area::pages::Pages;

/// The bytes before the body.
const HEAD: usize = 30;

/// The most bytes of a body.
pub(super) const ROOM: usize = Pages::SIZE.saturating_sub(HEAD);

/// A page of records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Page {
    first: u64,
    count: u16,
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

    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl Page {
    /// A page of nothing, whose first record is to be `first`.
    pub(super) const fn new(first: u64) -> Self {
        Self {
            first,
            count: 0,
            begins: 0,
            came: 0,
            last: 0,
            body: Vec::new(),
        }
    }

    /// The page that `held` encodes, without the zeros it ends in: `None` for
    /// no bytes, as every page has some.
    pub(super) fn decode(held: &[u8]) -> Option<Self> {
        if held.is_empty() {
            return None;
        }
        let mut rest = held;
        let first = u64::from_le_bytes(taken(&mut rest));
        let [count, begins, length] = std::array::from_fn(|_| u16::from_le_bytes(taken(&mut rest)));
        let [came, last] = std::array::from_fn(|_| u64::from_le_bytes(taken(&mut rest)));
        let mut body = rest.to_vec();
        body.resize(usize::from(length), 0);
        Some(Self {
            first,
            count,
            begins: usize::from(begins),
            came,
            last,
            body,
        })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(Pages::SIZE);
        bytes.extend_from_slice(&self.first.to_le_bytes());
        let short = |count| u16::try_from(count).unwrap_or(u16::MAX);
        for count in [self.count, short(self.begins), short(self.body.len())] {
            bytes.extend_from_slice(&count.to_le_bytes());
        }
        for time in [self.came, self.last] {
            bytes.extend_from_slice(&time.to_le_bytes());
        }
        bytes.extend_from_slice(&self.body);
        bytes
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

    /// Adds a record of `bytes` that comes at `now`: what of them is left for
    /// the pages after. `None` when the page has no room for its beginning.
    pub(super) fn add<'bytes>(&mut self, bytes: &'bytes [u8], now: u64) -> Option<&'bytes [u8]> {
        // The first record says nothing of the one before the page.
        let (came, last) = match self.count {
            0 => (now, now),
            _ => (self.came, self.last.max(now)),
        };
        let mut head = Vec::new();
        put_varint(u64::try_from(bytes.len()).ok()?, &mut head);
        put_varint(last.saturating_sub(self.last.max(came)), &mut head);
        if self.body.len().checked_add(head.len())? > ROOM {
            return None;
        }
        if self.count == 0 {
            self.begins = self.body.len();
        }
        self.count = self.count.checked_add(1)?;
        (self.came, self.last) = (came, last);
        self.body.extend_from_slice(&head);
        Some(self.fill(bytes))
    }

    /// Has the page, which is new, begin with `part` of a record, [`ROOM`] bytes
    /// of it at most.
    pub(super) fn run_on(&mut self, part: &[u8]) {
        self.body.extend_from_slice(part);
        self.begins = self.body.len();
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

    /// Appends as much of `bytes` as there is room for: the rest.
    fn fill<'bytes>(&mut self, bytes: &'bytes [u8]) -> &'bytes [u8] {
        let room = ROOM.saturating_sub(self.body.len());
        let (part, rest) = bytes.split_at_checked(room).unwrap_or((bytes, &[]));
        self.body.extend_from_slice(part);
        rest
    }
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
