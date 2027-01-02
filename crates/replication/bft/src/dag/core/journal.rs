//! What a member writes down before it sends a block it made, and what
//! it reads back when it starts again.
//!
//! A member that forgot a block it sent could make another of that
//! round. So a [`Journal`] appends the blocks a [`Step`] made to a
//! write-ahead log, with every block the member took in before them and
//! the parcels they name, and syncs once: only then are the blocks
//! sent. The blocks a step took in and made none after wait for the
//! next sync, and a loss of power takes them: the others send them
//! again. [`Journal::open`] reads the log back as [`Kept`], for
//! [`Core::recover`].
//!
//! A member that lets old blocks go starts again from a [`Base`], once
//! its node holds the state there: the journal then writes down the
//! base, which says since which record the blocks go with it, syncs,
//! and lets go of those before. The blocks the member starts again with
//! are written already, all since that record: writing them again would
//! hold the member up for as long as a checkpoint's worth of blocks
//! takes to reach the disk. One that starts again from a state it took
//! from the others, or in another epoch, does write the few blocks it
//! holds then again, and the base goes with those. Until a base is
//! written whole, what was written before counts, and the blocks
//! written twice are the same blocks.
//!
//! # Record format
//!
//! Each record is a `oleaph_codec` frame, magic `ODJL`, version 1. It
//! holds a tag, and what the tag says. A block and a parcel go in as they
//! travel: their author packed the commands, and packing them again took
//! milliseconds of each round to save a hundredth of the bytes. The others
//! are packed here, as one LZ4 block after its length, `u32`.
//!
//! ```text
//! 1 block:  a block as messages encode it
//! 2 parcel: its bytes as its author packed them
//! 3 base:   packed, the position of the first record that goes with it,
//!           `u64`, and the base as it encodes itself
//! 4 epoch:  as a base, with the epoch the member sits in, as
//!           [`Handover`] encodes itself, before the base
//! 5 closing: packed, the end of that epoch, as [`Closing`] encodes
//!           itself: the member makes no block of it from there on
//! ```
//!
//! A parcel comes before the block that names it. Of what comes before
//! a base, the blocks and parcels since the record it names count.
//! Blocks of rounds the member keeps none of from the base may be among
//! them: [`Core::resume`] passes them over.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;

use lz4_flex::block::{compress_prepend_size, decompress_size_prepended};
use oleaph_codec::{DecodeError, Format, Reader};
use oleaph_wal::{Lsn, Options, Payload, Start, Wal};

use super::{Closing, Config, Core, Handover, Step};
use crate::dag::ledger::Base;
use crate::dag::{Block, BlockId, Parcel, Round};

const FORMAT: Format = Format::new(*b"ODJL", 1);

const BLOCK: u8 = 1;
const PARCEL: u8 = 2;
const BASE: u8 = 3;
const EPOCH: u8 = 4;
const CLOSING: u8 = 5;

/// Things read back, in the order they were written, each with the
/// position of its record.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Written<T> {
    at: Vec<Lsn>,
    held: Vec<T>,
}

impl<T> Default for Written<T> {
    fn default() -> Self {
        Self {
            at: Vec::new(),
            held: Vec::new(),
        }
    }
}

impl<T> Written<T> {
    /// Adds `one`, of the record at `at`, which comes after the others.
    fn push(&mut self, at: Lsn, one: T) {
        self.at.push(at);
        self.held.push(one);
    }

    /// Lets go of those before the record at `from`.
    fn since(&mut self, from: Lsn) {
        let before = self.at.partition_point(|at| *at < from);
        self.at.drain(..before).for_each(drop);
        self.held.drain(..before).for_each(drop);
    }
}

/// What a member kept: where it starts again, if not where the
/// committee did, the blocks, in the order it took them in, and the
/// parcels they name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    handover: Option<Handover>,
    closing: Option<Closing>,
    base: Option<Base>,
    blocks: Written<Block>,
    parcels: Written<Parcel>,
}

impl Kept {
    /// The member of `config`, which is of the epoch it sits in
    /// ([`Kept::handover`]), started again with what it kept.
    #[must_use]
    pub fn recover(self, config: Config) -> Core {
        match self.base {
            Some(base) => Core::resume(config, base, self.blocks.held, self.parcels.held),
            None => Core::recover(config, self.blocks.held, self.parcels.held),
        }
    }

