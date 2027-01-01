//! What a shard changed, in order, on the disk of each of its replicas: for
//! whoever copies the data elsewhere and must miss nothing.
//!
//! A replica notes what each version changed as it applies it. All replicas
//! apply the same versions, so they keep the same, and any of them can be
//! asked. One that crashes applies again what its last checkpoint does not
//! hold, and with it notes again what the disk lost: so [`Feed::sync`] comes
//! before each checkpoint.
//!
//! Whoever reads names a moment, not a place in a file: a transaction across
//! shards commits at one moment on all of them, and a shard keeps its past
//! when it splits. A shard that hears late of such a transaction notes it
//! after versions that committed later. Until its state is closed up to a
//! moment, there may be more to come of what committed by then, and
//! [`Feed::look`] is not to be asked for it.
//!
//! What is older than a moment is forgotten, and whoever asks for it is told
//! that it is, and starts over from a copy of all data.

mod done;
mod entry;
mod followers;
mod history;
mod recorder;
mod waiting;

use std::io;
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Deadline, Version};
use oleaph_wal::{Flusher, Lsn, Options, Start, Tidy, View, Wal};

pub use done::{Acts, Done};
pub use entry::{Act, Entry};
pub use followers::{Followable, Followed, Followers, Following, Legible, Looked, Unread};
pub use history::{Found, History, Recorded};
pub use recorder::{Age, Recorder};
use waiting::Waiting;

/// How large a file grows before the next begins: what is forgotten goes file
/// by file.
const FILE: u64 = 16_777_216;

/// How many files are kept at most: 1 GiB of them.
const FILES: usize = 64;

/// How many bytes of changes wait for each other at most, to be written at
/// once.
const TOGETHER: u64 = 65_536;

