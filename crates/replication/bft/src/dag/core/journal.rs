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
//! # Record format
//!
//! Each record is a `oleaph_codec` frame, magic `ODJL`, version 1:
//!
//! ```text
//! 1 block:  a block as messages encode it
//! 2 parcel: its bytes
//! ```
//!
//! A parcel comes before the block that names it.

use std::io::{self, Write};
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Format};
use oleaph_wal::{Options, Start, Wal};

use super::{Config, Core, Step};
use crate::dag::block::{Block, Parcel};
use crate::dag::header::BlockId;

const FORMAT: Format = Format::new(*b"ODJL", 1);

const BLOCK: u8 = 1;
const PARCEL: u8 = 2;

/// What a member kept: the blocks, in the order it took them in, and
/// the parcels they name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    blocks: Vec<Block>,
    parcels: Vec<Parcel>,
}

impl Kept {
    /// The member of `config`, started again with what it kept.
    #[must_use]
    pub fn recover(self, config: Config) -> Core {
        Core::recover(config, self.blocks, self.parcels)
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
            other => return Err(DecodeError::Tag(other)),
        }
        reader.finish()
    }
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
    /// As [`Wal::append_batch`]. The blocks the step made are then not
    /// to be sent, as if the member had lost power before the event.
    pub fn keep(&mut self, core: &Core, step: &Step) -> oleaph_wal::Result<()> {
        let made = step.made().iter().map(|block| block.header().id());
        let held: Vec<BlockId> = step.taken().iter().copied().chain(made).collect();
        let mut records = Vec::new();
        for block in held.into_iter().filter_map(|name| core.block(name)) {
            let named = block.header().payload().apart();
            if let Some(parcel) = named.and_then(|named| core.parcel(named)) {
                records.push(record(PARCEL, |out| out.write_all(parcel.as_bytes()))?);
            }
            records.push(record(BLOCK, |out| block.encode(out))?);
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
