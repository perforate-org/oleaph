//! Chains by number, in as much room as a shelf has.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::view::Time;
use crate::wire::{put_count, read_count};

/// How long after the ledger last heard from a caller its chain is sure to
/// be kept: many times longer than an ingress may wait to apply.
pub(super) const IDLE: Duration = Duration::from_secs(900);

/// How far what is written down of when a caller was last heard from may
/// lag behind: it is not written down anew with every order.
pub(super) const LAG: Duration = Duration::from_secs(60);

/// How many bytes of chains go in one chunk of a checkpoint, unless one is
/// longer: 256 KiB.
pub(super) const CHUNK: usize = 262_144;

/// The number of a caller's chain: one more than the last given before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Number(u64);

impl Number {
    /// The page its chain is on: 128 numbers are, about 256 KiB of keys.
    const fn page(self) -> u64 {
        self.0 >> 7
    }

    pub(super) fn put(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    pub(super) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }
}

/// What names a chain: its hash.
type Name = [u8; 32];

/// A chain, and when the ledger last heard from the caller, by its clock.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Caller {
    chain: Arc<[u8]>,
    heard: Time,
}

/// The callers whose numbers are on one page.
type Page = BTreeMap<Number, Caller>;

/// Chains that take `ROOM` bytes at most. When a new one finds no room,
/// those of callers the shelf has not heard from for [`IDLE`] go; while
/// there is no room even so, the new one is not kept, and what its caller
/// sends travels whole. A number is never given twice.
///
/// A copy shares its pages with the shelf, which copies only the page it
/// changes: every block a member takes in is checked with a copy.
#[derive(Debug, Clone, Default)]
pub(super) struct Shelf<const ROOM: usize> {
    pages: Arc<BTreeMap<u64, Arc<Page>>>,
    numbers: Arc<BTreeMap<Name, Number>>,
    /// The number the next one gets.
    next: Number,
    /// How many bytes the chains take.
    taken: usize,
    /// No caller was last heard from before this: until it is [`IDLE`] ago,
    /// none has to be looked for that is idle.
    oldest: Time,
}

impl<const ROOM: usize> PartialEq for Shelf<ROOM> {
    /// The rest follows from these, but for `oldest`, which may lag behind
    /// and changes only how long it takes to find who is idle.
    fn eq(&self, other: &Self) -> bool {
        self.next == other.next && self.pages == other.pages
    }
}

impl<const ROOM: usize> Eq for Shelf<ROOM> {}

impl<const ROOM: usize> Shelf<ROOM> {
    /// Learns that the caller of `chain`, as it encodes, spoke at `now`.
    pub(super) fn hear(&mut self, chain: &[u8], now: Time) {
        let name = *blake3::hash(chain).as_bytes();
        if let Some(number) = self.numbers.get(&name).copied() {
            let known = self.caller(number);
            if known.is_some_and(|caller| caller.heard.after(LAG) < now)
                && let Some(caller) = self.page(number).get_mut(&number)
            {
                caller.heard = now;
            }
            return;
        }
        if !self.has_room(chain.len()) {
            self.forget_idle(now);
        }
        if self.has_room(chain.len()) {
            self.add(name, chain.into(), now);
        }
    }

    /// The number of `chain`, if it is sure to be kept until `expiry`.
    pub(super) fn lasting(&self, chain: &[u8], expiry: Time) -> Option<Number> {
        let number = *self.numbers.get(blake3::hash(chain).as_bytes())?;
        let caller = self.caller(number)?;
        (caller.heard.after(IDLE) >= expiry).then_some(number)
    }

    /// The chain whose number is `number`, if it is kept.
    pub(super) fn chain(&self, number: Number) -> Option<&Arc<[u8]>> {
        self.caller(number).map(|caller| &caller.chain)
    }

