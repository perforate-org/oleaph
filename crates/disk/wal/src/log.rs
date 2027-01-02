//! The log: opening with replay and tail repair, appending, purging.

use std::collections::VecDeque;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use self::marks::Marks;
use self::segment::{Format, Header, Purged, Segment, Shrunk, Spare};
use crate::bytes::len_u64;
use crate::error::{Corruption, Error, InvalidFrame, Result};
use crate::frame::{self, Decoded, Payload, Salt, SyncMark};
use crate::lsn::{Lsn, LsnRange};
use oleaph_crypto::{SigningKey, VerifyingKey};
use oleaph_metrics::Histogram;

use crate::disk::{self, Appender, sync_dir};
use crate::seal::{Digest, Head, Integrity, Opened, Protection, Seal, SealDamage};

mod marks;
mod segment;
mod view;

pub use self::view::{Records, View};

/// Syncs what was written to a log by the time it does, while more is.
#[derive(Debug)]
pub struct Flusher(File);

impl Flusher {
    /// Has the disk take it, so that syncing the log after takes less. It
    /// promises nothing itself: whoever has to know syncs the log.
    ///
    /// # Errors
    ///
    /// When the disk fails.
    pub fn flush(self) -> io::Result<()> {
        self.0.sync_data()
    }
}

/// A segment is short while it holds less than this part of
/// [`Options::segment_size`]: see [`Wal::part`]. To start one takes three
/// syncs, so one is not started for each of a few records.
const PARTS: u64 = 8;

/// How much memory a log keeps for its next batch: what a longer one took
/// beside that is given back once it is written.
const KEPT: usize = 1 << 20;

/// How a log is laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Options {
    /// A batch that starts once the active segment holds this many bytes
    /// goes to a new segment. Older segments can then be purged.
    pub segment_size: u64,
    /// How records are protected. A log is always opened with the
    /// protection it was created with.
    pub integrity: Integrity,
    /// How many purged segments are kept, as spares, for new segments to
    /// be written over rather than made anew: a sync that writes over
    /// blocks a file has is cheaper than one that grows the file. Each
    /// spare takes the disk space of a segment.
    pub spares: usize,
    /// What [`Wal::open`] does about damage that a crash cannot explain.
    pub on_damage: OnDamage,
}

/// What [`Wal::open`] does about damage that a crash cannot explain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnDamage {
    /// It fails with [`Error::Corrupt`], and changes nothing.
    Refuse,
    /// It opens the log as it is before the damage, says so in
    /// [`RecoveryReport::damage`], and keeps the damaged segment and those
    /// after it as `<first lsn as 20 digits>.damaged`, which nothing reads
    /// again. It refuses a log that lost nothing, but was written with
    /// another key, setting or build ([`Corruption::is_loss`]). For a caller
    /// that can get the records lost elsewhere, and
    /// noted durably that it has to before it opened the log so.
    SetAside,
}

impl Default for Options {
    fn default() -> Self {
        // @ael-label wal-default-protection
        Self {
            segment_size: 64 * 1024 * 1024,
            integrity: Integrity::Checksum,
            spares: 1,
            on_damage: OnDamage::Refuse,
        }
    }
}

/// Which records [`Wal::open`] replays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Start {
    /// Every record after this one. The caller already holds the rest,
    /// usually from a snapshot taken at this position; [`Lsn::ZERO`] means
    /// every record.
    After(Lsn),
    /// Every record still in the log, from the oldest segment on. For
    /// callers that keep their own account of what was purged.
    Oldest,
}

/// What [`Wal::open`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RecoveryReport {
    /// Records passed to the replay callback.
    pub replayed: u64,
    /// The damaged tail that was cut off, if there was one.
    pub truncated_tail: Option<TruncatedTail>,
    /// The damage it opened the log before, if [`OnDamage::SetAside`] let
    /// it: every record from there on is lost.
    pub damage: Option<Damage>,
}

/// Damage that a crash cannot explain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Damage {
    /// The segment.
    pub segment: PathBuf,
    /// Where in it the damage was found.
    pub offset: u64,
    /// What is wrong.
    pub reason: Corruption,
}

impl fmt::Display for Damage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (segment, offset) = (self.segment.display(), self.offset);
        write!(f, "{segment} is corrupt at byte {offset}: {}", self.reason)
    }
}

/// A damaged tail that [`Wal::open`] cut off the newest segment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TruncatedTail {
    /// The segment.
    pub segment: PathBuf,
    /// Where the valid part of the segment ends.
    pub offset: u64,
    /// Bytes removed.
    pub discarded_bytes: u64,
    /// What the damage was.
    pub damage: TailDamage,
}

/// The kind of damage a crash left at the end of the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TailDamage {
    /// The newest segment was created but its header never fully reached
    /// the disk; the file was removed.
    Header,
    /// The last frame was only partly written.
    Frame(InvalidFrame),
    /// The last batch of a signed log ends before the record that signs
    /// it: the crash came before the batch was synced.
    Unsigned,
}

/// Whether a write may still go to the active segment.
#[derive(Debug)]
enum Health {
    /// Every write so far reached the disk.
    Ready,
    /// A write or sync failed. After a failed `fsync` the kernel may have
    /// dropped dirty pages, so retrying could report success for data that
    /// is gone: the log refuses writes until it is opened again.
    Poisoned,
}

/// Whether a log's protection may change, segment by segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Every segment is protected alike: [`Integrity::Checksum`] or
    /// [`Integrity::Signed`].
    Fixed,
    /// [`Integrity::Keyed`].
    Free,
}

impl Mode {
    const fn of(integrity: &Integrity) -> Self {
        match integrity {
            Integrity::Checksum | Integrity::Signed(_) => Self::Fixed,
            Integrity::Keyed(_) => Self::Free,
        }
    }
}

