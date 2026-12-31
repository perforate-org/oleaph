//! The log: opening with replay and tail repair, appending, purging.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::bytes::len_u64;
use crate::error::{Corruption, Error, InvalidFrame, Result};
use crate::frame::{self, Decoded, Payload};
use crate::lsn::{Lsn, LsnRange};
use oleaph_crypto::{SigningKey, VerifyingKey};
use oleaph_metrics::Histogram;

use crate::disk::{self, Appender, sync_dir};
use crate::marks::Marks;
use crate::seal::{
    Digest, Head, Integrity, Keyring, Opened, Protection, Seal, SealDamage, Sealing, Signer,
};
use crate::segment::{self, Format, Header, Purged, Segment, Shrunk, Spare};
use crate::view::View;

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
    pub fn flush(self) -> std::io::Result<()> {
        self.0.sync_data()
    }
}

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
}

impl Default for Options {
    fn default() -> Self {
        // @ael-label wal-default-protection
        Self {
            segment_size: 64 * 1024 * 1024,
            integrity: Integrity::Checksum,
            spares: 1,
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

/// The keys a chain signs with.
#[derive(Debug, Clone)]
enum Keys {
    /// One key, of [`Integrity::Signed`].
    One(SigningKey),
    /// The ring of [`Integrity::Keyed`], whose protection names the key.
    Ring(Keyring),
}

impl Keys {
    /// The key that signs batches written with `protection`.
    const fn signing(&self, protection: Protection) -> Option<&SigningKey> {
        match (self, protection) {
            (Self::One(key), Protection::Signature(_)) => Some(key),
            (Self::Ring(ring), Protection::Signature(signer)) => Some(ring.key(signer)),
            (_, Protection::Checksum) => None,
        }
    }
}

/// How appended records are sealed: the keys, how the active segment
/// protects them, and the digest of the last signed record.
#[derive(Debug, Clone)]
enum Chain {
    Checksummed,
    Keyed {
        keys: Keys,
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
    /// `head`, and whose newest segment is sealed as `newest` says: a
    /// keyed log goes on signing with its post-quantum key, until
    /// [`Wal::protect`] names the other.
    fn new(integrity: Integrity, head: Head, newest: Option<Sealing>) -> Self {
        let mode = Mode::of(&integrity);
        let writes = integrity.protection();
        match integrity {
            Integrity::Checksum => Self::Checksummed,
            Integrity::Signed(key) => Self::Keyed {
                keys: Keys::One(key),
                writes,
                mode,
                head,
            },
            Integrity::Keyed(ring) => Self::Keyed {
                keys: Keys::Ring(ring),
                writes: match newest {
                    Some(Sealing::Signature) => Protection::Signature(Signer::default()),
                    Some(Sealing::Checksum) => Protection::Checksum,
                    None => writes,
                },
                mode,
                head,
            },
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
                writes: Protection::Signature(_),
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
                keys, writes, head, ..
            } => {
                let key = keys.signing(*writes)?;
                let (seal, next) = match place {
                    InBatch::Inside => head.link(lsn.get(), payload),
                    InBatch::Last => head.sign(key, lsn.get(), payload),
                };
                *head = next;
                Some(seal)
            }
            Self::Checksummed => None,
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

/// How scanned records are checked: what the segments may be, the keys,
/// the digest of the last signed record read, and how the segment being
/// read protects its records.
#[derive(Debug, Clone)]
struct Check {
    /// How every segment must be sealed, unless the log is keyed.
    fixed: Option<Sealing>,
    /// The keys signatures may be by: none for a checksummed log.
    keys: Vec<VerifyingKey>,
    /// `None` until the first signed segment, whose anchor is taken on
    /// trust: the records before it are gone, or not signed.
    head: Option<Head>,
    /// The head after the last batch a signed record closed, or the
    /// segment's anchor: where reading goes back to when the batch after
    /// it is cut off.
    settled: Option<Head>,
    /// How the segment being read seals its records.
    reading: Sealing,
}

impl Check {
    fn new(integrity: &Integrity) -> Self {
        let (fixed, keys) = match integrity {
            Integrity::Checksum => (Some(Sealing::Checksum), Vec::new()),
            Integrity::Signed(key) => (Some(Sealing::Signature), vec![key.verifying_key()]),
            Integrity::Keyed(ring) => (None, ring.verifying_keys()),
        };
        Self {
            fixed,
            keys,
            head: None,
            settled: None,
            reading: integrity.protection().sealing(),
        }
    }

    /// The most bytes a segment header here may take: a newest segment
    /// with less was cut short by a crash.
    const fn header_len(&self) -> usize {
        let signed = Format::Signed {
            anchor: Digest::GENESIS,
        };
        match self.fixed {
            Some(Sealing::Checksum) => Format::Checksummed.header_len(),
            Some(Sealing::Signature) | None => signed.header_len(),
        }
    }

    /// Checks that a segment in `format` whose first record is `first`
    /// may be read here and continues the chain.
    fn enter(&mut self, format: Format, first: Lsn) -> Result<(), Corruption> {
        let found = format.sealing();
        let expected = self.fixed.unwrap_or(found);
        if expected != found || (found == Sealing::Signature && self.keys.is_empty()) {
            return Err(Corruption::Protection {
                expected: self.fixed.unwrap_or(Sealing::Checksum),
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
        match (self.reading, self.keys.as_slice(), &mut self.head) {
            (Sealing::Checksum, _, _) => Ok(Opened::Signed(record)),
            (Sealing::Signature, keys @ [_, ..], Some(head)) => {
                let (opened, next) = head
                    .open(keys, lsn.get(), record)
                    .map_err(|damage| Corruption::Seal { lsn, damage })?;
                *head = next;
                if matches!(opened, Opened::Signed(_)) {
                    self.settled = Some(next);
                }
                Ok(opened)
            }
            // `enter` lets in no signed segment without a key, and takes
            // the anchor of the first one.
            (Sealing::Signature, _, _) => Err(Corruption::Protection {
                expected: Sealing::Checksum,
                found: Sealing::Signature,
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
    fn start(
        &mut self,
        dir: &Path,
        first: Lsn,
        format: Format,
    ) -> std::io::Result<(Segment, Appender)> {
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
    /// Where some of the records are.
    marks: Marks,
    replayed: u64,
    damage: Option<TailDamage>,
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
    data: &'a [u8],
    place: Place,
    after: Lsn,
}

impl Wal {
    /// Opens the log in `dir`, creating it when it does not exist, checks
    /// every record and passes those that `start` asks for to `replay`, in
    /// order.
    ///
    /// A damaged tail is cut off and returned in the report.
    ///
    /// # Errors
    ///
    /// [`Error::Corrupt`] for damage that a crash cannot explain, including
    /// a signed record that does not check out, [`Error::Gap`] or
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
            report,
        } = recover(&mut segments, &mut check, after, &mut replay)?;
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
            Some(segment) => Some(segment.reopen(active_len)?),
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
        self.buffer.clear();
        let mut chain = self.chain.clone();
        let mut end = self.next;
        let mut payloads = payloads.into_iter().peekable();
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
        let written = self.write_buffer();
        if written.is_err() {
            self.health = Health::Poisoned;
        }
        written?;
        if let Some(active) = self.segments.last_mut() {
            active.mark(self.next, self.active_len);
        }
        self.active_len = self.active_len.saturating_add(len_u64(self.buffer.len()));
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
                writes: Protection::Signature(_),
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
        if rolled.is_err() {
            self.health = Health::Poisoned;
        }
        Ok(rolled?)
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

    fn write_buffer(&mut self) -> std::io::Result<()> {
        if self.active_len >= self.segment_size {
            self.roll()?;
        }
        self.active.write_marked(&mut self.buffer, &frame::END)
    }

    /// Goes on in a new segment, in the chain's format, written over a
    /// spare when there is one. One that holds no record yet is written
    /// over instead, since the new one takes its name.
    fn roll(&mut self) -> std::io::Result<()> {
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
        Ok(())
    }

    /// What has the disk take the records written so far, apart from the log:
    /// [`Wal::sync`] takes less after it.
    ///
    /// # Errors
    ///
    /// When the system has no more files to give.
    pub fn flusher(&self) -> std::io::Result<Flusher> {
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
        if synced.is_err() {
            self.health = Health::Poisoned;
        }
        Ok(synced?)
    }
}

/// What reading every segment found.
struct Recovered {
    /// The position after the last valid record.
    next: Lsn,
    /// Bytes up to the end of the last valid record in the newest segment.
    active_len: u64,
    report: RecoveryReport,
}

/// Reads `segments` in order, checking that each one continues the one
/// before it, and replays the records after `after`.
fn recover<F, E>(
    segments: &mut [Segment],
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
        report: RecoveryReport {
            replayed: 0,
            truncated_tail: None,
        },
    };
    let count = segments.len();
    for (index, segment) in segments.iter_mut().enumerate() {
        let next = recovered.next;
        if index == 0 && segment.first() > next {
            return Err(Error::Gap {
                after,
                first: segment.first(),
            });
        }
        if index > 0 && segment.first() != next {
            return Err(segment.corrupt(
                0,
                Corruption::LsnMismatch {
                    expected: next,
                    found: segment.first(),
                },
            ));
        }
        let place = if index.saturating_add(1) == count {
            Place::Newest
        } else {
            Place::Older
        };
        let data = fs::read(segment.path())?;
        let reading = Reading {
            segment,
            data: &data,
            place,
            after,
        };
        let scan = reading.scan(check, replay)?;
        let report = &mut recovered.report;
        report.replayed = report.replayed.saturating_add(scan.replayed);
        report.truncated_tail = scan.damage.map(|damage| TruncatedTail {
            segment: segment.path().to_path_buf(),
            offset: len_u64(scan.valid_len),
            discarded_bytes: len_u64(data.len().saturating_sub(scan.valid_len)),
            damage,
        });
        recovered.next = scan.next;
        recovered.active_len = len_u64(scan.valid_len);
        segment.index(scan.marks);
    }
    Ok(recovered)
}

impl Reading<'_> {
    /// Reads the frames of the segment, checking each one and replaying
    /// those after `after`.
    fn scan<F, E>(self, check: &mut Check, replay: &mut F) -> Result<Scan>
    where
        F: FnMut(Lsn, &[u8]) -> Result<(), E>,
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let Some(header) = self.header(check)? else {
            return Ok(Scan {
                next: self.segment.first(),
                valid_len: 0,
                marks: Marks::default(),
                replayed: 0,
                damage: Some(TailDamage::Header),
            });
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
        let mut scan = Scan {
            next: header.first(),
            valid_len: header.format().header_len(),
            marks: Marks::default(),
            replayed: 0,
            damage: None,
        };
        // Linked records read since the last signed one; they count once
        // a signed record closes their batch.
        let mut batch = Batch {
            records: Vec::new(),
            next: scan.next,
            len: scan.valid_len,
        };
        loop {
            match self.next_batch(check, &mut batch)? {
                Step::Closed(records) => {
                    let replayed = replay_all(&mut deliver, records)?;
                    scan.replayed = scan.replayed.saturating_add(replayed);
                    scan.marks.note(scan.next, len_u64(scan.valid_len));
                    scan.next = batch.next;
                    scan.valid_len = batch.len;
                }
                Step::End => return Ok(scan),
                Step::Unsigned => return self.unsigned(scan, check),
                Step::Invalid(invalid) => {
                    check.rewind();
                    return self.cut(scan, invalid);
                }
            }
        }
    }

    /// Reads records into `batch` until one closes it.
    fn next_batch<'a>(&self, check: &mut Check, batch: &mut Batch<'a>) -> Result<Step<'a>>
    where
        Self: 'a,
    {
        loop {
            let (lsn, record, len) =
                match frame::decode(self.data.get(batch.len..).unwrap_or_default()) {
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
            return Err(self.corrupt(0, Corruption::BadHeader));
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
    fn unsigned(&self, mut scan: Scan, check: &mut Check) -> Result<Scan> {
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
        Ok(scan)
    }

    /// Ends the scan at an invalid frame: the torn tail of the newest
    /// segment, or corruption anywhere else.
    fn cut(&self, mut scan: Scan, invalid: InvalidFrame) -> Result<Scan> {
        if self.place == Place::Older {
            return Err(self.corrupt(scan.valid_len, Corruption::Frame(invalid)));
        }
        scan.damage = Some(TailDamage::Frame(invalid));
        Ok(scan)
    }

    fn corrupt(&self, offset: usize, reason: Corruption) -> Error {
        self.segment.corrupt(len_u64(offset), reason)
    }
}