    /// The epoch the member sits in, if not the committee's first that
    /// it knows of, and what the epoch before left it.
    #[must_use]
    pub const fn handover(&self) -> Option<&Handover> {
        self.handover.as_ref()
    }

    /// How the epoch the member sits in ended, if it closed that and
    /// went on to no other.
    #[must_use]
    pub const fn closing(&self) -> Option<&Closing> {
        self.closing.as_ref()
    }

    /// Where the member starts again, if not where the committee did.
    #[must_use]
    pub const fn base(&self) -> Option<&Base> {
        self.base.as_ref()
    }

    /// The same, of a member that starts again at `base`, where it has the
    /// state its shard kept, if that is after where it would: it stopped
    /// before it wrote that down.
    #[must_use]
    pub fn reaching(mut self, base: Base) -> Self {
        let own = self.base.take();
        let own = own.filter(|own| own.height() >= base.height());
        self.base = Some(own.unwrap_or(base));
        self
    }

    /// The blocks, in the order the member took them in.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.blocks.held
    }

    /// Notes the record `bytes`, at `at`.
    fn note(&mut self, at: Lsn, bytes: &[u8]) -> Result<(), DecodeError> {
        let (tag, held) = unpack(bytes)?;
        let mut reader = Reader::new(&held);
        match tag {
            BLOCK => self.blocks.push(at, Block::decode(&mut reader)?),
            PARCEL => {
                let parcel = Parcel::unpack(reader.rest().to_vec())?;
                self.parcels.push(at, parcel);
            }
            tag @ (BASE | EPOCH) => {
                let from = Lsn::new(reader.read()?);
                // Once in a later epoch, a member writes that with each
                // base.
                let handover = match tag {
                    EPOCH => Some(Handover::decode(&mut reader)?),
                    _ => None,
                };
                let base = Some(Base::decode(&mut reader)?);
                self.handover = handover;
                self.closing = None;
                self.base = base;
                self.blocks.since(from);
                self.parcels.since(from);
            }
            CLOSING => self.closing = Some(Closing::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        }
        reader.finish()
    }
}

/// A member's write-ahead log.
#[derive(Debug)]
pub struct Journal {
    wal: Wal,
    /// The epoch the member sits in, if not the first it knew of:
    /// written with each base, for what was written before goes.
    handover: Option<Handover>,
    /// Since which record every block of each round is written, of the
    /// rounds it keeps blocks of.
    since: BTreeMap<Round, Lsn>,
    /// Which record each block written is, of those not let go.
    written: BTreeMap<BlockId, Lsn>,
    /// The next record as of the last beats, and how many they are.
    idle: (Lsn, u32),
}

/// How many beats nothing is written before the journal gives back the disk
/// space it holds for records to come.
const IDLE: u32 = 100;

impl Journal {
    /// Opens the journal in `dir`, creating it when it does not exist,
    /// and reads back what the member kept.
    ///
    /// # Errors
    ///
    /// As [`Wal::open`], with [`oleaph_wal::Error::Replay`] for a record
    /// this build does not read.
    pub fn open(dir: impl Into<PathBuf>, options: Options) -> oleaph_wal::Result<(Self, Kept)> {
        let mut kept = Kept::default();
        let (wal, _report) = Wal::open(dir.into(), options, Start::Oldest, |at, bytes| {
            kept.note(at, bytes)
        })?;
        let handover = kept.handover.clone();
        let mut journal = Self {
            wal,
            handover,
            since: BTreeMap::new(),
            written: BTreeMap::new(),
            idle: (Lsn::ZERO, 0),
        };
        // A parcel comes just before the block that names it.
        for (block, at) in kept.blocks.held.iter().zip(&kept.blocks.at) {
            let apart = block.header().payload().apart();
            let from = apart.and_then(|_| at.get().checked_sub(1)).map(Lsn::new);
            journal.note(block, from.unwrap_or(*at), *at);
        }
        Ok((journal, kept))
    }