/// How appended records are sealed: the key, how the active segment
/// protects them, and the digest of the last signed record.
#[derive(Debug, Clone)]
enum Chain {
    Checksummed,
    Keyed {
        key: SigningKey,
        /// How the active segment protects its records.
        writes: Protection,
        mode: Mode,
        /// The digest of the last signed record, which the next signed
        /// segment starts from.
        head: Head,
    },
}

impl Chain {
    /// The chain of a log opened with `integrity` whose records end at
    /// `head`, and whose newest segment is protected as `newest` says: a
    /// keyed log goes on so.
    fn new(integrity: Integrity, head: Head, newest: Option<Protection>) -> Self {
        let mode = Mode::of(&integrity);
        let starts = integrity.protection();
        let (key, writes) = match integrity {
            Integrity::Checksum => return Self::Checksummed,
            Integrity::Signed(key) => (key, starts),
            Integrity::Keyed(key) => (key, newest.unwrap_or(starts)),
        };
        Self::Keyed {
            key,
            writes,
            mode,
            head,
        }
    }

    /// How the active segment protects its records.
    const fn writes(&self) -> Protection {
        match self {
            Self::Checksummed => Protection::Checksum,
            Self::Keyed { writes, .. } => *writes,
        }
    }

    /// The format of a segment that starts after the chain's head.
    const fn format(&self) -> Format {
        match self {
            Self::Keyed {
                writes: Protection::Signature,
                head,
                ..
            } => Format::Signed {
                anchor: head.digest(),
            },
            Self::Checksummed
            | Self::Keyed {
                writes: Protection::Checksum,
                ..
            } => Format::Checksummed,
        }
    }

    /// Has the segments from now on protect their records as `protection`
    /// says. Returns whether that changes how they are protected.
    ///
    /// # Errors
    ///
    /// [`Error::Fixed`] for a change the log was not opened to take.
    fn protect(&mut self, protection: Protection) -> Result<Change> {
        let current = self.writes();
        if current == protection {
            return Ok(Change::Same);
        }
        match self {
            Self::Keyed {
                writes,
                mode: Mode::Free,
                ..
            } => {
                *writes = protection;
                Ok(Change::Changed)
            }
            Self::Checksummed
            | Self::Keyed {
                mode: Mode::Fixed, ..
            } => Err(Error::Fixed(current)),
        }
    }

    /// Seals `payload` as record `lsn` and moves the head past it: links
    /// it, or signs it when it closes its batch. `None` for a checksummed
    /// segment.
    fn seal(&mut self, lsn: Lsn, payload: &[u8], place: InBatch) -> Option<Seal> {
        match self {
            Self::Keyed {
                key,
                writes: Protection::Signature,
                head,
                ..
            } => {
                let (seal, next) = match place {
                    InBatch::Inside => head.link(lsn.get(), payload),
                    InBatch::Last => head.sign(key, lsn.get(), payload),
                };
                *head = next;
                Some(seal)
            }
            Self::Checksummed
            | Self::Keyed {
                writes: Protection::Checksum,
                ..
            } => None,
        }
    }
}

/// Whether [`Chain::protect`] changed how records are protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Same,
    Changed,
}

/// Where a record sits in the batch it is appended with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InBatch {
    /// Another record follows it.
    Inside,
    /// It is the last one, so a signed segment signs it.
    Last,
}

/// How scanned records are checked: what the segments may be, the key,
/// the digest of the last signed record read, and how the segment being
/// read protects its records.
#[derive(Debug, Clone)]
struct Check {
    /// How every segment must be sealed, unless the log is keyed.
    fixed: Option<Protection>,
    /// The key signatures are by: none for a checksummed log.
    key: Option<VerifyingKey>,
    /// `None` until the first signed segment, whose anchor is taken on
    /// trust: the records before it are gone, or not signed.
    head: Option<Head>,
    /// The head after the last batch a signed record closed, or the
    /// segment's anchor: where reading goes back to when the batch after
    /// it is cut off.
    settled: Option<Head>,
    /// How the segment being read seals its records.
    reading: Protection,
}

impl Check {
    fn new(integrity: &Integrity) -> Self {
        let (fixed, key) = match integrity {
            Integrity::Checksum => (Some(Protection::Checksum), None),
            Integrity::Signed(key) => (Some(Protection::Signature), Some(key.verifying_key())),
            Integrity::Keyed(key) => (None, Some(key.verifying_key())),
        };
        Self {
            fixed,
            key,
            head: None,
            settled: None,
            reading: integrity.protection(),
        }
    }

    /// The most bytes a segment header here may take: a newest segment
    /// with less was cut short by a crash.
    const fn header_len(&self) -> usize {
        let signed = Format::Signed {
            anchor: Digest::GENESIS,
        };
        match self.fixed {
            Some(Protection::Checksum) => Format::Checksummed.header_len(),
            Some(Protection::Signature) | None => signed.header_len(),
        }
    }

    /// Checks that a segment in `format` whose first record is `first`
    /// may be read here and continues the chain.
    fn enter(&mut self, format: Format, first: Lsn) -> Result<(), Corruption> {
        let found = format.protection();
        let expected = self.fixed.unwrap_or(found);
        if expected != found || (found == Protection::Signature && self.key.is_none()) {
            return Err(Corruption::Protection {
                expected: self.fixed.unwrap_or(Protection::Checksum),
                found,
            });
        }
        self.reading = found;
        if let Format::Signed { anchor } = format {
            match self.head {
                None => self.head = Some(Head::new(anchor)),
                Some(head) if head.digest() == anchor => {}
                Some(_) => {
                    return Err(Corruption::Seal {
                        lsn: first,
                        damage: SealDamage::Chain,
                    });
                }
            }
        }
        self.settled = self.head;
        Ok(())
    }

