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
//! [`Feed::read`] is not to be asked for it.
//!
//! What is older than a moment is forgotten, and whoever asks for it is told
//! that it is, and starts over from a copy of all data.

mod entry;

use std::io;
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Deadline, Version};
use oleaph_wal::{Lsn, Options, Start, Wal};

pub use entry::{Act, Entry};

/// How large a file grows before the next begins: what is forgotten goes file
/// by file.
const FILE: u64 = 16_777_216;

/// How many files are kept at most: 1 GiB of them.
const FILES: usize = 64;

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

/// What [`Feed::read`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Read {
    /// All that committed after the moment asked for, up to `until`, in the
    /// order it committed, and by version where that is the same.
    Changes {
        /// The changes.
        entries: Vec<Entry>,
        /// The moment to go on after.
        until: Deadline,
    },
    /// Some of it was forgotten, or was never noted: it goes back to this
    /// moment.
    Forgotten(Deadline),
}

/// The changes of a shard, as one of its replicas keeps them.
#[derive(Debug)]
pub struct Feed {
    files: Wal,
    /// It holds all that committed after this moment.
    since: Deadline,
    /// The version up to which it knows what each changed.
    through: Version,
    /// Those that committed before the clock they were noted at, by place.
    late: Vec<(Lsn, Deadline)>,
}

impl Feed {
    /// The one kept in `dir`, of a shard whose state is at `version`, with its
    /// clock at `clock`. It begins there if there is none, or if that does not
    /// know what the versions up to there changed.
    ///
    /// # Errors
    ///
    /// When the files cannot be read or written, or are damaged.
    pub fn open(dir: impl Into<PathBuf>, state: (Version, Deadline)) -> Result<Self, Error> {
        Self::open_in(dir.into(), state, FILE)
    }

    /// As [`Self::open`], in files that grow to about `size` bytes.
    fn open_in(
        dir: PathBuf,
        (version, clock): (Version, Deadline),
        size: u64,
    ) -> Result<Self, Error> {
        let mut options = Options::default();
        options.segment_size = size;
        let (mut since, mut through, mut late) = (None, Version::ZERO, Vec::new());
        let (files, _) = Wal::open(dir, options, Start::Oldest, |lsn, bytes| {
            let record = Record::decode(bytes)?;
            if let Noted::From(_) = record.noted {
                since = None;
                late.clear();
            }
            let _since = since.get_or_insert(record.clock);
            through = record.noted.version();
            late.extend(record.lateness().map(|moment| (lsn, moment)));
            Ok::<_, DecodeError>(())
        })?;
        let mut feed = Self {
            files,
            since: since.unwrap_or(clock),
            through,
            late,
        };
        if since.is_none() || through < version {
            feed.begin(version, clock)?;
        }
        Ok(feed)
    }

    /// Begins anew at `version`, whose clock stands at `clock`: what the ones
    /// before it changed is not known.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn begin(&mut self, version: Version, clock: Deadline) -> Result<(), Error> {
        let noted = Noted::From(version);
        let _place = self.write(&Record { clock, noted })?;
        self.since = clock;
        self.through = version;
        self.late.clear();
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
        let record = Record { clock, noted };
        let place = self.write(&record)?;
        let late = record.lateness().map(|moment| (place, moment));
        self.late.extend(late);
        Ok(())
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
            let _place = self.write(&Record { clock, noted })?;
        }
        Ok(self.files.sync()?)
    }

    /// What committed after `after`, up to `until`: about `most` bytes of it,
    /// and all of the last moment. The state has to be closed up to `until`.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub fn read(&self, after: Deadline, until: Deadline, most: usize) -> Result<Read, Error> {
        if after < self.since {
            return Ok(Read::Forgotten(self.since));
        }
        let (mut entries, mut size, mut until) = (Vec::new(), 0_usize, until);
        let mut place = self.first_past(after)?;
        while let Some((record, length)) = self.record(place)? {
            if record.clock > until {
                break;
            }
            let is_late = record.lateness().is_some();
            if let Noted::Changed(entry) = record.noted
                && !is_late
            {
                entries.push(entry);
                size = size.saturating_add(length);
                if size >= most {
                    // Others may have committed at this very moment.
                    until = record.clock;
                }
            }
            place = place.next();
        }
        let committed = |moment: Deadline| moment > after && moment <= until;
        for (place, _) in self.late.iter().filter(|(_, moment)| committed(*moment)) {
            if let Some((record, _)) = self.record(*place)?
                && let Noted::Changed(entry) = record.noted
            {
                entries.push(entry);
            }
        }
        entries.sort_by_key(|entry| (entry.moment, entry.version));
        Ok(Read::Changes { entries, until })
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
            let Some((record, _)) = self.record(start)? else {
                break;
            };
            if count > excess && record.clock >= before {
                break;
            }
            kept = Some((start, record.clock));
        }
        if let Some((start, clock)) = kept {
            let last = Lsn::new(start.get().saturating_sub(1));
            let _files = self.files.purge_through(last)?;
            self.since = self.since.max(clock);
            self.late.retain(|(place, _)| *place >= start);
        }
        Ok(())
    }

    /// The first place whose clock stood past `moment`, or the end.
    fn first_past(&self, moment: Deadline) -> Result<Lsn, Error> {
        let mut from = self.files.starts().next().unwrap_or(Lsn::ZERO).get();
        let mut to = self.files.next_lsn().get();
        while let Some(half) = to.checked_sub(from).map(|count| count.div_euclid(2))
            && from != to
        {
            let middle = from.saturating_add(half);
            let is_past =
                { self.record(Lsn::new(middle))? }.is_none_or(|(record, _)| record.clock > moment);
            if is_past {
                to = middle;
            } else {
                from = middle.saturating_add(1);
            }
        }
        Ok(Lsn::new(from))
    }

    fn record(&self, place: Lsn) -> Result<Option<(Record, usize)>, Error> {
        let Some(bytes) = self.files.read(place)? else {
            return Ok(None);
        };
        Ok(Some((Record::decode(&bytes)?, bytes.len())))
    }

    fn write(&mut self, record: &Record) -> Result<Lsn, Error> {
        let place = self.files.next_lsn();
        let _written = self.files.write_batch([record.encode()?])?;
        Ok(place)
    }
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

    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = self.clock.nanos().to_le_bytes().to_vec();
        let mut plain = |tag: u8, version: &Version| {
            out.push(tag);
            out.extend_from_slice(&version.get().to_le_bytes());
        };
        match &self.noted {
            Noted::From(version) => plain(FROM, version),
            Noted::Through(version) => plain(THROUGH, version),
            Noted::Changed(entry) => {
                out.push(CHANGED);
                entry.encode(&mut out)?;
            }
        }
        Ok(out)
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