/// Why changes could not be kept or read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The files that hold them could not be written or read.
    #[error("the changes of a shard: {0}")]
    Files(#[from] oleaph_wal::Error),
    /// A change could not be written down.
    #[error("a change of a shard: {0}")]
    Entry(#[from] io::Error),
    /// What a file holds is no change.
    #[error("a change of a shard: {0}")]
    Damaged(#[from] DecodeError),
}

impl Error {
    /// Whether what was looked at was forgotten since: whoever asks again is
    /// told so.
    #[must_use]
    pub fn is_gone(&self) -> bool {
        let Self::Files(oleaph_wal::Error::Io(error)) = self else {
            return false;
        };
        error.kind() == io::ErrorKind::NotFound
    }
}

/// The changes of a shard, as one of its replicas keeps them.
#[derive(Debug)]
pub struct Feed {
    files: Wal,
    /// It holds all that committed after this moment.
    since: Deadline,
    /// The version up to which it knows what each changed.
    through: Version,
    /// Of all it holds, in order.
    stretches: Vec<Stretch>,
    /// About how many bytes one of them is.
    length: u64,
    waiting: Waiting,
}

impl Feed {
    /// The one kept in `dir`, of a shard whose state is at `version`. It begins
    /// there if there is none, or if that does not know what the versions up to
    /// there changed: it holds what committed after `since` then.
    ///
    /// # Errors
    ///
    /// When the files cannot be read or written, or are damaged.
    pub fn open(dir: impl Into<PathBuf>, version: Version, since: Deadline) -> Result<Self, Error> {
        Self::open_in(dir.into(), (version, since), FILE)
    }

    /// As [`Self::open`], in files that grow to about `size` bytes.
    fn open_in(
        dir: PathBuf,
        (version, from): (Version, Deadline),
        size: u64,
    ) -> Result<Self, Error> {
        let mut options = Options::default();
        options.segment_size = size;
        let length = size.div_euclid(64);
        let (mut since, mut through, mut stretches) = (None, Version::ZERO, Vec::new());
        let (files, _) = Wal::open(dir, options, Start::Oldest, |lsn, bytes| {
            let record = Record::decode(bytes)?;
            if let Noted::From(_) = record.noted {
                since = None;
                stretches.clear();
            }
            let _since = since.get_or_insert(record.clock);
            through = record.noted.version();
            let taken = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            Stretch::take_in(&mut stretches, length, (lsn, &record, taken));
            Ok::<_, DecodeError>(())
        })?;
        let mut feed = Self {
            files,
            since: since.unwrap_or(from),
            through,
            stretches,
            length,
            waiting: Waiting::default(),
        };
        if since.is_none() || through < version {
            feed.begin(version, from)?;
        }
        Ok(feed)
    }

    /// Begins anew at `version`, and holds what committed after `since`: what
    /// the versions before it changed is not known.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn begin(&mut self, version: Version, since: Deadline) -> Result<(), Error> {
        self.stretches.clear();
        let noted = Noted::From(version);
        self.write(&Record {
            clock: since,
            noted,
        })?;
        self.since = since;
        self.through = version;
        Ok(())
    }

    /// Notes `entry`, of the newest version, whose clock stands at `clock`,
    /// unless it is known: a replica applies some versions again as it starts.
    ///
    /// # Errors
    ///
    /// When it cannot be written: what follows must not be noted then.
    pub fn note(&mut self, entry: Entry, clock: Deadline) -> Result<(), Error> {
        if entry.version <= self.through {
            return Ok(());
        }
        self.through = entry.version;
        let noted = Noted::Changed(entry);
        self.write(&Record { clock, noted })
    }

    /// What has the disk take what was noted so far, while the feed goes on:
    /// [`Self::sync`] takes less after it.
    ///
    /// # Errors
    ///
    /// When it cannot be written, or the system has no more files to give.
    pub fn flusher(&mut self) -> Result<Flusher, Error> {
        self.write_waiting()?;
        Ok(self.files.flusher()?)
    }

    /// Puts all of it on the disk, and that it knows what each version up to
    /// `version` changed: before the state of that is stored.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn sync(&mut self, version: Version, clock: Deadline) -> Result<(), Error> {
        if version > self.through {
            self.through = version;
            let noted = Noted::Through(version);
            self.write(&Record { clock, noted })?;
        }
        self.write_waiting()?;
        Ok(self.files.sync()?)
    }

    /// What committed after `after`, up to `until`, to read apart from it: the
    /// feed goes on meanwhile. The state has to be closed up to `until`.
    ///
    /// # Errors
    ///
    /// When it cannot be written. [`Forgotten`] is told when some of it was, or
    /// was never noted.
    pub fn look(
        &mut self,
        after: Deadline,
        until: Deadline,
    ) -> Result<Result<Look, Forgotten>, Error> {
        if after < self.since {
            return Ok(Err(Forgotten(self.since)));
        }
        self.write_waiting()?;
        // The last of those that began by then may have gone on past it.
        let later = self.stretches.partition_point(|of| of.clock <= after);
        let stretches = self.stretches.get(later.saturating_sub(1)..);
        Ok(Ok(Look {
            files: self.files.view(),
            stretches: stretches.unwrap_or_default().to_vec(),
            after,
            until,
        }))
    }

    /// Forgets what committed before `before`, and the oldest of what is more
    /// than there is room for: as far as whole files go.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or removed.
    pub fn forget(&mut self, before: Deadline) -> Result<(), Error> {
        let starts: Vec<Lsn> = self.files.starts().collect();
        let excess = starts.len().saturating_sub(FILES);
        let mut kept = None;
        for (count, start) in starts.into_iter().enumerate().skip(1) {
            let Some(bytes) = self.files.read(start)? else {
                break;
            };
            let clock = Record::decode(&bytes)?.clock;
            if count > excess && clock >= before {
                break;
            }
            kept = Some((start, clock));
        }
        if let Some((start, clock)) = kept {
            let last = Lsn::new(start.get().saturating_sub(1));
            let _files = self.files.purge_through(last)?;
            self.since = self.since.max(clock);
            let later = self.stretches.partition_point(|of| of.start <= start);
            drop(self.stretches.drain(..later.saturating_sub(1)));
        }
        Ok(())
    }

    fn write(&mut self, record: &Record) -> Result<(), Error> {
        let next = self.files.next_lsn().get();
        let place = Lsn::new(next.saturating_add(self.waiting.count()));
        let length = self.waiting.push(record)?;
        Stretch::take_in(&mut self.stretches, self.length, (place, record, length));
        if self.waiting.size() < self.length.min(TOGETHER) {
            return Ok(());
        }
        self.write_waiting()
    }

    /// Writes what waits.
    fn write_waiting(&mut self) -> Result<(), Error> {
        if self.files.write_batch(self.waiting.iter())?.is_none() {
            return Ok(());
        }
        self.waiting.clear();
        if self.files.tidiness() == Tidy::Untidy {
            let _left = self.files.tidy()?;
        }
        Ok(())
    }
}

/// What a feed was asked for that it does not hold: it holds what committed
/// after this moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("what a shard changed by {} is not kept any more", .0.nanos())]
pub struct Forgotten(Deadline);

impl Forgotten {
    /// The moment after which it holds all that committed.
    #[must_use]
    pub const fn since(self) -> Deadline {
        self.0
    }
}

/// Some records next to each other, to find one without reading all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stretch {
    /// The first of them, and where the clock stood there.
    start: Lsn,
    clock: Deadline,
    /// The first moment that one of them committed at which came late.
    earliest: Option<Deadline>,
    /// How many bytes they are.
    size: u64,
}

