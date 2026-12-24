//! The chains of keys the shard's callers sent lately, by number: a member
//! puts the number in its block in place of the chain.
//!
//! A chain is two kilobytes or more, as a key that stands against a
//! quantum computer is, and a caller sends the same one with every order it
//! signs. So the ledger keeps the chain of each writer whose signature it
//! checked, and gives it the next number: every replica that applied the
//! same heights gives the same one. A member handed an order by a client
//! *abridges* it, if the ledger it holds then has the chain, and every
//! replica makes it *whole* again as it applies the height that holds it.
//! What the caller signed covers the ids of its ingresses, which name it,
//! and not the chain, so an order made whole with a chain other than its
//! own is a forgery like any other: a member gains nothing by a wrong
//! number.
//!
//! The chains take [`ROOM`] at most. When a new one finds no room, those
//! of callers the ledger has not heard from for [`IDLE`] go, the longest
//! unheard first; while none is, the new one is not kept, and its orders
//! travel whole. A member abridges an order only if its last ingress
//! expires within [`IDLE`] of when the ledger heard from the caller: so
//! as long as it may apply, wherever it comes to lie, the chain is there.
//! A number is never given twice.
//!
//! An abridged order encodes as tag 13, the number, `u64`, the tag of the
//! order, a command's or a batch's, and what follows the chain in it.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::{BATCH, COMMAND, Ingress, Order};
use crate::view::Time;
use crate::wire::{put_count, read_count};

/// The tag of an abridged order.
const ABRIDGED: u8 = 13;

/// How many bytes of chains are kept at most.
const ROOM: usize = 4 * 1024 * 1024;

/// How long after the ledger last heard from a caller its chain is sure to
/// be kept: many times longer than an ingress may wait to apply.
const IDLE: Duration = Duration::from_secs(15 * 60);

/// How far what is written down of when a caller was last heard from may
/// lag behind: it is not written down anew with every order.
const LAG: Duration = Duration::from_secs(60);

/// How many bytes of chains go in one chunk of a checkpoint, unless one is
/// longer.
const CHUNK: usize = 256 * 1024;

/// The number of a caller's chain: one more than the last given before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Number(u64);

/// What names a chain: its hash.
type Name = [u8; 32];

/// A chain, and when the ledger last heard from the caller, by its clock.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Caller {
    chain: Arc<[u8]>,
    heard: Time,
}

/// The chains a ledger keeps. A copy is as cheap as a pointer, and stays as
/// it was.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Callers {
    held: Arc<Held>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Held {
    callers: BTreeMap<Number, Caller>,
    numbers: BTreeMap<Name, Number>,
    /// The number the next one gets.
    next: Number,
    /// How many bytes the chains take.
    taken: usize,
}

/// An order names a caller that is not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unknown;

impl Callers {
    /// Learns that the caller of `chain`, as it encodes, spoke at `now`.
    pub(crate) fn hear(&mut self, chain: &[u8], now: Time) {
        let name = *blake3::hash(chain).as_bytes();
        if let Some(number) = self.held.numbers.get(&name).copied() {
            let known = self.held.callers.get(&number);
            if known.is_some_and(|caller| caller.heard.after(LAG) < now)
                && let Some(caller) = Arc::make_mut(&mut self.held).callers.get_mut(&number)
            {
                caller.heard = now;
            }
            return;
        }
        let gone = self.held.leaving(chain.len(), now);
        if let Some(gone) = gone {
            let held = Arc::make_mut(&mut self.held);
            for number in gone {
                held.forget(number);
            }
            held.add(name, chain.into(), now);
        }
    }

    /// `bytes`, the order `order` as it encodes, with a number in place of
    /// its caller's chain, if it carries one alone and every replica will
    /// know it by that for as long as the order may apply.
    pub(crate) fn abridged(&self, order: &Order, bytes: Vec<u8>) -> Vec<u8> {
        let speaker = if let Order::Command(signed) = order {
            Some((signed.chain(), signed.ingress().expiry()))
        } else if let Order::Batch(batch) = order {
            let expiries = batch.ingresses().iter().map(Ingress::expiry);
            expiries.max().map(|expiry| (batch.chain(), expiry))
        } else {
            None
        };
        speaker
            .and_then(|(chain, expiry)| self.abridge(&bytes, &chain, expiry))
            .unwrap_or(bytes)
    }