    /// Checks record `lsn` and returns its payload without the seal. Every
    /// record of a checksummed segment stands alone, as if signed.
    fn open<'a>(&mut self, lsn: Lsn, record: &'a [u8]) -> Result<Opened<'a>, Corruption> {
        match (self.reading, &self.key, &mut self.head) {
            (Protection::Checksum, _, _) => Ok(Opened::Signed(record)),
            (Protection::Signature, Some(key), Some(head)) => {
                let (opened, next) = head
                    .open(key, lsn.get(), record)
                    .map_err(|damage| Corruption::Seal { lsn, damage })?;
                *head = next;
                if matches!(opened, Opened::Signed(_)) {
                    self.settled = Some(next);
                }
                Ok(opened)
            }
            // `enter` lets in no signed segment without a key, and takes
            // the anchor of the first one.
            (Protection::Signature, _, _) => Err(Corruption::Protection {
                expected: Protection::Checksum,
                found: Protection::Signature,
            }),
        }
    }

    /// The head new records chain from: past the last signed record read,
    /// or the start of a chain.
    fn chain(&self) -> Head {
        self.head.unwrap_or(Head::new(Digest::GENESIS))
    }

    /// Goes back past the records of a batch that was cut off.
    const fn rewind(&mut self) {
        self.head = self.settled;
    }
}

/// Whether a log holds segments purged and not removed yet: see
/// [`Wal::tidy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Tidy {
    /// None.
    Clean,
    /// Some, for later steps.
    Untidy,
}

/// Segments purged and kept to be written over by new ones.
#[derive(Debug)]
struct Spares {
    /// Oldest first.
    kept: Vec<Spare>,
    /// How many it keeps.
    most: usize,
}

impl Spares {
    /// Starts the segment for `first` in `dir`: written over the newest
    /// spare, or made anew when there is none.
    fn start(&mut self, dir: &Path, first: Lsn, format: Format) -> io::Result<(Segment, Appender)> {
        self.kept.pop().map_or_else(
            || Segment::create(dir, first, format),
            |spare| Segment::recycle(dir, spare, first, format),
        )
    }
}

/// An open log, holding its active segment for appending.
#[derive(Debug)]
pub struct Wal {
    dir: PathBuf,
    segment_size: u64,
    /// Oldest first; the last one is active.
    segments: Vec<Segment>,
    /// The segments purged and not gone yet, oldest first: see
    /// [`Wal::tidy`].
    purged: VecDeque<Purged>,
    /// Segments purged to be written over by new ones, at most `most`.
    spares: Spares,
    active: Appender,
    active_len: u64,
    next: Lsn,
    chain: Chain,
    buffer: Vec<u8>,
    health: Health,
    /// The disk holds every record before this one.
    synced: Lsn,
    /// The active segment says so of every record before this one: with a
    /// [`SyncMark`], or for it starts there.
    told: Lsn,
    /// How long each `fdatasync` took.
    syncs: Arc<Histogram>,
}

/// Where a segment is in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A crash can only damage the newest segment.
    Newest,
    Older,
}

/// The outcome of reading one segment.
struct Scan {
    /// The position after the last valid record.
    next: Lsn,
    /// Bytes up to the end of the last valid record.
    valid_len: usize,
    /// Bytes up to the last sync mark that every record before it is synced.
    synced_len: usize,
    /// What the segment's sync marks are salted with.
    salt: Salt,
    /// Where some of the records are.
    marks: Marks,
    replayed: u64,
    damage: Option<TailDamage>,
    /// Damage a crash cannot explain, and where.
    fault: Option<(u64, Corruption)>,
}

impl Scan {
    /// Nothing read yet of a segment that goes on at `next`.
    fn at(next: Lsn) -> Self {
        Self {
            next,
            valid_len: 0,
            synced_len: 0,
            salt: Salt::default(),
            marks: Marks::default(),
            replayed: 0,
            damage: None,
            fault: None,
        }
    }
}

/// The records of a batch read so far, before the signed record that
/// closes it.
struct Batch<'a> {
    /// The linked records, in order.
    records: Vec<(Lsn, &'a [u8])>,
    /// The position after the last record read.
    next: Lsn,
    /// Bytes up to the end of the last record read.
    len: usize,
    /// Bytes up to the last sync mark that the disk held every record
    /// before it.
    synced_len: usize,
}

/// What reading on from a batch found.
enum Step<'a> {
    /// A signed record closed the batch: these are all its records.
    Closed(Vec<(Lsn, &'a [u8])>),
    /// The segment ends after the last batch.
    End,
    /// The segment ends inside a batch that no signed record closes.
    Unsigned,
    /// Bytes that are not a valid frame.
    Invalid(InvalidFrame),
}

/// Passes `records` to `deliver` in order and adds up what it returns.
fn replay_all(
    deliver: &mut impl FnMut(Lsn, &[u8]) -> Result<u64>,
    records: Vec<(Lsn, &[u8])>,
) -> Result<u64> {
    records
        .into_iter()
        .try_fold(0_u64, |count, (lsn, payload)| {
            Ok(count.saturating_add(deliver(lsn, payload)?))
        })
}

impl<'a> Batch<'a> {
    /// Notes that it read up to the end of `mark`.
    fn synced(&mut self, mark: SyncMark) {
        if mark.before() == self.next {
            self.synced_len = self.len;
        }
    }

    /// Adds the record `lsn`; returns the whole batch once a signed record
    /// closes it.
    fn add(&mut self, lsn: Lsn, opened: Opened<'a>) -> Option<Vec<(Lsn, &'a [u8])>> {
        match opened {
            Opened::Linked(payload) => {
                self.records.push((lsn, payload));
                None
            }
            Opened::Signed(payload) => {
                self.records.push((lsn, payload));
                Some(std::mem::take(&mut self.records))
            }
        }
    }
}

/// One segment's bytes and where it sits, while it is read.
struct Reading<'a> {
    segment: &'a Segment,
    /// What its file holds, as far as the disk gives it back.
    data: &'a [u8],
    readable: Readable,
    place: Place,
    after: Lsn,
}

/// How much of a file the disk gave back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readable {
    Whole,
    /// Up to a part it holds no more.
    Part,
}