impl Stretch {
    /// Adds `record`, the newest, at `start` and of `length` bytes, to the last
    /// of `all`, unless that has `most` bytes.
    fn take_in(all: &mut Vec<Self>, most: u64, (start, record, length): (Lsn, &Record, u64)) {
        let last = all.pop_if(|last| last.size < most);
        let mut last = last.unwrap_or(Self {
            start,
            clock: record.clock,
            earliest: None,
            size: 0,
        });
        last.size = last.size.saturating_add(length);
        last.earliest = [last.earliest, record.lateness()]
            .into_iter()
            .flatten()
            .min();
        all.push(last);
    }
}

/// The changes of some time, as [`Feed::look`] finds them.
#[derive(Debug)]
pub struct Look {
    files: View,
    /// From the one on in which that time begins.
    stretches: Vec<Stretch>,
    after: Deadline,
    until: Deadline,
}

/// Some changes of a shard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Changes {
    /// In the order they committed, and by version where that is the same.
    pub entries: Vec<Entry>,
    /// The moment up to which these are all: where to go on.
    pub until: Deadline,
}

impl Changes {
    /// `entries`, all that committed in some time that ended at `until`.
    #[must_use]
    pub const fn new(entries: Vec<Entry>, until: Deadline) -> Self {
        Self { entries, until }
    }
}

impl Look {
    /// The first of them: about `most` bytes, and all of the last moment.
    ///
    /// # Errors
    ///
    /// When they cannot be read, as when they were forgotten since
    /// ([`Error::is_gone`]).
    pub fn read(self, most: usize) -> Result<Changes, Error> {
        let Some(first) = self.stretches.first() else {
            return Ok(Changes {
                entries: Vec::new(),
                until: self.until,
            });
        };
        let (mut entries, mut size, mut until) = (Vec::new(), 0_usize, self.until);
        let mut end = late_through(&self.stretches, until);
        for record in self.files.records(first.start) {
            let (place, bytes) = record?;
            let Record { clock, noted } = Record::decode(&bytes)?;
            if clock > until && place >= end {
                break;
            }
            let Noted::Changed(entry) = noted else {
                continue;
            };
            if entry.moment <= self.after || entry.moment > until {
                continue;
            }
            size = size.saturating_add(bytes.len());
            entries.push(entry);
            if size >= most && clock < until {
                // Others may have committed at this very moment, or before it
                // and come late.
                until = clock;
                end = late_through(&self.stretches, until);
            }
        }
        entries.retain(|entry| entry.moment <= until);
        entries.sort_by_key(|entry| (entry.moment, entry.version));
        Ok(Changes { entries, until })
    }
}

/// The place in `stretches` from which on nothing committed by `until`, however
/// late it came.
fn late_through(stretches: &[Stretch], until: Deadline) -> Lsn {
    let mut last = stretches.iter().enumerate().rev();
    let last = last.find(|(_, of)| of.earliest.is_some_and(|moment| moment <= until));
    last.map_or(Lsn::ZERO, |(index, _)| {
        let next = stretches.get(index.saturating_add(1));
        next.map_or(Lsn::new(u64::MAX), |next| next.start)
    })
}

/// One record: where the shard's clock stood, and what was noted there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    clock: Deadline,
    noted: Noted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Noted {
    /// What this version and those before it changed is not known.
    From(Version),
    /// What each version up to this one changed is noted.
    Through(Version),
    Changed(Entry),
}

const FROM: u8 = 0;
const THROUGH: u8 = 1;
const CHANGED: u8 = 2;

impl Noted {
    const fn version(&self) -> Version {
        match self {
            Self::From(version) | Self::Through(version) => *version,
            Self::Changed(entry) => entry.version,
        }
    }
}

impl Record {
    /// The moment that its changes committed at, if that was before the clock.
    fn lateness(&self) -> Option<Deadline> {
        let Noted::Changed(entry) = &self.noted else {
            return None;
        };
        Some(entry.moment).filter(|moment| *moment < self.clock)
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.clock.nanos().to_le_bytes());
        let mut plain = |tag: u8, version: &Version| {
            out.push(tag);
            out.extend_from_slice(&version.get().to_le_bytes());
        };
        match &self.noted {
            Noted::From(version) => plain(FROM, version),
            Noted::Through(version) => plain(THROUGH, version),
            Noted::Changed(entry) => {
                out.push(CHANGED);
                entry.encode(out)?;
            }
        }
        Ok(())
    }

    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let clock = Deadline::from_nanos(reader.read()?);
        let noted = match reader.read::<u8>()? {
            FROM => Noted::From(Version::new(reader.read()?)),
            THROUGH => Noted::Through(Version::new(reader.read()?)),
            CHANGED => Noted::Changed(Entry::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(Self { clock, noted })
    }
}

#[cfg(test)]
mod tests;
