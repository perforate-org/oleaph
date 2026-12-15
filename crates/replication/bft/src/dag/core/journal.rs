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
//! blocks the member starts again with and the base after them, syncs,
//! and lets go of all it wrote before. The base says how many records
//! before it go with it: until it is written whole, what was written
//! before counts, and the blocks written twice are the same blocks.
//!
//! # Record format
//!
//! Each record is a `oleaph_codec` frame, magic `ODJL`, version 1:
//!
//! ```text
//! 1 block:  a block as messages encode it
//! 2 parcel: its bytes
//! 3 base:   how many blocks, then how many parcels, the member
//!           starts again with, and the base as it encodes itself
//! ```
//!
//! A parcel comes before the block that names it. Of what comes before
//! a base, the last blocks and parcels count, as many as it says.

use std::io::{self, Write};
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Format};
use oleaph_wal::{Lsn, Options, Start, Wal};

use super::{Config, Core, Step};
use crate::dag::block::{Block, Parcel};
use crate::dag::ledger::Base;
use crate::wire::{put_count, read_count};

const FORMAT: Format = Format::new(*b"ODJL", 1);

const BLOCK: u8 = 1;
const PARCEL: u8 = 2;
const BASE: u8 = 3;

/// What a member kept: where it starts again, if not where the
/// committee did, the blocks, in the order it took them in, and the
/// parcels they name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    base: Option<Base>,
    blocks: Vec<Block>,
    parcels: Vec<Parcel>,
}

impl Kept {
    /// The member of `config`, started again with what it kept.
    #[must_use]
    pub fn recover(self, config: Config) -> Core {
        match self.base {
            Some(base) => Core::resume(config, base, self.blocks, self.parcels),
            None => Core::recover(config, self.blocks, self.parcels),
        }
    }

    /// Where the member starts again, if not where the committee did.
    #[must_use]
    pub const fn base(&self) -> Option<&Base> {
        self.base.as_ref()
    }

    /// The blocks, in the order the member took them in.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Notes the record `bytes`.
    fn note(&mut self, bytes: &[u8]) -> Result<(), DecodeError> {
        let mut reader = FORMAT.read(bytes)?;
        match reader.read::<u8>()? {
            BLOCK => self.blocks.push(Block::decode(&mut reader)?),
            PARCEL => {
                let parcel = Parcel::new(reader.rest().to_vec());
                self.parcels.push(parcel.map_err(|_| DecodeError::Invalid)?);
            }
            BASE => {
                let blocks = last(&mut self.blocks, read_count(&mut reader)?)?;
                let parcels = last(&mut self.parcels, read_count(&mut reader)?)?;
                let base = Some(Base::decode(&mut reader)?);
                *self = Self {
                    base,
                    blocks,
                    parcels,
                };
            }
            other => return Err(DecodeError::Tag(other)),
        }
        reader.finish()
    }
}

/// The last `count` of `kept`.
fn last<T>(kept: &mut Vec<T>, count: u32) -> Result<Vec<T>, DecodeError> {
    let count = usize::try_from(count).map_err(|_| DecodeError::Invalid)?;
    let before = kept.len().checked_sub(count);
    Ok(kept.split_off(before.ok_or(DecodeError::Invalid)?))
}

/// A member's write-ahead log.
#[derive(Debug)]
pub struct Journal {
    wal: Wal,
}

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
        let (wal, _report) = Wal::open(dir.into(), options, Start::Oldest, |_, bytes| {
            kept.note(bytes)
        })?;
        Ok((Self { wal }, kept))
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
        if let Some(base) = step.base() {
            return self.turn(core, base);
        }
        let made = step.made().iter().map(|block| block.header().id());
        let held = step.taken().iter().copied().chain(made);
        let held = held.filter_map(|name| core.block(name));
        let records = records(core, held)?;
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

    /// Writes down the blocks `core`'s member starts again with and
    /// `base` after them, syncs, and lets go of what it wrote before.
    fn turn(&mut self, core: &Core, base: &Base) -> oleaph_wal::Result<()> {
        let mut records = records(core, core.held())?;
        let blocks = core.held().count();
        let parcels = records.len().saturating_sub(blocks);
        records.push(record(BASE, |out| {
            put_count(out, blocks)?;
            put_count(out, parcels)?;
            base.encode(out)
        })?);
        let at = self.wal.next_lsn();
        let _written = self.wal.append_batch(records)?;
        if let Some(before) = at.get().checked_sub(1) {
            let _purged = self.wal.purge_through(Lsn::new(before))?;
        }
        Ok(())
    }
}

/// The records of `blocks`, each after the parcel it names, as `core`
/// holds it.
fn records<'a>(core: &Core, blocks: impl Iterator<Item = &'a Block>) -> io::Result<Vec<Vec<u8>>> {
    let mut records = Vec::new();
    for block in blocks {
        let named = block.header().payload().apart();
        if let Some(parcel) = named.and_then(|named| core.parcel(named)) {
            records.push(record(PARCEL, |out| out.write_all(parcel.as_bytes()))?);
        }
        records.push(record(BLOCK, |out| block.encode(out))?);
    }
    Ok(records)
}

/// The record of `tag` with what `body` writes.
fn record(tag: u8, body: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> io::Result<Vec<u8>> {
    FORMAT.write(Vec::new(), |out| {
        out.write_all(&[tag])?;
        body(out)
    })
}

#[cfg(test)]
mod tests;