/// Reads all that `file` gives back.
fn read_through(mut file: impl Read) -> io::Result<(Vec<u8>, Readable)> {
    // What the system calls EIO, or Windows a CRC error: the disk lost
    // what it held there.
    const LOST: i32 = if cfg!(windows) { 23 } else { 5 };
    let mut data = Vec::new();
    match file.read_to_end(&mut data) {
        Ok(_) => Ok((data, Readable::Whole)),
        Err(error) if error.raw_os_error() == Some(LOST) => Ok((data, Readable::Part)),
        Err(error) => Err(error),
    }
}

impl Wal {
    /// Opens the log in `dir`, creating it when it does not exist, checks
    /// every record and passes those that `start` asks for to `replay`, in
    /// order.
    ///
    /// A damaged tail is cut off and returned in the report. Damage to
    /// records that were synced is no tail, be it in the newest segment.
    ///
    /// # Errors
    ///
    /// [`Error::Corrupt`] for damage that a crash cannot explain, including
    /// a signed record that does not check out, unless
    /// [`OnDamage::SetAside`] says otherwise, [`Error::Gap`] or
    /// [`Error::Behind`] when the log does not continue right after
    /// [`Start::After`], [`Error::Replay`] when `replay` fails, and
    /// [`Error::Io`].
    pub fn open<F, E>(
        dir: impl Into<PathBuf>,
        options: Options,
        start: Start,
        mut replay: F,
    ) -> Result<(Self, RecoveryReport)>
    where
        F: FnMut(Lsn, &[u8]) -> Result<(), E>,
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let dir = dir.into();
        disk::create_dir_all(&dir)?;
        let (mut segments, purged, spares) = Segment::list(&dir)?;
        let mut purged = VecDeque::from(purged);
        let mut spares = Spares {
            kept: spares,
            most: options.spares,
        };
        let extra = spares.kept.len().saturating_sub(spares.most);
        for spare in spares.kept.drain(..extra) {
            purged.push_back(spare.purge()?);
        }
        let after = match start {
            Start::After(after) => after,
            Start::Oldest => segments.first().map_or(Lsn::ZERO, |oldest| {
                Lsn::new(oldest.first().get().saturating_sub(1))
            }),
        };
        let mut check = Check::new(&options.integrity);
        let Recovered {
            next,
            mut active_len,
            unsure,
            report,
        } = recover(
            (&dir, options.on_damage),
            &mut segments,
            &mut check,
            after,
            &mut replay,
        )?;
        if next <= after {
            return Err(Error::Behind { after, end: next });
        }
        let torn_header = report
            .truncated_tail
            .as_ref()
            .is_some_and(|tail| tail.damage == TailDamage::Header);
        // The newest segment read goes on as it is protected, unless a
        // crash tore its header, when the one before it does.
        let newest = (!segments.is_empty()).then_some(check.reading);
        let chain = Chain::new(options.integrity, check.chain(), newest);
        let reopened = match segments.last() {
            Some(segment) if torn_header => {
                segment.remove()?;
                sync_dir(&dir)?;
                drop(segments.pop());
                None
            }
            Some(segment) => {
                let file = segment.reopen(active_len)?;
                // A process that died may have left records it had not
                // synced, which the caller now takes for durable. If a sync
                // of them failed, the system may read them back from memory
                // and sync them no more, unless they are written again.
                file.write_again(&unsure)?;
                file.sync_data()?;
                Some(file)
            }
            None => None,
        };
        let active = if let Some(file) = reopened {
            file
        } else {
            // Fresh segments start at `next`, which follows the last valid
            // record (or `after`), so the torn segment's name is reused.
            let format = chain.format();
            let (segment, file) = spares.start(&dir, next, format)?;
            segments.push(segment);
            active_len = len_u64(format.header_len());
            file
        };
        let told = segments.last().map_or(next, Segment::first);
        let wal = Self {
            dir,
            segment_size: options.segment_size,
            segments,
            purged,
            spares,
            active,
            active_len,
            next,
            chain,
            buffer: Vec::new(),
            health: Health::Ready,
            synced: next,
            told,
            syncs: Arc::default(),
        };
        Ok((wal, report))
    }

    /// Appends `payloads` as consecutive records and syncs them to disk
    /// with one `fdatasync`. Returns their positions, or `None` when there
    /// were no payloads.
    ///
    /// # Errors
    ///
    /// [`Error::PayloadTooLarge`] or [`Error::Unencodable`] before anything
    /// is written, and
    /// [`Error::Io`] when the write fails, after which every call returns
    /// [`Error::Poisoned`].
    pub fn append_batch<I>(&mut self, payloads: I) -> Result<Option<LsnRange>>
    where
        I: IntoIterator,
        I::Item: Payload,
    {
        let written = self.write_batch(payloads)?;
        self.sync()?;
        Ok(written)
    }

    /// Appends `payloads` as [`Wal::append_batch`] does, but leaves them to
    /// the next [`Wal::sync`]: a crash before it may lose them, a whole
    /// batch at a time from the end.
    ///
    /// # Errors
    ///
    /// As [`Wal::append_batch`].
    pub fn write_batch<I>(&mut self, payloads: I) -> Result<Option<LsnRange>>
    where
        I: IntoIterator,
        I::Item: Payload,
    {
        if matches!(self.health, Health::Poisoned) {
            return Err(Error::Poisoned);
        }
        let mut payloads = payloads.into_iter().peekable();
        if payloads.peek().is_none() {
            return Ok(None);
        }
        self.roll_past(self.segment_size)?;
        self.buffer.clear();
        let mark = self.unsaid();
        if let Some(mark) = mark {
            self.buffer.extend_from_slice(&mark.encode(self.salt()));
        }
        let at = self.active_len.saturating_add(len_u64(self.buffer.len()));
        let mut chain = self.chain.clone();
        let mut end = self.next;
        while let Some(payload) = payloads.next() {
            let place = if payloads.peek().is_some() {
                InBatch::Inside
            } else {
                InBatch::Last
            };
            let seal = |bytes: &[u8]| chain.seal(end, bytes, place);
            frame::encode(end, &payload, seal, &mut self.buffer)?;
            end = end.next();
        }
        let Some(range) = LsnRange::until(self.next, end) else {
            return Ok(None);
        };
        self.write_buffer(mark)?;
        if let Some(active) = self.segments.last_mut() {
            active.mark(self.next, at);
        }
        self.next = end;
        self.chain = chain;
        Ok(Some(range))
    }

    /// Reads the payload of record `lsn`, or `None` when the log does not
    /// hold it: not written yet, or purged. It takes a read for each
    /// record between that one and the last some hundred kilobytes before
    /// it that the log knows the place of.
    ///
    /// The record's checksum is checked. Its seal, if it has one, is not:
    /// that takes the records before it, which [`Wal::open`] checks.
    ///
    /// # Errors
    ///
    /// When the segment cannot be read, or [`Error::Corrupt`] when it was
    /// damaged since the record was written.
    pub fn read(&self, lsn: Lsn) -> Result<Option<Vec<u8>>> {
        if lsn >= self.next {
            return Ok(None);
        }
        let later = self
            .segments
            .partition_point(|segment| segment.first() <= lsn);
        let holds = later.checked_sub(1).and_then(|at| self.segments.get(at));
        holds.map(|segment| segment.read(lsn)).transpose()
    }

    /// The records it holds now, to read apart from it.
    #[must_use]
    pub fn view(&self) -> View {
        View::new(self.segments.clone(), self.next)
    }

    /// Takes every segment whose records are all at or before `lsn` out of
    /// the log. The active segment is always kept. Returns how many it took.
    /// Checkpoints are rare, so the directory is synced even when it took
    /// none.
    ///
    /// It keeps up to [`Options::spares`] of the segments it takes for new
    /// ones to be written over. The others go a step at a time, as
    /// [`Wal::tidy`] cuts them down: removing a whole one at once holds up
    /// every sync behind it for as long as the file system takes to free
    /// its blocks.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when a file cannot be renamed.
    pub fn purge_through(&mut self, lsn: Lsn) -> Result<usize> {
        let purgeable = self
            .segments
            .iter()
            .skip(1)
            .take_while(|segment| segment.first() <= lsn.next())
            .count();
        for segment in self.segments.drain(..purgeable) {
            if self.spares.kept.len() < self.spares.most {
                self.spares.kept.extend(segment.spare()?);
            } else {
                self.purged.push_back(segment.purge()?);
            }
        }
        sync_dir(&self.dir)?;
        Ok(purgeable)
    }

    /// Takes one step of removing the segments purged: cuts the oldest one
    /// down a little, or removes it once little is left. Says whether any
    /// is left after it. Each step takes about a millisecond, so whoever
    /// syncs the log takes one between syncs, or while it waits for work.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when a file cannot be cut or removed.
    pub fn tidy(&mut self) -> Result<Tidy> {
        let Some(oldest) = self.purged.front_mut() else {
            return Ok(Tidy::Clean);
        };
        if oldest.shrink()? == Shrunk::Gone {
            drop(self.purged.pop_front());
        }
        Ok(self.tidiness())
    }

    /// Whether segments purged are left for [`Wal::tidy`] to remove.
    #[must_use]
    pub fn tidiness(&self) -> Tidy {
        if self.purged.is_empty() {
            Tidy::Clean
        } else {
            Tidy::Untidy
        }
    }

    /// Gives back the disk space it holds for records to come, for a log that
    /// has none to write for a while: the spares, which [`Wal::tidy`] then
    /// removes, and what the active segment has past its last record.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when a file cannot be renamed or cut.
    pub fn rest(&mut self) -> Result<()> {
        for spare in self.spares.kept.drain(..) {
            self.purged.push_back(spare.purge()?);
        }
        if self.room() == Tidy::Untidy {
            let cut = self.active.truncate(self.active_len);
            self.wrote(cut)?;
            self.synced = self.next;
        }
        Ok(())
    }

    /// Whether it holds disk space that [`Wal::rest`] gives back.
    #[must_use]
    pub const fn room(&self) -> Tidy {
        if self.spares.kept.is_empty() && self.active.room() == 0 {
            Tidy::Clean
        } else {
            Tidy::Untidy
        }
    }

    /// The position the next record will get.
    #[must_use]
    pub const fn next_lsn(&self) -> Lsn {
        self.next
    }

    /// The digest of the last signed record, which the next record will
    /// name as its predecessor; `None` while records are checksummed.
    #[must_use]
    pub const fn chain_head(&self) -> Option<Digest> {
        match &self.chain {
            Chain::Keyed {
                writes: Protection::Signature,
                head,
                ..
            } => Some(head.digest()),
            Chain::Checksummed
            | Chain::Keyed {
                writes: Protection::Checksum,
                ..
            } => None,
        }
    }

    /// How the records appended from now on are protected.
    #[must_use]
    pub const fn protection(&self) -> Protection {
        self.chain.writes()
    }

    /// Protects the records appended from now on as `protection` says, in
    /// a new segment when that is a change. Records written but not synced
    /// yet are synced first, as when a segment fills.
    ///
    /// # Errors
    ///
    /// [`Error::Fixed`] unless the log was opened with
    /// [`Integrity::Keyed`], or with the same protection;
    /// [`Error::Poisoned`] after a failed write; and [`Error::Io`] when the
    /// new segment cannot be made, after which every call returns
    /// [`Error::Poisoned`].
    pub fn protect(&mut self, protection: Protection) -> Result<()> {
        if matches!(self.health, Health::Poisoned) {
            return Err(Error::Poisoned);
        }
        let mut chain = self.chain.clone();
        if chain.protect(protection)? == Change::Same {
            return Ok(());
        }
        self.chain = chain;
        let rolled = self.roll();
        self.wrote(rolled)
    }

    /// Where each of its segments starts, the oldest first.
    pub fn starts(&self) -> impl Iterator<Item = Lsn> {
        self.segments.iter().map(Segment::first)
    }

    /// The directory of the log.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// How long each `fdatasync` of an append took, since the log opened.
    #[must_use]
    pub fn syncs(&self) -> Arc<Histogram> {
        Arc::clone(&self.syncs)
    }

    /// Writes the buffer and empties it, which `mark` starts if the segment is
    /// to say what is synced.
    fn write_buffer(&mut self, mark: Option<SyncMark>) -> Result<()> {
        let written = self.active.write_marked(&mut self.buffer, &frame::END);
        self.wrote(written)?;
        self.active_len = self.active_len.saturating_add(len_u64(self.buffer.len()));
        if let Some(mark) = mark {
            self.told = mark.before();
        }
        self.buffer.clear();
        self.buffer.shrink_to(KEPT);
        Ok(())
    }

    /// Takes no more writes if `written` failed.
    fn wrote(&mut self, written: io::Result<()>) -> Result<()> {
        if written.is_err() {
            self.health = Health::Poisoned;
        }
        Ok(written?)
    }

    /// The mark the active segment lacks, if it holds synced records it
    /// says nothing of.
    fn unsaid(&self) -> Option<SyncMark> {
        (self.synced > self.told).then_some(SyncMark::new(self.synced))
    }

    /// What the active segment's sync marks are salted with.
    fn salt(&self) -> Salt {
        self.segments
            .last()
            .map_or_else(Salt::default, Segment::salt)
    }

    /// Has the next record start a new segment unless the active one is
    /// short: for a caller whose next record stands for those before it. They
    /// can be purged once it is durable, which they could not be while they
    /// share a segment with it.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the new segment cannot be made, after which every
    /// call returns [`Error::Poisoned`].
    pub fn part(&mut self) -> Result<()> {
        if matches!(self.health, Health::Poisoned) {
            return Err(Error::Poisoned);
        }
        self.roll_past(self.segment_size.div_ceil(PARTS))
    }

    /// Goes on in a new segment if the active one holds `len` bytes.
    fn roll_past(&mut self, len: u64) -> Result<()> {
        if self.active_len < len {
            return Ok(());
        }
        let rolled = self.roll();
        self.wrote(rolled)
    }

    /// Goes on in a new segment, in the chain's format, written over a
    /// spare when there is one. One that holds no record yet is written
    /// over instead, since the new one takes its name.
    fn roll(&mut self) -> io::Result<()> {
        let empty = match self.segments.pop() {
            Some(active) if active.first() == self.next => active.spare()?,
            kept => {
                self.segments.extend(kept);
                // Only the newest segment may lose its end in a crash: what
                // was written to this one but not synced yet is synced now.
                self.active.sync_data()?;
                None
            }
        };
        // The new segment's anchor is the head before the next batch.
        let format = self.chain.format();
        let (segment, file) = match empty {
            Some(spare) => Segment::recycle(&self.dir, spare, self.next, format)?,
            None => self.spares.start(&self.dir, self.next, format)?,
        };
        self.segments.push(segment);
        self.active = file;
        self.active_len = len_u64(format.header_len());
        self.synced = self.next;
        self.told = self.next;
        Ok(())
    }

    /// What has the disk take the records written so far, apart from the log:
    /// [`Wal::sync`] takes less after it.
    ///
    /// # Errors
    ///
    /// When the system has no more files to give.
    pub fn flusher(&self) -> io::Result<Flusher> {
        let active = self.segments.last().map_or(&*self.dir, Segment::path);
        Ok(Flusher(OpenOptions::new().write(true).open(active)?))
    }

    /// Makes every record written so far durable with one `fdatasync`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the sync fails, after which every call returns
    /// [`Error::Poisoned`].
    pub fn sync(&mut self) -> Result<()> {
        if matches!(self.health, Health::Poisoned) {
            return Err(Error::Poisoned);
        }
        let started = Instant::now();
        let synced = self.active.sync_data();
        self.syncs.record(started.elapsed());
        self.wrote(synced)?;
        self.synced = self.next;
        Ok(())
    }

    /// Notes in the log that the disk holds what was synced last, unless it
    /// says so already, for [`Wal::open`] to tell damage to those records
    /// from a torn write. The next batch notes it by itself: this is for a
    /// log that has nothing else to do. The note need not be durable, and
    /// is not synced.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the write fails, after which every call returns
    /// [`Error::Poisoned`].
    pub fn settle(&mut self) -> Result<()> {
        if matches!(self.health, Health::Poisoned) {
            return Err(Error::Poisoned);
        }
        let Some(mark) = self.unsaid() else {
            return Ok(());
        };
        self.buffer.clear();
        self.buffer.extend_from_slice(&mark.encode(self.salt()));
        self.write_buffer(Some(mark))
    }
}