    /// Writes down what `step` had `core`'s member take in and make,
    /// and syncs if it made a block: call it before any block of the
    /// step is sent.
    ///
    /// # Errors
    ///
    /// As [`Wal::append_batch`] and [`Wal::tidy`]. The blocks the step
    /// made are then not to be sent, as if the member had lost power
    /// before the event.
    pub fn keep(&mut self, core: &Core, step: &Step) -> oleaph_wal::Result<()> {
        // What it let go of leaves the disk a little with each step.
        let _left = self.wal.tidy()?;
        let made = step.made().iter().map(|block| block.header().id());
        let held = step.taken().iter().copied().chain(made);
        let held: Vec<&Block> = held.filter_map(|name| core.block(name)).collect();
        let mut records = self.records(core, held);
        if let Some(base) = step.base() {
            let kept = core.kept();
            self.since
                .retain(|round, _| kept(*round) || *round == core.round());
            let next = self.wal.next_lsn();
            let from = self.since.values().min().copied().unwrap_or(next);
            records.push(Record::Packed(self.based(from, base)?));
            return self.start(from, records);
        }
        if records.is_empty() {
            return Ok(());
        }
        // A block of its own goes out next: one sync, which makes what
        // was written before it durable too.
        let _written = if step.made().is_empty() {
            self.wal.write_batch(records)?
        } else {
            self.wal.append_batch(records)?
        };
        Ok(())
    }

    /// Some time passed: after enough of it with nothing written, gives back
    /// the disk space held for records to come.
    ///
    /// # Errors
    ///
    /// As [`Wal::rest`].
    pub fn beat(&mut self) -> oleaph_wal::Result<()> {
        let next = self.wal.next_lsn();
        let (since, beats) = self.idle;
        let beats = if since == next {
            beats.saturating_add(1)
        } else {
            0
        };
        self.idle = (next, beats);
        if beats == IDLE {
            self.wal.rest()?;
        }
        Ok(())
    }

    /// The block `id`, read back from the disk, if it is written and not
    /// let go.
    ///
    /// # Errors
    ///
    /// As [`Wal::read`], or [`oleaph_wal::Error::Replay`] when the record
    /// is no block.
    pub fn block(&self, id: BlockId) -> oleaph_wal::Result<Option<Block>> {
        let Some(lsn) = self.written.get(&id).copied() else {
            return Ok(None);
        };
        let read = self.wal.read(lsn)?;
        let block = read.as_deref().map(block).transpose();
        block.map_err(|source| oleaph_wal::Error::Replay {
            lsn,
            source: source.into(),
        })
    }

