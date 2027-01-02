//! What a replica keeps on its disk: its term and vote, and its log, as
//! records of a write-ahead log.
//!
//! ```text
//! hard:    0 | term u64 | vote | keeping u8 | recall u8 | incarnation u64
//!            | ended u64 u64 | left u64       (an index and its term, an index)
//!            | renewed u64                    (an index)
//! vote:    0                                  (no vote)
//!          1 | candidate u64 | its incarnation u64
//! keeping: 0 synced, 1 loose
//! recall:  0 whole, 1 forgetful, 2 damaged, 3 empty, 4 lost, 5 founding
//! writes:  1 | keep u64 | count u32 | entry...
//! restart: 2 | hard (as above, without its tag) | base | count u32 | entry...
//!            | count u32 | testimony...
//! witness: 3 | testimony
//! piece:   4 | bytes                          (the first of a record)
//!          5 | bytes                          (one after it)
//!          6 | bytes                          (its last)
//! packed:  7 | stretch...                     (a record, in stretches)
//! stretch: count u32 | bytes as oleaph_packed packs them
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
//! before it. What it cannot delete, for it shares a file with the
//! restart, may begin anywhere: a journal that does not begin with its
//! first record is read from its first `restart` on.
//!
//! A record longer than one of the write-ahead log goes in as `piece`s
//! (see [`pieces`]).
//!
//! The entries of a write are mostly of a kind. So a record of more than a few
//! goes in packed if that is shorter, and a long one a stretch at a time: a
//! restart after many writes is never in memory as a whole but packed.
//!
//! A journal does no syncing of its own accord: [`Journal::write`] leaves
//! records in the file and [`Journal::sync`] makes everything written so
//! far durable with one `fdatasync`. On a signed log that is one
//! signature per sync, whatever the number of writes it covers.
//! [`Journal::protect`] turns signing on or off, from the next record on.
//!
//! # Damage
//!
//! [`Journal::open`] refuses a journal whose disk lost records it had
//! synced. [`recover_journal`] opens it up to there: the replica takes the
//! rest from its leader. The term, the vote and what it acknowledged may
//! have been among what is lost, so it recalls nothing
//! ([`Recall::Lost`](crate::Recall::Lost)), in an incarnation it was never
//! in. An empty file `lost` beside the segments says so from before the
//! damaged records are set aside until the journal itself does: a crash
//! meanwhile leaves none that looks whole.

mod damage;
pub use self::damage::recover_journal;
mod pieces;

use std::borrow::Cow;
use std::io;
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_packed::{pack, unpack};
use oleaph_wal::{
    Damage, Error, Lsn, LsnRange, MAX_PAYLOAD_LEN, Options, Payload, Protection, RecoveryReport,
    Start, Tidy, Wal,
};

use crate::core::{Ballot, Hard, Keeping, Recall, Write};
use crate::log::{self, Base, Entry, Testimony};
use crate::members::Members;
use crate::position::{Incarnation, Index, Position, Term};

use self::pieces::{Pieces, Read};

const HARD: u8 = 0;
const WRITES: u8 = 1;
const RESTART: u8 = 2;
const WITNESS: u8 = 3;
const PACKED: u8 = 7;

/// The shortest record that may go in packed: fewer bytes hold little that
/// repeats.
const LEAST_PACKED: usize = 256;

/// How much of a long record is packed at a time.
const STRETCH: usize = 1 << 20;

const NOBODY: u8 = 0;
const VOTED: u8 = 1;

const SYNCED: u8 = 0;
const LOOSE: u8 = 1;

const WHOLE: u8 = 0;
const FORGETFUL: u8 = 1;
const DAMAGED: u8 = 2;
const EMPTY: u8 = 3;
const LOST: u8 = 4;
const FOUNDING: u8 = 5;