/// What reading every segment found.
struct Recovered {
    /// The position after the last valid record.
    next: Lsn,
    /// Bytes up to the end of the last valid record in the newest segment.
    active_len: u64,
    /// The end of the newest segment, valid, that no mark says was synced.
    unsure: Vec<u8>,
    report: RecoveryReport,
}

/// Reads `segments`, which lie in `dir`, in order, checking that each one
/// continues the one before it, and replays the records after `after`. At
/// damage it does as `on_damage` says.
fn recover<F, E>(
    (dir, on_damage): (&Path, OnDamage),
    segments: &mut Vec<Segment>,
    check: &mut Check,
    after: Lsn,
    replay: &mut F,
) -> Result<Recovered>
where
    F: FnMut(Lsn, &[u8]) -> Result<(), E>,
    E: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let mut recovered = Recovered {
        next: after.next(),
        active_len: 0,
        unsure: Vec::new(),
        report: RecoveryReport {
            replayed: 0,
            truncated_tail: None,
            damage: None,
        },
    };
    let count = segments.len();
    let mut damaged = None;
    for (index, segment) in segments.iter_mut().enumerate() {
        let next = recovered.next;
        if index == 0 && segment.first() > next {
            return Err(Error::Gap {
                after,
                first: segment.first(),
            });
        }
        let place = if index.saturating_add(1) == count {
            Place::Newest
        } else {
            Place::Older
        };
        let (data, readable) = read_through(File::open(segment.path())?)?;
        let reading = Reading {
            segment,
            data: &data,
            readable,
            place,
            after,
        };
        let scan = if index > 0 && segment.first() != next {
            reading.missing(next)
        } else {
            reading.scan(check, replay)?
        };
        let report = &mut recovered.report;
        report.replayed = report.replayed.saturating_add(scan.replayed);
        report.truncated_tail = scan.damage.map(|damage| TruncatedTail {
            segment: segment.path().to_path_buf(),
            offset: len_u64(scan.valid_len),
            discarded_bytes: len_u64(data.len().saturating_sub(scan.valid_len)),
            damage,
        });
        recovered.next = scan.next;
        segment.index(scan.salt, scan.marks);
        if let Some((offset, reason)) = scan.fault {
            if on_damage == OnDamage::Refuse || !reason.is_loss() {
                return Err(segment.corrupt(offset, reason));
            }
            report.damage = Some(Damage {
                segment: segment.path().to_path_buf(),
                offset,
                reason,
            });
            let valid = data.get(..scan.valid_len).unwrap_or_default();
            damaged = Some((index, valid.to_vec()));
            break;
        }
        recovered.active_len = len_u64(scan.valid_len);
        recovered.unsure.clear();
        let unsure = data.get(scan.synced_len..scan.valid_len);
        if place == Place::Newest {
            recovered
                .unsure
                .extend_from_slice(unsure.unwrap_or_default());
        }
    }
    if let Some((index, valid)) = damaged {
        let aside = segments.split_off(index);
        // The newest first: a crash meanwhile leaves no gap.
        for segment in aside.iter().rev() {
            segment.set_aside()?;
        }
        sync_dir(dir)?;
        if let (Some(segment), false) = (aside.into_iter().next(), valid.is_empty()) {
            segment.restore(dir, &valid)?;
            recovered.active_len = len_u64(valid.len());
            segments.push(segment);
        }
    }
    Ok(recovered)
}