    /// The records of `blocks`, each after the parcel it names, as `core`
    /// holds it. They are noted as the next the log holds: they are to be
    /// written first of all.
    fn records<'a>(
        &mut self,
        core: &'a Core,
        blocks: impl IntoIterator<Item = &'a Block>,
    ) -> Vec<Record<'a>> {
        let mut records = Vec::new();
        let mut next = self.wal.next_lsn();
        for block in blocks {
            let from = next;
            let named = block.header().payload().apart();
            if let Some(parcel) = named.and_then(|named| core.parcel(named)) {
                records.push(Record::Parcel(parcel));
                next = next.next();
            }
            records.push(Record::Block(block));
            self.note(block, from, next);
            next = next.next();
        }
        records
    }

    /// Notes that `block` is written as the record at `at`, and with it
    /// what it needs since the one at `from`.
    fn note(&mut self, block: &Block, from: Lsn, at: Lsn) {
        let header = block.header();
        let _first = self.since.entry(header.round()).or_insert(from);
        let _before = self.written.insert(header.id(), at);
    }

    /// Writes down that `core`'s member starts again at `base`, the
    /// ledger as of a state its node took from the others, with the
    /// blocks it holds, and lets go of what it wrote before.
    ///
    /// # Errors
    ///
    /// As [`Journal::keep`].
    pub fn rebase(&mut self, core: &Core, base: &Base) -> oleaph_wal::Result<()> {
        self.turn(core, base)
    }

    /// Notes that the disk holds what it wrote down last, as [`Wal::settle`]
    /// does, for a member that rests: damage to that is told from a write
    /// that a stop cut short then.
    ///
    /// # Errors
    ///
    /// As [`Wal::settle`].
    pub fn settle(&mut self) -> oleaph_wal::Result<()> {
        self.wal.settle()
    }

    /// Writes down that the member closed its epoch, and syncs: call it
    /// before anyone is shown `closing`, for the member makes no block of
    /// that epoch after it, also once it starts again.
    ///
    /// # Errors
    ///
    /// As [`Wal::append_batch`].
    pub fn close(&mut self, closing: &Closing) -> oleaph_wal::Result<()> {
        let closing = packed(CLOSING, |out| closing.encode(out))?;
        self.wal.append_batch(vec![closing]).map(drop)
    }

    /// Writes down that `core`'s member sits in the epoch of
    /// `handover` from now on, which starts at `base`, and lets go of
    /// what it wrote in the epoch before.
    ///
    /// # Errors
    ///
    /// As [`Journal::keep`].
    pub fn succeed(
        &mut self,
        handover: Handover,
        core: &Core,
        base: &Base,
    ) -> oleaph_wal::Result<()> {
        self.handover = Some(handover);
        self.turn(core, base)
    }

    /// Writes down the blocks `core`'s member starts again with and
    /// `base` after them, syncs, and lets go of what it wrote before.
    fn turn(&mut self, core: &Core, base: &Base) -> oleaph_wal::Result<()> {
        let from = self.wal.next_lsn();
        self.since.clear();
        let mut records = self.records(core, core.held());
        records.push(Record::Packed(self.based(from, base)?));
        self.start(from, records)
    }

    /// The record that the member starts again at `base`, with the
    /// blocks since the record at `from`.
    fn based(&self, from: Lsn, base: &Base) -> io::Result<Vec<u8>> {
        let tag = self.handover.as_ref().map_or(BASE, |_| EPOCH);
        packed(tag, |out| {
            out.write_all(&from.get().to_le_bytes())?;
            if let Some(handover) = &self.handover {
                handover.encode(out)?;
            }
            base.encode(out)
        })
    }

    /// Writes down `records`, the last a base that goes with what is
    /// written since `from`, syncs, and lets go of what is before.
    fn start(&mut self, from: Lsn, records: Vec<Record<'_>>) -> oleaph_wal::Result<()> {
        self.wal.part()?;
        let _written = self.wal.append_batch(records)?;
        if let Some(before) = from.get().checked_sub(1) {
            let _purged = self.wal.purge_through(Lsn::new(before))?;
        }
        self.written.retain(|_, at| from.le(at));
        Ok(())
    }
}

/// A record of the journal, which writes itself into the log.
#[derive(Debug)]
enum Record<'a> {
    Block(&'a Block),
    Parcel(&'a Parcel),
    /// One that [`packed`] made.
    Packed(Vec<u8>),
}

impl Payload for Record<'_> {
    fn put(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Block(block) => plain(BLOCK, out, |out| block.encode(out)),
            Self::Parcel(parcel) => plain(PARCEL, out, |out| out.write_all(parcel.packed())),
            Self::Packed(bytes) => bytes.put(out),
        }
    }
}

/// The block that the record `bytes` holds.
fn block(bytes: &[u8]) -> Result<Block, DecodeError> {
    let (tag, held) = unpack(bytes)?;
    if tag != BLOCK {
        return Err(DecodeError::Tag(tag));
    }
    let mut reader = Reader::new(&held);
    let block = Block::decode(&mut reader)?;
    reader.finish()?;
    Ok(block)
}

/// Appends to `out` the record of `tag` with what `body` writes, as it is.
fn plain(
    tag: u8,
    out: &mut Vec<u8>,
    body: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let _out = FORMAT.write(out, |out| {
        out.write_all(&[tag])?;
        body(out)
    })?;
    Ok(())
}

/// The record of `tag` with what `body` writes, packed.
fn packed(tag: u8, body: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> io::Result<Vec<u8>> {
    let mut held = Vec::new();
    body(&mut held)?;
    let mut record = Vec::new();
    plain(tag, &mut record, |out| {
        out.write_all(&compress_prepend_size(&held))
    })?;
    Ok(record)
}

/// The tag of the record `bytes`, and what it holds under it.
fn unpack(bytes: &[u8]) -> Result<(u8, Cow<'_, [u8]>), DecodeError> {
    let mut reader = FORMAT.read(bytes)?;
    let tag = reader.read()?;
    let held = reader.rest();
    let held = match tag {
        BLOCK | PARCEL => Cow::Borrowed(held),
        _ => Cow::Owned(decompress_size_prepended(held).map_err(|_| DecodeError::Invalid)?),
    };
    Ok((tag, held))
}

#[cfg(test)]
mod tests;