    /// `order`, which carries `chain` right after its tag, with the number
    /// of the chain in place of it, for the ingresses in it to apply until
    /// `expiry`: `None` when the chain is not sure to be kept so long.
    fn abridge(&self, order: &[u8], chain: &[u8], expiry: Time) -> Option<Vec<u8>> {
        let (&tag, body) = order.split_first()?;
        let rest = body.strip_prefix(chain)?;
        let number = self.held.numbers.get(blake3::hash(chain).as_bytes())?;
        let caller = self.held.callers.get(number)?;
        (caller.heard.after(IDLE) >= expiry)
            .then(|| [&[ABRIDGED], &number.0.to_le_bytes()[..], &[tag], rest].concat())
    }

    /// The order of the bytes `order`, whole: as it is, if it was not
    /// abridged.
    ///
    /// # Errors
    ///
    /// When it was, by a chain that is not kept, or not as an order is.
    pub(crate) fn whole<'a>(&self, order: &'a [u8]) -> Result<Cow<'a, [u8]>, Unknown> {
        let Some((&ABRIDGED, body)) = order.split_first() else {
            return Ok(Cow::Borrowed(order));
        };
        let (number, body) = body.split_first_chunk().ok_or(Unknown)?;
        let (tag, rest) = body.split_first().ok_or(Unknown)?;
        let caller = self.held.callers.get(&Number(u64::from_le_bytes(*number)));
        let caller = caller.ok_or(Unknown)?;
        match *tag {
            COMMAND | BATCH => Ok(Cow::Owned([&[*tag], &*caller.chain, rest].concat())),
            _ => Err(Unknown),
        }
    }

    /// Writes the next number, `u64`, the count of callers, `u32`, and each
    /// one's number, `u64`, and when it was last heard from, `u64`, to
    /// `out`, and returns the chunks that hold their chains, one after
    /// another in the same order, each with its length, `u32`.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(crate) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<Vec<Vec<u8>>> {
        out.write_all(&self.held.next.0.to_le_bytes())?;
        put_count(&mut &mut *out, self.held.callers.len())?;
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        for (number, caller) in &self.held.callers {
            out.write_all(&number.0.to_le_bytes())?;
            out.write_all(&caller.heard.get().to_le_bytes())?;
            match chunks.last_mut() {
                Some(chunk) if chunk.len() < CHUNK => put_bytes(chunk, &caller.chain)?,
                _ => {
                    let mut chunk = Vec::new();
                    put_bytes(&mut chunk, &caller.chain)?;
                    chunks.push(chunk);
                }
            }
        }
        Ok(chunks)
    }

    /// Reads what [`Callers::encode`] wrote, the chains out of `chunks`.
    ///
    /// # Errors
    ///
    /// When it wrote no such thing.
    pub(crate) fn decode<'a>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'a [u8]>,
    ) -> Result<Self, DecodeError> {
        let next = Number(reader.read()?);
        let mut held = Held::default();
        let mut chunk = Reader::new(&[]);
        for _ in 0..read_count(reader)? {
            let number = Number(reader.read()?);
            let heard = Time::new(reader.read()?);
            if number < held.next || number >= next {
                return Err(DecodeError::Invalid);
            }
            if chunk.remaining() == 0 {
                chunk = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
            }
            let chain: Arc<[u8]> = chunk.bytes()?.into();
            held.next = number;
            held.add(*blake3::hash(&chain).as_bytes(), chain, heard);
        }
        chunk.finish()?;
        held.next = next;
        Ok(Self {
            held: Arc::new(held),
        })
    }
}

impl Held {
    /// Those that are to go, at `now`, for a chain of `len` bytes to have
    /// room, the longest unheard first: `None` when it would have none.
    fn leaving(&self, len: usize, now: Time) -> Option<Vec<Number>> {
        let after = self.taken.checked_add(len)?;
        let mut over = after.saturating_sub(ROOM);
        if over == 0 {
            return Some(Vec::new());
        }
        let idle = self.callers.iter();
        let mut idle: Vec<(Time, Number, usize)> = idle
            .filter(|(_, caller)| caller.heard.after(IDLE) < now)
            .map(|(number, caller)| (caller.heard, *number, caller.chain.len()))
            .collect();
        idle.sort_unstable();
        let mut gone = Vec::new();
        for (_, number, freed) in idle {
            gone.push(number);
            over = over.saturating_sub(freed);
            if over == 0 {
                return Some(gone);
            }
        }
        None
    }

    fn forget(&mut self, number: Number) {
        if let Some(caller) = self.callers.remove(&number) {
            let _number = self.numbers.remove(blake3::hash(&caller.chain).as_bytes());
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
        self.taken = self.taken.saturating_add(chain.len());
        let _none = self.numbers.insert(name, self.next);
        let _new = self.callers.insert(self.next, Caller { chain, heard });
        self.next = Number(next);
    }
}

#[cfg(test)]
mod tests;