impl Reading<'_> {
    /// What a segment that does not go on at `next`, where the one before
    /// it ends, holds of the log: nothing.
    fn missing(&self, next: Lsn) -> Scan {
        let found = self.segment.first();
        let gap = Corruption::LsnMismatch {
            expected: next,
            found,
        };
        Scan {
            fault: Some((0, gap)),
            ..Scan::at(next)
        }
    }

    /// Reads the frames of the segment, checking each one and replaying
    /// those after `after`, up to where the log ends or a fault.
    fn scan<F, E>(&self, check: &mut Check, replay: &mut F) -> Result<Scan>
    where
        F: FnMut(Lsn, &[u8]) -> Result<(), E>,
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let mut scan = Scan::at(self.segment.first());
        match self.read(check, replay, &mut scan) {
            Ok(()) => {}
            Err(Error::Corrupt { offset, reason, .. }) => {
                check.rewind();
                scan.fault = Some((offset, reason));
                return Ok(scan);
            }
            Err(error) => return Err(error),
        }
        let rest = self.data.get(scan.valid_len..).unwrap_or_default();
        let vouched = SyncMark::vouching(rest, scan.salt, scan.next).is_some();
        // What a crash tore, no sync mark vouches for.
        if vouched || self.readable == Readable::Part {
            check.rewind();
            scan.damage = None;
            let lost = Corruption::Lost { lsn: scan.next };
            scan.fault = Some((len_u64(scan.valid_len), lost));
        }
        Ok(scan)
    }

    /// Reads the segment into `scan`, as [`Reading::scan`] says.
    fn read<F, E>(&self, check: &mut Check, replay: &mut F, scan: &mut Scan) -> Result<()>
    where
        F: FnMut(Lsn, &[u8]) -> Result<(), E>,
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let Some(header) = self.header(check)? else {
            scan.damage = Some(TailDamage::Header);
            return Ok(());
        };
        let after = self.after;
        let mut deliver = |lsn: Lsn, payload: &[u8]| -> Result<u64> {
            if lsn <= after {
                return Ok(0);
            }
            replay(lsn, payload).map_err(|source| Error::Replay {
                lsn,
                source: source.into(),
            })?;
            Ok(1)
        };
        scan.salt = header.salt();
        scan.valid_len = header.format().header_len();
        // Linked records read since the last signed one; they count once
        // a signed record closes their batch.
        let mut batch = Batch {
            records: Vec::new(),
            next: scan.next,
            len: scan.valid_len,
            synced_len: 0,
        };
        loop {
            match self.next_batch(check, header.salt(), &mut batch)? {
                Step::Closed(records) => {
                    let replayed = replay_all(&mut deliver, records)?;
                    scan.replayed = scan.replayed.saturating_add(replayed);
                    scan.marks.note(scan.next, len_u64(scan.valid_len));
                    scan.next = batch.next;
                    scan.valid_len = batch.len;
                    scan.synced_len = batch.synced_len;
                }
                Step::End => return Ok(()),
                Step::Unsigned => return self.unsigned(scan, check),
                Step::Invalid(invalid) => {
                    check.rewind();
                    return self.cut(scan, invalid);
                }
            }
        }
    }

    /// Reads records into `batch` until one closes it.
    fn next_batch<'a>(
        &self,
        check: &mut Check,
        salt: Salt,
        batch: &mut Batch<'a>,
    ) -> Result<Step<'a>>
    where
        Self: 'a,
    {
        loop {
            let rest = self.data.get(batch.len..).unwrap_or_default();
            if let Some(mark) = SyncMark::decode(rest, salt)
                && batch.records.is_empty()
                && mark.before() <= batch.next
            {
                // Reading goes on after it as after a batch.
                batch.len = batch.len.saturating_add(SyncMark::LEN);
                batch.synced(mark);
                return Ok(Step::Closed(Vec::new()));
            }
            let (lsn, record, len) = match frame::decode(rest) {
                Decoded::End if batch.records.is_empty() => return Ok(Step::End),
                Decoded::End => return Ok(Step::Unsigned),
                Decoded::Invalid(invalid) => return Ok(Step::Invalid(invalid)),
                Decoded::Record { lsn, .. } if self.stale(lsn) && batch.records.is_empty() => {
                    return Ok(Step::End);
                }
                Decoded::Record { lsn, .. } if self.stale(lsn) => return Ok(Step::Unsigned),
                Decoded::Record { lsn, payload, len } => (lsn, payload, len),
            };
            let opened = self.open_record(check, batch, lsn, record)?;
            // Every frame moves the batch on, so reading always ends.
            batch.next = lsn.next();
            batch.len = batch.len.saturating_add(len);
            if let Some(closed) = batch.add(lsn, opened) {
                return Ok(Step::Closed(closed));
            }
        }
    }

    /// Whether a frame for record `lsn` is one the segment held before it
    /// was written over, past where its records end: the end mark after
    /// them was lost with the crash. Only the newest segment may lose it.
    fn stale(&self, lsn: Lsn) -> bool {
        self.place == Place::Newest && lsn < self.segment.first()
    }

    /// The segment header, checked against the chain; `None` when a crash
    /// cut it short.
    fn header(&self, check: &mut Check) -> Result<Option<Header>> {
        let Some(header) = segment::parse_header(self.data) else {
            if self.place == Place::Newest && self.data.len() < check.header_len() {
                return Ok(None);
            }
            return Err(self.corrupt(0, segment::unread_header(self.data)));
        };
        if header.first() != self.segment.first() {
            return Err(self.corrupt(
                0,
                Corruption::NameMismatch {
                    named: self.segment.first(),
                    header: header.first(),
                },
            ));
        }
        check
            .enter(header.format(), header.first())
            .map_err(|reason| self.corrupt(0, reason))?;
        Ok(Some(header))
    }

    /// Checks that the record at the end of `batch` is the next one and
    /// returns it without its seal.
    fn open_record<'a>(
        &self,
        check: &mut Check,
        batch: &Batch<'_>,
        lsn: Lsn,
        record: &'a [u8],
    ) -> Result<Opened<'a>> {
        if lsn != batch.next {
            return Err(self.corrupt(
                batch.len,
                Corruption::LsnMismatch {
                    expected: batch.next,
                    found: lsn,
                },
            ));
        }
        check
            .open(lsn, record)
            .map_err(|reason| self.corrupt(batch.len, reason))
    }

    /// Ends the scan at the end of a segment whose last batch is not
    /// signed: a batch the crash kept from being synced in the newest
    /// segment, corruption anywhere else.
    fn unsigned(&self, scan: &mut Scan, check: &mut Check) -> Result<()> {
        if self.place == Place::Older {
            return Err(self.corrupt(
                scan.valid_len,
                Corruption::Seal {
                    lsn: scan.next,
                    damage: SealDamage::Unsigned,
                },
            ));
        }
        check.rewind();
        scan.damage = Some(TailDamage::Unsigned);
        Ok(())
    }

    /// Ends the scan at an invalid frame: the torn tail of the newest
    /// segment, or corruption anywhere else.
    fn cut(&self, scan: &mut Scan, invalid: InvalidFrame) -> Result<()> {
        if self.place == Place::Older {
            return Err(self.corrupt(scan.valid_len, Corruption::Frame(invalid)));
        }
        scan.damage = Some(TailDamage::Frame(invalid));
        Ok(())
    }

    fn corrupt(&self, offset: usize, reason: Corruption) -> Error {
        self.segment.corrupt(len_u64(offset), reason)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read};

    use super::{Batch, KEPT, Options, Readable, Start, Wal, read_through};
    use crate::frame::SyncMark;
    use crate::lsn::Lsn;

    /// Three bytes, and then the system's error `code`.
    fn failing(code: i32) -> impl Read {
        struct Failing(i32);
        impl Read for Failing {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::from_raw_os_error(self.0))
            }
        }
        [7_u8; 3].as_slice().chain(Failing(code))
    }

    #[test]
    fn a_file_is_read_up_to_what_the_disk_lost_and_no_other_error_is_taken_for_that() {
        let lost = if cfg!(windows) { 23 } else { 5 };
        let part = read_through(failing(lost)).unwrap();
        assert_eq!(part, (vec![7; 3], Readable::Part));
        let other = read_through(failing(13)).unwrap_err();
        assert_eq!(other.raw_os_error(), Some(13));
        let whole = read_through([1, 2].as_slice()).unwrap();
        assert_eq!(whole, (vec![1, 2], Readable::Whole));
    }

    #[test]
    fn a_mark_vouches_for_what_was_read_only_if_it_names_the_next_record() {
        let mut batch = Batch {
            records: Vec::new(),
            next: Lsn::new(4),
            len: 90,
            synced_len: 20,
        };
        batch.synced(SyncMark::new(Lsn::new(3)));
        assert_eq!(batch.synced_len, 20, "a record after it is not vouched for");
        batch.synced(SyncMark::new(Lsn::new(4)));
        assert_eq!(batch.synced_len, 90, "all of them are");
    }

    #[test]
    fn a_log_keeps_no_more_memory_than_short_batches_take() {
        let dir = tempfile::tempdir().unwrap();
        let opened = Wal::open(dir.path(), Options::default(), Start::Oldest, |_, _| {
            Ok::<(), String>(())
        });
        let (mut wal, _) = opened.unwrap();
        let _long = wal.append_batch([vec![7; 5 * KEPT]]).unwrap();
        assert!(wal.buffer.capacity() <= KEPT, "{}", wal.buffer.capacity());
        let _short = wal.append_batch([vec![7; 9_000]]).unwrap();
        assert!(wal.buffer.capacity() > 9_000, "kept for the next");
    }
}
