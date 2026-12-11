//! What a replica keeps on its disk: its term and vote, and its log, as
//! records of a write-ahead log.
//!
//! ```text
//! hard:    0 | term u64 | vote | keeping u8 | recall u8 | incarnation u64
//! vote:    0                                  (no vote)
//!          1 | voter u64
//! keeping: 0 synced, 1 loose
//! recall:  0 whole, 1 forgetful
//! writes:  1 | keep u64 | count u32 | entry...
//! restart: 2 | hard (as above, without its tag) | base | count u32 | entry...
//!            | count u32 | testimony...
//! witness: 3 | testimony
//! ```
//!
//! A `writes` record is one [`Write`]: the log keeps its first `keep`
//! entries and takes the record's entries after them. So a cut of the log
//! is never written on its own: the record that replaces the cut entries
//! carries it. Opening the journal replays the records in order, the
//! last `hard` record wins.
//!
//! A `witness` record is a record of a write on the fast path the
//! replica witnessed ([`Testimony`]). Forgetting one is not journaled: a
//! replica that starts forgets again the records of the writes it commits
//! again.
//!
//! A `restart` record holds everything a replica keeps once a snapshot
//! takes the place of its first entries: its term and vote, the
//! snapshot's base and the entries after it, and the records it holds as
//! a witness. Nothing before it counts, so
//! once it is synced the journal deletes what it can of the records
//! before it.
//!
//! A journal does no syncing of its own accord: [`Journal::write`] leaves
//! records in the file and [`Journal::sync`] makes everything written so
//! far durable with one `fdatasync`. On a signed log that is one
//! signature per sync, whatever the number of writes it covers.
//! [`Journal::protect`] turns signing on or off, from the next record on.

use std::path::PathBuf;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_wal::{Lsn, Options, Protection, Start, Tidy, Wal};

use crate::core::{Hard, Keeping, Recall, Write};
use crate::log::{Base, Entry, Testimony};
use crate::position::{Incarnation, Index, Term};

const HARD: u8 = 0;
const WRITES: u8 = 1;
const RESTART: u8 = 2;
const WITNESS: u8 = 3;

const NOBODY: u8 = 0;
const VOTED: u8 = 1;

const SYNCED: u8 = 0;
const LOOSE: u8 = 1;

const WHOLE: u8 = 0;
const FORGETFUL: u8 = 1;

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
    /// A record keeps more entries than the records before it left, or
    /// fewer than the snapshot before it holds.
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
    /// Where the snapshot that takes the place of the log's first entries
    /// ends.
    pub base: Base,
    /// The log after the snapshot.
    pub entries: Vec<Entry>,
    /// The records it held as a witness, some of which may be of writes
    /// it committed.
    pub testimony: Vec<Testimony>,
}

/// One thing to journal.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Record<'a> {
    /// A new term or vote.
    Hard(Hard),
    /// A write to the log.
    Write(&'a Write),
    /// A snapshot in place of the log's first entries: everything the
    /// replica keeps from now on.
    Restart {
        /// The term and vote.
        hard: Hard,
        /// Where the snapshot ends.
        base: &'a Base,
        /// The log after it.
        entries: &'a [Entry],
        /// The records it holds as a witness.
        testimony: &'a [Testimony],
    },
    /// A record of a write on the fast path it witnessed.
    Witness(&'a Testimony),
}

/// A replica's term, vote and log on disk.
#[derive(Debug)]
pub struct Journal {
    wal: Wal,
    records: Vec<Vec<u8>>,
    /// The last restart record written and not yet synced.
    restart: Option<Lsn>,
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
            restart: None,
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
        let mut restart = None;
        for record in records {
            self.records.push(match record {
                Record::Hard(hard) => encode_hard(hard),
                Record::Write(write) => encode_write(write)?,
                Record::Restart {
                    hard,
                    base,
                    entries,
                    testimony,
                } => {
                    restart = Some(self.records.len());
                    encode_restart(hard, base, entries, testimony)?
                }
                Record::Witness(record) => {
                    let mut out = vec![WITNESS];
                    record.encode(&mut out)?;
                    out
                }
            });
        }
        let range = self.wal.write_batch(&self.records)?;
        if let Some(at) = restart {
            let first = range.map_or_else(|| self.wal.next_lsn(), oleaph_wal::LsnRange::first);
            let offset = u64::try_from(at).unwrap_or(u64::MAX);
            self.restart = Some(Lsn::new(first.get().saturating_add(offset)));
        }
        Ok(())
    }

    /// Protects the records written from now on as `protection` says;
    /// what was written before is synced first.
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when the journal was not opened
    /// [`Integrity::Keyed`](oleaph_wal::Integrity::Keyed) or a new segment
    /// cannot be made, after which every call fails until the journal is
    /// opened again.
    pub fn protect(&mut self, protection: Protection) -> Result<(), JournalError> {
        Ok(self.wal.protect(protection)?)
    }

    /// Makes everything written so far durable, and then deletes what it
    /// can of the records before the last restart record.
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when the sync or a deletion fails, after which
    /// every call fails until the journal is opened again.
    pub fn sync(&mut self) -> Result<(), JournalError> {
        self.wal.sync()?;
        if let Some(restart) = self.restart.take()
            && let Some(before) = restart.get().checked_sub(1)
        {
            let _deleted = self.wal.purge_through(Lsn::new(before))?;
        }
        Ok(())
    }

    /// Takes a step of removing the records it deleted, and says whether
    /// more are left: see [`Wal::tidy`].
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when a file cannot be cut or removed.
    pub fn tidy(&mut self) -> Result<Tidy, JournalError> {
        Ok(self.wal.tidy()?)
    }

    /// Whether records it deleted are left to remove: see [`Wal::tidy`].
    #[must_use]
    pub fn tidiness(&self) -> Tidy {
        self.wal.tidiness()
    }
}

