//! What a replica keeps on its disk: its term and vote, and its log, as
//! records of a write-ahead log.
//!
//! ```text
//! hard:   0 | term u64 | 0                  (no vote)
//!         0 | term u64 | 1 | voter u64
//! writes: 1 | keep u64 | count u32 | entry...
//! ```
//!
//! A `writes` record is one [`Write`]: the log keeps its first `keep`
//! entries and takes the record's entries after them. So a cut of the log
//! is never written on its own: the record that replaces the cut entries
//! carries it. Opening the journal replays the records in order, the
//! last `hard` record wins.
//!
//! A journal does no syncing of its own accord: [`Journal::write`] leaves
//! records in the file and [`Journal::sync`] makes everything written so
//! far durable with one `fdatasync`. On a signed log that is one
//! signature per sync, whatever the number of writes it covers.

use std::path::PathBuf;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_wal::{Lsn, Options, Start, Wal};

use crate::core::{Hard, Write};
use crate::log::Entry;
use crate::position::{Index, Term};

const HARD: u8 = 0;
const WRITES: u8 = 1;

const NOBODY: u8 = 0;
const VOTED: u8 = 1;

/// Why a journal could not be opened or written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JournalError {
    /// The write-ahead log failed.
    #[error(transparent)]
    Wal(#[from] oleaph_wal::Error),
    /// A record does not decode.
    #[error("journal record {lsn} does not decode: {reason}")]
    Record {
        /// Its position in the write-ahead log.
        lsn: Lsn,
        /// Why.
        reason: DecodeError,
    },
    /// A record keeps more entries than the records before it left.
    #[error("journal record {lsn} keeps {keep} entries of a log of {held}")]
    Gap {
        /// Its position in the write-ahead log.
        lsn: Lsn,
        /// How many it keeps.
        keep: Index,
        /// How many the log held.
        held: Index,
    },
    /// A command is too long for a record.
    #[error("an entry is too long to journal: {0}")]
    TooLong(#[from] std::io::Error),
}

/// What a journal held when it was opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Recovered {
    /// The last term and vote written.
    pub hard: Hard,
    /// The log.
    pub entries: Vec<Entry>,
}

/// One thing to journal.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Record<'a> {
    /// A new term or vote.
    Hard(Hard),
    /// A write to the log.
    Write(&'a Write),
}

/// A replica's term, vote and log on disk.
#[derive(Debug)]
pub struct Journal {
    wal: Wal,
    records: Vec<Vec<u8>>,
}

impl Journal {
    /// Opens the journal in `dir`, creating it when it does not exist, and
    /// returns what it holds.
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when the log cannot be opened or holds damage
    /// a crash cannot explain, and [`JournalError::Record`] or
    /// [`JournalError::Gap`] for a record no journal writes.
    pub fn open(
        dir: impl Into<PathBuf>,
        options: Options,
    ) -> Result<(Self, Recovered), JournalError> {
        let mut recovered = Recovered::default();
        let mut fault = None;
        let opened = Wal::open(dir, options, Start::Oldest, |lsn, payload| {
            replay(&mut recovered, lsn, payload).map_err(|error| {
                let message = error.to_string();
                fault = Some(error);
                message
            })
        });
        let (wal, _report) = match (opened, fault) {
            (_, Some(fault)) => return Err(fault),
            (opened, None) => opened?,
        };
        let journal = Self {
            wal,
            records: Vec::new(),
        };
        Ok((journal, recovered))
    }

    /// Writes `records`, in order and without syncing them.
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when the write fails, after which every call
    /// fails until the journal is opened again, and
    /// [`JournalError::TooLong`] for a command no record holds.
    pub fn write<'a>(
        &mut self,
        records: impl IntoIterator<Item = Record<'a>>,
    ) -> Result<(), JournalError> {
        self.records.clear();
        for record in records {
            self.records.push(match record {
                Record::Hard(hard) => encode_hard(hard),
                Record::Write(write) => encode_write(write)?,
            });
        }
        let _range = self.wal.write_batch(&self.records)?;
        Ok(())
    }

    /// Makes everything written so far durable.
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when the sync fails, after which every call
    /// fails until the journal is opened again.
    pub fn sync(&mut self) -> Result<(), JournalError> {
        Ok(self.wal.sync()?)
    }
}

fn encode_hard(hard: Hard) -> Vec<u8> {
    let mut out = vec![HARD];
    out.extend_from_slice(&hard.term().get().to_le_bytes());
    match hard.vote() {
        None => out.push(NOBODY),
        Some(voter) => {
            out.push(VOTED);
            out.extend_from_slice(&voter.get().to_le_bytes());
        }
    }
    out
}

fn encode_write(write: &Write) -> Result<Vec<u8>, JournalError> {
    let mut out = vec![WRITES];
    out.extend_from_slice(&write.keep().get().to_le_bytes());
    let entries = write.entries();
    let count = u32::try_from(entries.len())
        .map_err(|_| std::io::Error::other(format!("{} entries in one write", entries.len())))?;
    out.extend_from_slice(&count.to_le_bytes());
    for entry in entries {
        entry.encode(&mut out)?;
    }
    Ok(out)
}

fn replay(recovered: &mut Recovered, lsn: Lsn, payload: &[u8]) -> Result<(), JournalError> {
    let undecodable = |reason| JournalError::Record { lsn, reason };
    let mut reader = Reader::new(payload);
    match reader.read::<u8>().map_err(undecodable)? {
        HARD => {
            let term = Term::new(reader.read().map_err(undecodable)?);
            let vote = match reader.read::<u8>().map_err(undecodable)? {
                NOBODY => None,
                VOTED => Some(NodeId::new(reader.read().map_err(undecodable)?)),
                other => return Err(undecodable(DecodeError::Tag(other))),
            };
            recovered.hard = Hard::new(term, vote);
        }
        WRITES => {
            let keep = Index::new(reader.read().map_err(undecodable)?);
            let held = Index::ZERO
                .plus(recovered.entries.len())
                .unwrap_or(Index::ZERO);
            let kept = usize::try_from(keep.get())
                .ok()
                .filter(|_| keep <= held)
                .ok_or(JournalError::Gap { lsn, keep, held })?;
            recovered.entries.truncate(kept);
            let count: u32 = reader.read().map_err(undecodable)?;
            for _ in 0..count {
                recovered
                    .entries
                    .push(Entry::decode(&mut reader).map_err(undecodable)?);
            }
        }
        other => return Err(undecodable(DecodeError::Tag(other))),
    }
    reader.finish().map_err(undecodable)
}

#[cfg(test)]
mod tests;