/// Why a journal could not be opened or written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JournalError {
    /// The write-ahead log failed.
    #[error(transparent)]
    Wal(#[from] Error),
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
    /// Its first records are deleted, and no restart record follows, the
    /// only one that lets them go.
    #[error("the journal begins at record {first} and holds no restart")]
    Headless {
        /// The first record it holds.
        first: Lsn,
    },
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
    /// What was wrong with the journal, if [`recover_journal`] opened it
    /// although its disk lost records.
    pub damage: Option<Damage>,
}

/// Whether the members ever left a replica out, and it dropped its log,
/// as its journal tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Left {
    /// They never did.
    Never,
    /// They did, and it holds a log again.
    Before,
    /// They did, and it holds no log since.
    Now,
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

impl Record<'_> {
    const fn is_restart(&self) -> bool {
        matches!(self, Self::Restart { .. })
    }

    /// Appends it to `out` as it is, and has `passed` see `out` after each of
    /// its entries.
    fn encode(
        &self,
        out: &mut Vec<u8>,
        passed: impl FnMut(&mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        match *self {
            Self::Hard(hard) => {
                out.push(HARD);
                put_hard(out, hard);
                Ok(())
            }
            Self::Write(write) => {
                out.push(WRITES);
                out.extend_from_slice(&write.keep().get().to_le_bytes());
                Entry::encode_each(write.entries(), out, passed)
            }
            Self::Restart {
                hard,
                base,
                entries,
                testimony,
            } => {
                out.push(RESTART);
                put_hard(out, hard);
                base.encode(out)?;
                Entry::encode_each(entries, out, passed)?;
                let count = u32::try_from(testimony.len()).map_err(io::Error::other)?;
                out.extend_from_slice(&count.to_le_bytes());
                testimony.iter().try_for_each(|record| record.encode(out))
            }
            Self::Witness(record) => {
                out.push(WITNESS);
                record.encode(out)
            }
        }
    }
}

/// Appends the record packed, if it is long and that makes it shorter.
impl Payload for Record<'_> {
    fn put(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let mut stretches = Stretches::from(out.len());
        self.encode(out, |out| stretches.passed(out))?;
        stretches.end(out)
    }
}

/// How much of a record at the end of a buffer is packed.
struct Stretches {
    /// Where the record starts.
    start: usize,
    /// Up to where it is packed.
    packed: usize,
}

impl Stretches {
    /// Nothing of the record that starts at `start`.
    const fn from(start: usize) -> Self {
        Self {
            start,
            packed: start,
        }
    }

    /// Packs what `out` ends with, once it is a whole stretch.
    fn passed(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
        if out.len().saturating_sub(self.packed) < STRETCH {
            return Ok(());
        }
        let packed = pack(out.get(self.packed..).unwrap_or_default());
        self.put(out, &packed)
    }

    /// Packs what is left at the end of `out`, which ends the record: but not
    /// a whole record that is short, or no shorter packed.
    fn end(mut self, out: &mut Vec<u8>) -> io::Result<()> {
        let rest = out.get(self.packed..).unwrap_or_default();
        let whole = self.packed == self.start;
        if whole && rest.len() < LEAST_PACKED {
            return Ok(());
        }
        let packed = pack(rest);
        if !whole || packed.len().saturating_add(size_of::<u32>()) < rest.len() {
            self.put(out, &packed)?;
        }
        Ok(())
    }

    /// Puts `packed` in place of what it packs, the end of `out`.
    fn put(&mut self, out: &mut Vec<u8>, packed: &[u8]) -> io::Result<()> {
        out.truncate(self.packed);
        if self.packed == self.start {
            out.push(PACKED);
        }
        put_bytes(out, packed)?;
        self.packed = out.len();
        Ok(())
    }
}