    /// Writes the next number, `u64`, the count of callers, `u32`, and each
    /// one's number, `u64`, and when it was last heard from, `u64`, to
    /// `out`, and returns the chunks that hold their chains, one after
    /// another in the same order, each with its length, `u32`. Each page
    /// starts a chunk, so that one that did not change makes the same.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<Vec<Vec<u8>>> {
        out.write_all(&self.next.0.to_le_bytes())?;
        put_count(&mut &mut *out, self.numbers.len())?;
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        // The page of the last chunk.
        let mut on = None;
        for (number, caller) in self.pages.values().flat_map(|page| page.iter()) {
            out.write_all(&number.0.to_le_bytes())?;
            out.write_all(&caller.heard.get().to_le_bytes())?;
            match chunks.last_mut() {
                Some(chunk) if on == Some(number.page()) && chunk.len() < CHUNK => {
                    put_bytes(chunk, &caller.chain)?;
                }
                _ => {
                    let mut chunk = Vec::new();
                    put_bytes(&mut chunk, &caller.chain)?;
                    chunks.push(chunk);
                }
            }
            on = Some(number.page());
        }
        Ok(chunks)
    }

    /// Reads what [`Shelf::encode`] wrote, the chains out of `chunks`.
    ///
    /// # Errors
    ///
    /// When it wrote no such thing.
    pub(super) fn decode<'a>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'a [u8]>,
    ) -> Result<Self, DecodeError> {
        let next = Number::read(reader)?;
        let mut read = Self::default();
        let mut chunk = Reader::new(&[]);
        for _ in 0..read_count(reader)? {
            let number = Number::read(reader)?;
            let heard = Time::new(reader.read()?);
            if number < read.next || number >= next {
                return Err(DecodeError::Invalid);
            }
            if chunk.remaining() == 0 {
                chunk = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
            }
            let chain: Arc<[u8]> = chunk.bytes()?.into();
            read.next = number;
            read.add(*blake3::hash(&chain).as_bytes(), chain, heard);
        }
        chunk.finish()?;
        read.next = next;
        Ok(read)
    }

    fn caller(&self, number: Number) -> Option<&Caller> {
        self.pages.get(&number.page())?.get(&number)
    }

    /// The page of `number`, to change.
    fn page(&mut self, number: Number) -> &mut Page {
        let pages = Arc::make_mut(&mut self.pages);
        Arc::make_mut(pages.entry(number.page()).or_default())
    }

    /// Whether a chain of `len` bytes has room.
    const fn has_room(&self, len: usize) -> bool {
        self.taken.saturating_add(len) <= ROOM
    }

    /// Forgets the callers that are idle at `now`.
    fn forget_idle(&mut self, now: Time) {
        if self.oldest.after(IDLE) >= now {
            return;
        }
        let callers = self.pages.values().flat_map(|page| page.iter());
        let (idle, others): (Vec<_>, Vec<_>) = callers
            .map(|(number, caller)| (caller.heard, *number))
            .partition(|(heard, _)| heard.after(IDLE) < now);
        self.oldest = others.iter().min().map_or(now, |(heard, _)| *heard);
        for (_, number) in idle {
            self.forget(number);
        }
    }

    fn forget(&mut self, number: Number) {
        let page = self.page(number);
        let gone = page.remove(&number);
        if page.is_empty() {
            let _empty = Arc::make_mut(&mut self.pages).remove(&number.page());
        }
        if let Some(caller) = gone {
            let _number =
                Arc::make_mut(&mut self.numbers).remove(blake3::hash(&caller.chain).as_bytes());
            self.taken = self.taken.saturating_sub(caller.chain.len());
        }
    }

    /// Adds `chain`, called `name` and heard from at `heard`, under the next
    /// number.
    fn add(&mut self, name: Name, chain: Arc<[u8]>, heard: Time) {
        // There are more numbers than a shard applies orders in any
        // lifetime of the universe.
        let Some(next) = self.next.0.checked_add(1) else {
            return;
        };
        let number = self.next;
        self.taken = self.taken.saturating_add(chain.len());
        let _none = Arc::make_mut(&mut self.numbers).insert(name, number);
        let _new = self.page(number).insert(number, Caller { chain, heard });
        self.next = Number(next);
    }
}

#[cfg(test)]
mod tests;