fn encode_hard(hard: Hard) -> Vec<u8> {
    let mut out = vec![HARD];
    put_hard(&mut out, hard);
    out
}

fn put_hard(out: &mut Vec<u8>, hard: Hard) {
    out.extend_from_slice(&hard.term().get().to_le_bytes());
    match hard.vote() {
        None => out.push(NOBODY),
        Some(voter) => {
            out.push(VOTED);
            out.extend_from_slice(&voter.get().to_le_bytes());
        }
    }
    out.push(match hard.keeping() {
        Keeping::Synced => SYNCED,
        Keeping::Loose => LOOSE,
    });
    out.push(match hard.recall() {
        Recall::Whole => WHOLE,
        Recall::Forgetful => FORGETFUL,
    });
    out.extend_from_slice(&hard.incarnation().get().to_le_bytes());
}

fn encode_write(write: &Write) -> Result<Vec<u8>, JournalError> {
    let mut out = vec![WRITES];
    out.extend_from_slice(&write.keep().get().to_le_bytes());
    put_entries(&mut out, write.entries())?;
    Ok(out)
}

fn encode_restart(
    hard: Hard,
    base: &Base,
    entries: &[Entry],
    testimony: &[Testimony],
) -> Result<Vec<u8>, JournalError> {
    let mut out = vec![RESTART];
    put_hard(&mut out, hard);
    base.encode(&mut out)?;
    put_entries(&mut out, entries)?;
    let count = u32::try_from(testimony.len())
        .map_err(|_| std::io::Error::other(format!("{} records in one record", testimony.len())))?;
    out.extend_from_slice(&count.to_le_bytes());
    for record in testimony {
        record.encode(&mut out)?;
    }
    Ok(out)
}

fn put_entries(out: &mut Vec<u8>, entries: &[Entry]) -> Result<(), JournalError> {
    let count = u32::try_from(entries.len())
        .map_err(|_| std::io::Error::other(format!("{} entries in one record", entries.len())))?;
    out.extend_from_slice(&count.to_le_bytes());
    for entry in entries {
        entry.encode(out)?;
    }
    Ok(())
}

fn replay(recovered: &mut Recovered, lsn: Lsn, payload: &[u8]) -> Result<(), JournalError> {
    let undecodable = |reason| JournalError::Record { lsn, reason };
    let mut reader = Reader::new(payload);
    match reader.read::<u8>().map_err(undecodable)? {
        HARD => recovered.hard = read_hard(&mut reader).map_err(undecodable)?,
        WRITES => {
            let keep = Index::new(reader.read().map_err(undecodable)?);
            let start = recovered.base.last().index();
            let held = start.plus(recovered.entries.len()).unwrap_or(start);
            if keep < start || keep > held {
                return Err(JournalError::Gap { lsn, keep, held });
            }
            recovered.entries.truncate(keep.since(start));
            read_entries(&mut reader, &mut recovered.entries).map_err(undecodable)?;
        }
        RESTART => {
            recovered.hard = read_hard(&mut reader).map_err(undecodable)?;
            recovered.base = Base::decode(&mut reader).map_err(undecodable)?;
            recovered.entries.clear();
            read_entries(&mut reader, &mut recovered.entries).map_err(undecodable)?;
            recovered.testimony.clear();
            let count: u32 = reader.read().map_err(undecodable)?;
            for _ in 0..count {
                recovered
                    .testimony
                    .push(Testimony::decode(&mut reader).map_err(undecodable)?);
            }
        }
        WITNESS => recovered
            .testimony
            .push(Testimony::decode(&mut reader).map_err(undecodable)?),
        other => return Err(undecodable(DecodeError::Tag(other))),
    }
    reader.finish().map_err(undecodable)
}

fn read_hard(reader: &mut Reader<'_>) -> Result<Hard, DecodeError> {
    let term = Term::new(reader.read()?);
    let vote = match reader.read::<u8>()? {
        NOBODY => None,
        VOTED => Some(NodeId::new(reader.read()?)),
        other => return Err(DecodeError::Tag(other)),
    };
    let keeping = match reader.read::<u8>()? {
        SYNCED => Keeping::Synced,
        LOOSE => Keeping::Loose,
        other => return Err(DecodeError::Tag(other)),
    };
    let recall = match reader.read::<u8>()? {
        WHOLE => Recall::Whole,
        FORGETFUL => Recall::Forgetful,
        other => return Err(DecodeError::Tag(other)),
    };
    let incarnation = Incarnation::new(reader.read()?);
    Ok(Hard::new(term, vote)
        .kept(keeping, recall)
        .incarnated(incarnation))
}

fn read_entries(reader: &mut Reader<'_>, entries: &mut Vec<Entry>) -> Result<(), DecodeError> {
    let count: u32 = reader.read()?;
    for _ in 0..count {
        entries.push(Entry::decode(reader)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