/// The record that `payload` holds, packed or not.
fn unpacked(payload: Cow<'_, [u8]>) -> Result<Cow<'_, [u8]>, DecodeError> {
    let Some((&PACKED, packed)) = payload.split_first() else {
        return Ok(payload);
    };
    let mut reader = Reader::new(packed);
    let mut record = Vec::new();
    while reader.remaining() > 0 {
        record.extend_from_slice(&unpack(reader.bytes()?, usize::MAX)?);
    }
    Ok(Cow::Owned(record))
}

/// A replica's term, vote and log on disk.
#[derive(Debug)]
pub struct Journal {
    wal: Wal,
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
    /// a crash cannot explain, and [`JournalError::Record`],
    /// [`JournalError::Gap`] or [`JournalError::Headless`] for records no
    /// journal writes.
    pub fn open(
        dir: impl Into<PathBuf>,
        options: Options,
    ) -> Result<(Self, Recovered), JournalError> {
        let (journal, replay, _report) = Self::replay(dir.into(), options)?;
        Ok((journal, replay.finish()?))
    }

    /// Reads the journal in `dir`.
    fn replay(
        dir: PathBuf,
        options: Options,
    ) -> Result<(Self, Replay, RecoveryReport), JournalError> {
        let mut replay = Replay::default();
        let mut fault = None;
        let opened = Wal::open(dir, options, Start::Oldest, |lsn, payload| {
            replay.read(lsn, payload).map_err(|error| {
                let message = error.to_string();
                fault = Some(error);
                message
            })
        });
        let (wal, report) = match (opened, fault) {
            (_, Some(fault)) => return Err(fault),
            (opened, None) => opened?,
        };
        Ok((Self { wal, restart: None }, replay, report))
    }

    /// Writes `recovered` in place of all the journal holds, and syncs it.
    ///
    /// # Errors
    ///
    /// As [`Journal::write`] and [`Journal::sync`].
    pub fn rewrite(&mut self, recovered: &Recovered) -> Result<(), JournalError> {
        self.write([Record::Restart {
            hard: recovered.hard,
            base: &recovered.base,
            entries: &recovered.entries,
            testimony: &recovered.testimony,
        }])?;
        self.sync()
    }

    /// Writes `records`, in order and without syncing them.
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when a record has no encoding, or when the
    /// write fails, after which every call fails until the journal
    /// is opened again.
    pub fn write<'a>(
        &mut self,
        records: impl IntoIterator<Item = Record<'a>>,
    ) -> Result<(), JournalError> {
        let records: Vec<Record<'_>> = records.into_iter().collect();
        if records.iter().any(Record::is_restart) {
            // What it stands for goes once it is synced.
            self.wal.part()?;
        }
        let written = match self.wal.write_batch(records.iter().copied()) {
            // Nothing of the batch is written yet.
            Err(Error::PayloadTooLarge { .. }) => return self.write_in_pieces(&records),
            written => written?,
        };
        let at = records.iter().rposition(Record::is_restart);
        self.restarted(written, at);
        Ok(())
    }

    /// Writes `records`, one of which is longer than a record of the
    /// write-ahead log.
    fn write_in_pieces(&mut self, records: &[Record<'_>]) -> Result<(), JournalError> {
        let mut payloads = Vec::new();
        let mut at = None;
        for record in records {
            if record.is_restart() {
                at = Some(payloads.len());
            }
            let mut whole = Vec::new();
            record.put(&mut whole).map_err(Error::Unencodable)?;
            payloads.extend(pieces::split(whole, MAX_PAYLOAD_LEN));
        }
        let written = self.wal.write_batch(&payloads)?;
        self.restarted(written, at);
        Ok(())
    }

    /// Notes where the restart record begins that went in as the payload
    /// `at` of the batch at `written`, if one did.
    fn restarted(&mut self, written: Option<LsnRange>, at: Option<usize>) {
        if let (Some(written), Some(at)) = (written, at) {
            let offset = u64::try_from(at).unwrap_or(u64::MAX);
            self.restart = Some(Lsn::new(written.first().get().saturating_add(offset)));
        }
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

    /// Notes in the journal that the disk holds what was synced last, while
    /// there is nothing else to write: see [`Wal::settle`].
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when the write fails, after which every call
    /// fails until the journal is opened again.
    pub fn settle(&mut self) -> Result<(), JournalError> {
        Ok(self.wal.settle()?)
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

    /// Gives back the disk space it holds for records to come, when there
    /// were none for a while: see [`Wal::rest`].
    ///
    /// # Errors
    ///
    /// [`JournalError::Wal`] when a file cannot be renamed or cut.
    pub fn rest(&mut self) -> Result<(), JournalError> {
        Ok(self.wal.rest()?)
    }

    /// Whether it holds disk space that [`Journal::rest`] gives back.
    #[must_use]
    pub const fn room(&self) -> Tidy {
        self.wal.room()
    }

    /// Whether records it deleted are left to remove: see [`Wal::tidy`].
    #[must_use]
    pub fn tidiness(&self) -> Tidy {
        self.wal.tidiness()
    }
}

fn put_hard(out: &mut Vec<u8>, hard: Hard) {
    out.extend_from_slice(&hard.term().get().to_le_bytes());
    match hard.vote() {
        None => out.push(NOBODY),
        Some(ballot) => {
            out.push(VOTED);
            for number in [ballot.candidate().get(), ballot.incarnation().get()] {
                out.extend_from_slice(&number.to_le_bytes());
            }
        }
    }
    out.push(match hard.keeping() {
        Keeping::Synced => SYNCED,
        Keeping::Loose => LOOSE,
    });
    out.push(match hard.recall() {
        Recall::Whole => WHOLE,
        Recall::Forgetful => FORGETFUL,
        Recall::Damaged => DAMAGED,
        Recall::Empty => EMPTY,
        Recall::Lost => LOST,
        Recall::Founding => FOUNDING,
    });
    let ended = hard.ended();
    for number in [
        hard.incarnation().get(),
        ended.index().get(),
        ended.term().get(),
        hard.left().get(),
        hard.renewed().get(),
    ] {
        out.extend_from_slice(&number.to_le_bytes());
    }
}

/// A journal as it is read back, record by record.
#[derive(Debug, Default)]
struct Replay {
    recovered: Recovered,
    pieces: Pieces,
    reach: Reach,
}

/// How far back the records read so far reach.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Reach {
    /// None is read yet.
    #[default]
    Nowhere,
    /// To the start of the log, or to a restart: they say all there is.
    Whole,
    /// To the record named, those before it deleted. They say nothing: the
    /// restart that let those go is still to come.
    From(Lsn),
}

impl Replay {
    /// Reads `payload`, the record `lsn` of the write-ahead log.
    fn read(&mut self, lsn: Lsn, payload: &[u8]) -> Result<(), JournalError> {
        if self.reach == Reach::Nowhere {
            self.reach = if lsn == Lsn::ZERO.next() {
                Reach::Whole
            } else {
                Reach::From(lsn)
            };
        }
        let headless = matches!(self.reach, Reach::From(_));
        match self.pieces.read(payload) {
            Read::Part => Ok(()),
            Read::Stray => Err(JournalError::Record {
                lsn,
                reason: DecodeError::Invalid,
            }),
            Read::Whole(record) => {
                let record =
                    unpacked(record).map_err(|reason| JournalError::Record { lsn, reason })?;
                if headless && record.first() != Some(&RESTART) {
                    return Ok(());
                }
                self.reach = Reach::Whole;
                self.recovered.take(lsn, &record)
            }
        }
    }

    /// What the journal holds, once all of it is read.
    fn finish(self) -> Result<Recovered, JournalError> {
        match self.reach {
            Reach::From(first) => Err(JournalError::Headless { first }),
            Reach::Nowhere | Reach::Whole => Ok(self.recovered),
        }
    }
}

impl Recovered {
    /// Where the log ends.
    #[must_use]
    pub fn last(&self) -> Index {
        let count = u64::try_from(self.entries.len()).unwrap_or(u64::MAX);
        Index::new(self.base.last().index().get().saturating_add(count))
    }

    /// Where the log ends, with the term of what it ends in.
    #[must_use]
    pub fn ending(&self) -> Position {
        let start = self.base.last();
        let entry = self.entries.last();
        entry.map_or(start, |entry| Position::new(self.last(), entry.term()))
    }

    /// Whether the log holds the entry at `at`, or its snapshot stands for it.
    #[must_use]
    pub fn holds(&self, at: Position) -> bool {
        let start = self.base.last();
        if at.index() <= start.index() {
            return true;
        }
        let entry = self
            .entries
            .get(at.index().since(start.index()).saturating_sub(1));
        entry.is_some_and(|entry| entry.term() == at.term())
    }

    /// The members that the last change in the log names, or in what its
    /// snapshot stands for: `None` if nothing left names any.
    #[must_use]
    pub fn members(&self) -> Option<&Members> {
        let changed = self.entries.iter().rev().find_map(|entry| {
            if let log::Payload::Change(members) = entry.payload() {
                Some(members)
            } else {
                None
            }
        });
        changed.or_else(|| self.base.change().map(|(_, members)| members))
    }

    /// Forgets the log, as the state that goes with it is lost: the replica
    /// is as one whose disk lost it.
    pub fn forget_log(&mut self) {
        self.base = Base::default();
        self.entries = Vec::new();
        // One that just lost records recalls nothing already.
        if self.damage.is_none() {
            self.hard = self.hard.damaged();
        }
    }

    /// Whether the members left the replica out, and it dropped its log.
    #[must_use]
    pub fn left(&self) -> Left {
        if self.hard.ended() == Position::ORIGIN {
            Left::Never
        } else if self.base == Base::default() && self.entries.is_empty() {
            Left::Now
        } else {
            Left::Before
        }
    }

    /// Takes in `record`, the last piece of which is the record `lsn` of
    /// the write-ahead log.
    fn take(&mut self, lsn: Lsn, record: &[u8]) -> Result<(), JournalError> {
        let undecodable = |reason| JournalError::Record { lsn, reason };
        let mut reader = Reader::new(record);
        match reader.read::<u8>().map_err(undecodable)? {
            HARD => self.hard = read_hard(&mut reader).map_err(undecodable)?,
            WRITES => {
                let keep = Index::new(reader.read().map_err(undecodable)?);
                let start = self.base.last().index();
                let held = start.plus(self.entries.len()).unwrap_or(start);
                if keep < start || keep > held {
                    return Err(JournalError::Gap { lsn, keep, held });
                }
                self.entries.truncate(keep.since(start));
                Entry::decode_all(&mut reader, &mut self.entries).map_err(undecodable)?;
            }
            RESTART => {
                self.hard = read_hard(&mut reader).map_err(undecodable)?;
                self.base = Base::decode(&mut reader).map_err(undecodable)?;
                self.entries.clear();
                Entry::decode_all(&mut reader, &mut self.entries).map_err(undecodable)?;
                self.testimony.clear();
                let count: u32 = reader.read().map_err(undecodable)?;
                for _ in 0..count {
                    self.testimony
                        .push(Testimony::decode(&mut reader).map_err(undecodable)?);
                }
            }
            WITNESS => self
                .testimony
                .push(Testimony::decode(&mut reader).map_err(undecodable)?),
            other => return Err(undecodable(DecodeError::Tag(other))),
        }
        reader.finish().map_err(undecodable)
    }
}

fn read_hard(reader: &mut Reader<'_>) -> Result<Hard, DecodeError> {
    let term = Term::new(reader.read()?);
    let vote = match reader.read::<u8>()? {
        NOBODY => None,
        VOTED => Some(Ballot::new(
            NodeId::new(reader.read()?),
            Incarnation::new(reader.read()?),
        )),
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
        DAMAGED => Recall::Damaged,
        EMPTY => Recall::Empty,
        LOST => Recall::Lost,
        FOUNDING => Recall::Founding,
        other => return Err(DecodeError::Tag(other)),
    };
    let incarnation = Incarnation::new(reader.read()?);
    let ended = Position::new(Index::new(reader.read()?), Term::new(reader.read()?));
    Ok(Hard::new(term, vote)
        .kept(keeping, recall)
        .incarnated(incarnation)
        .dropped(ended, Index::new(reader.read()?))
        .renewed_at(Index::new(reader.read()?)))
}

#[cfg(test)]
mod tests;
