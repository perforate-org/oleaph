//! Versions of the state, how many of them stay readable, and why one
//! cannot be read.
//!
//! Verus proves what the horizon and the windows are, for every version
//! and retention (`verus/README.md`).

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU64;

use oleaph_codec::{DecodeError, Reader};
use oleaph_wal::Lsn;
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use crate::across::Deadline;

verus! {

/// A version of the state: the position of the command that made it.
///
/// Every command that changes the state gets a version above the one
/// before it. A single-node [`Db`](crate::Db) uses the command's log
/// sequence number, a replica the index of its Raft entry, so every
/// replica gives the same command the same version. [`Version::ZERO`] is
/// the empty state before any command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version(u64);

impl Version {
    /// The empty state before any command.
    pub exec const ZERO: Self = Self(0);

    /// The raw version, in proofs.
    pub closed spec fn raw(self) -> int {
        self.0 as int
    }

    /// Wraps a raw version.
    #[must_use]
    pub const fn new(version: u64) -> (wrapped: Self)
        ensures
            wrapped.raw() == version,
    {
        Self(version)
    }

    /// The raw version.
    #[must_use]
    pub const fn get(self) -> (raw: u64)
        ensures
            raw == self.raw(),
    {
        self.0
    }
}

/// The oldest version that reads as it was, in proofs: `r` behind
/// `newest`, or the first version.
pub open spec fn horizon_of(kept: int, newest: int) -> int {
    if newest >= kept {
        newest - kept
    } else {
        0
    }
}

/// How many versions behind the newest one a read may still look.
///
/// With a retention of `r` and the newest version `v`, every version from
/// `v - r` on reads as it was; older ones are gone, and a transaction that
/// read one of them aborts. The retention is part of the state and of its
/// snapshots, so every replica forgets the same versions at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Retention(NonZeroU64);

impl Retention {
    /// The retention a new state starts with: long enough for a transaction
    /// to run while thousands of others commit.
    #[verifier::external]
    pub const DEFAULT: Self = match NonZeroU64::new(4096) {
        Some(versions) => Self(versions),
        None => Self(NonZeroU64::MIN),
    };

    /// How many versions are kept, in proofs.
    pub closed spec fn kept(self) -> int {
        self.0.get() as int
    }

    /// Keeps `versions` versions behind the newest one readable.
    #[must_use]
    pub const fn new(versions: NonZeroU64) -> (retention: Self)
        ensures
            retention.kept() == versions.get(),
    {
        Self(versions)
    }

    /// The number of versions kept.
    #[must_use]
    pub const fn get(self) -> (kept: NonZeroU64)
        ensures
            kept.get() == self.kept(),
    {
        self.0
    }

    /// The oldest version that still reads as it was when `newest` is the
    /// newest one: never past `newest`, and never more than the retention
    /// behind it.
    #[must_use]
    pub const fn horizon(self, newest: Version) -> (horizon: Version)
        ensures
            horizon.raw() == horizon_of(self.kept(), newest.raw()),
            horizon.raw() <= newest.raw(),
            newest.raw() - horizon.raw() <= self.kept(),
    {
        Version(newest.0.saturating_sub(self.0.get()))
    }

    /// Whether a read at `at` sees what it held, when `newest` is the
    /// newest version.
    ///
    /// # Errors
    ///
    /// When `at` is behind the horizon, or ahead of `newest`.
    pub const fn readable(self, newest: Version, at: Version) -> (readable: Result<(), Unreadable>)
        ensures
            readable is Ok <==> horizon_of(self.kept(), newest.raw()) <= at.raw() <= newest.raw(),
            readable matches Err(Unreadable::Ahead { .. }) <==> at.raw() > newest.raw(),
    {
        if at.0 > newest.0 {
            return Err(Unreadable::Ahead { at, newest });
        }
        let horizon = self.horizon(newest);
        if at.0 < horizon.0 {
            return Err(Unreadable::Forgotten { at, horizon });
        }
        Ok(())
    }
}

/// The horizon only moves forward: once forgotten, a version stays
/// forgotten.
pub proof fn horizon_moves_forward(kept: int, older: int, newer: int)
    requires
        kept >= 1,
        0 <= older <= newer,
    ensures
        horizon_of(kept, older) <= horizon_of(kept, newer),
{
}

/// Why a version cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[verifier::external_derive]
#[non_exhaustive]
pub enum Unreadable {
    /// The version is behind the horizon of the retention: what it held is
    /// forgotten.
    #[error("{at} is forgotten: the oldest readable version is {horizon}")]
    Forgotten {
        /// The version asked for.
        at: Version,
        /// The oldest version still readable.
        horizon: Version,
    },
    /// The version is ahead of the newest one applied.
    #[error("{at} is not applied yet: the newest version is {newest}")]
    Ahead {
        /// The version asked for.
        at: Version,
        /// The newest version.
        newest: Version,
    },
}

} // verus!

/// The most bytes that a state keeps for reads at older versions, of values
/// written over or removed and of the keys they were at, but for those of its
/// newest versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryLimit(NonZeroU64);

impl HistoryLimit {
    /// The limit of a replicated state in memory: a quarter of the size
    /// at which its shard splits.
    pub const DEFAULT: Self = match NonZeroU64::new(32 << 20) {
        Some(bytes) => Self(bytes),
        None => Self(NonZeroU64::MIN),
    };

    /// At most `bytes` bytes.
    #[must_use]
    pub const fn new(bytes: NonZeroU64) -> Self {
        Self(bytes)
    }

    /// How many bytes one [`Run`] counts before the next starts: few enough
    /// that forgetting one at a time keeps close to the limit, and enough
    /// that a state counts no more than some [`RUNS`] of them.
    const fn run(self) -> u64 {
        self.0.get() >> RUNS.ilog2()
    }
}

/// About how many runs of versions a full history is counted in: a power
/// of two.
const RUNS: u64 = 64;

/// The versions after the run before it up to `last`, and the bytes of what
/// they wrote over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    last: Version,
    bytes: u64,
}

/// How far back the reads of a state look: as many versions as its
/// [`Retention`] keeps, but no further than its [`HistoryLimit`] lets them,
/// if it has one.
///
/// A retention counts versions, whatever they wrote: 4096 versions of a 100
/// byte value are 400 KB, and of a 128 KB value 512 MB, which the state would
/// keep in memory and write to every image beside a few megabytes of keys. A
/// limit bounds the bytes: once the values written over since a version take
/// more, the versions up to it are forgotten, however few they are. Values are
/// counted with their keys: a version that removes ten thousand keys without
/// values keeps ten thousand keys.
///
/// It follows from the commands applied alone, so every replica forgets the
/// same versions at the same time, and is part of the state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lookback {
    retention: Retention,
    limit: Option<HistoryLimit>,
    /// The oldest version the limit lets read.
    floor: Version,
    /// Runs of versions, one after another, past the floor.
    runs: VecDeque<Run>,
}

impl Lookback {
    /// As far as `retention` keeps versions, whatever they wrote over.
    pub(crate) const fn new(retention: Retention) -> Self {
        Self {
            retention,
            limit: None,
            floor: Version::ZERO,
            runs: VecDeque::new(),
        }
    }

    /// Likewise, but no further than `limit` lets it from the next version on.
    pub(crate) fn within(self, limit: HistoryLimit) -> Self {
        Self {
            limit: Some(limit),
            ..Self::new(self.retention)
        }
    }

    /// How many versions stay readable, but for the limit.
    pub(crate) const fn retention(&self) -> Retention {
        self.retention
    }

    /// The most bytes of values written over that it lets keep, if any.
    pub(crate) const fn limit(&self) -> Option<HistoryLimit> {
        self.limit
    }

    /// The oldest version the limit lets read: it only moves forward.
    pub(crate) const fn floor(&self) -> Version {
        self.floor
    }

    /// The oldest version that still reads as it was when `newest` is the
    /// newest one.
    pub(crate) fn horizon(&self, newest: Version) -> Version {
        self.retention.horizon(newest).max(self.floor)
    }

    /// Whether a read at `at` sees what it held, when `newest` is the
    /// newest version.
    ///
    /// # Errors
    ///
    /// When `at` is behind the horizon, or ahead of `newest`.
    pub(crate) fn readable(&self, newest: Version, at: Version) -> Result<(), Unreadable> {
        let horizon = self.horizon(newest);
        if at < horizon {
            return Err(Unreadable::Forgotten { at, horizon });
        }
        self.retention.readable(newest, at)
    }

    /// Counts `bytes` written over by `version`, the newest, which is
    /// behind none counted before. What the retention forgets counts no more.
    pub(crate) fn count(&mut self, version: Version, bytes: u64) {
        let Some(limit) = self.limit else {
            return;
        };
        let horizon = self.retention.horizon(version);
        while self.runs.front().is_some_and(|run| run.last <= horizon) {
            let _behind = self.runs.pop_front();
        }
        match self.runs.back_mut() {
            Some(run) if run.last == version || run.bytes < limit.run() => {
                run.last = version;
                run.bytes = run.bytes.saturating_add(bytes);
            }
            _ => self.runs.push_back(Run {
                last: version,
                bytes,
            }),
        }
        let mut kept = self
            .runs
            .iter()
            .fold(0, |sum: u64, run| sum.saturating_add(run.bytes));
        // The newest run stays: what the newest version wrote over is what
        // a read just before it sees.
        while kept > limit.0.get()
            && self.runs.len() > 1
            && let Some(run) = self.runs.pop_front()
        {
            kept = kept.saturating_sub(run.bytes);
            self.floor = run.last;
        }
    }

    /// Writes it as `retention u64 | limit u64 | floor u64 | count u32 |
    /// (last u64 | bytes u64)*`, the limit 0 when there is none.
    pub(crate) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.retention.get().get().to_le_bytes())?;
        let limit = self.limit.map_or(0, |limit| limit.0.get());
        out.write_all(&limit.to_le_bytes())?;
        out.write_all(&self.floor.get().to_le_bytes())?;
        let count = u32::try_from(self.runs.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for run in &self.runs {
            out.write_all(&run.last.get().to_le_bytes())?;
            out.write_all(&run.bytes.to_le_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Lookback::encode`] wrote for a state at `newest`.
    pub(crate) fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let retention = NonZeroU64::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let limit = NonZeroU64::new(reader.read()?).map(HistoryLimit);
        let floor = Version::new(reader.read()?);
        let mut runs = VecDeque::new();
        let mut before = floor;
        for _ in 0..reader.read::<u32>()? {
            let run = Run {
                last: Version::new(reader.read()?),
                bytes: reader.read()?,
            };
            if run.last <= before {
                return Err(DecodeError::Invalid);
            }
            before = run.last;
            runs.push_back(run);
        }
        if before > newest || (limit.is_none() && before > Version::ZERO) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            retention: Retention::new(retention),
            limit,
            floor,
            runs,
        })
    }
}

/// Why a state cannot be read as of a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unsettled {
    /// Something may still commit at or before the moment: the state is
    /// settled only up to `closed`.
    #[error("what commits by then is not settled yet: it is up to {closed}")]
    Open {
        /// The last moment nothing can still commit at.
        closed: Deadline,
    },
    /// The versions of the moment are behind the horizon of the
    /// retention: what they held is forgotten.
    #[error("what the state held then is forgotten")]
    Forgotten,
}

/// About how many bytes a version that is kept takes beside its value: what it is
/// filed under, and its share of the pages and boxes around it.
const TRACE: usize = 64;

/// About how many bytes a write to `key` leaves to be kept for reads at older
/// versions, where it `held` a value: that value, and what it is found by. A key
/// that is removed would be gone but for them, whatever its value took.
pub(crate) fn left_behind(key: &[u8], held: Option<&[u8]>) -> u64 {
    let Some(value) = held else {
        return 0;
    };
    let kept = value.len().saturating_add(key.len()).saturating_add(TRACE);
    u64::try_from(kept).unwrap_or(u64::MAX)
}

impl From<Lsn> for Version {
    fn from(lsn: Lsn) -> Self {
        Self(lsn.get())
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

impl Default for Retention {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_wal::Lsn;

    use super::{HistoryLimit, Lookback, Retention, Unreadable, Version};

    #[test]
    fn the_horizon_trails_the_newest_version() {
        let retention = Retention::new(NonZeroU64::new(3).unwrap());
        assert_eq!(retention.horizon(Version::new(10)), Version::new(7), "back");
        assert_eq!(retention.horizon(Version::new(2)), Version::ZERO, "floor");
        assert_eq!(Retention::default().get().get(), 4096, "default");
    }

    #[test]
    fn versions_show_and_convert() {
        assert_eq!(Version::new(4).to_string(), "v4", "display");
        assert_eq!(Version::from(Lsn::new(9)), Version::new(9), "from lsn");
        assert_eq!(Version::new(9).get(), 9, "raw");
    }

    fn limited(bytes: u64) -> Lookback {
        Lookback::new(Retention::DEFAULT).within(HistoryLimit::new(NonZeroU64::new(bytes).unwrap()))
    }

    fn encoded(lookback: &Lookback) -> Vec<u8> {
        let mut out = Vec::new();
        lookback.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn the_default_limit_is_a_quarter_of_a_shard() {
        let bytes = NonZeroU64::new(33_554_432).unwrap();
        assert_eq!(HistoryLimit::DEFAULT, HistoryLimit::new(bytes));
    }

    #[test]
    fn the_floor_passes_what_takes_more_than_the_limit() {
        let mut lookback = limited(64);
        for version in 1..=3 {
            lookback.count(Version::new(version), 30);
        }
        assert_eq!(lookback.floor(), Version::new(1), "60 bytes after it");
        lookback.count(Version::new(4), 4);
        assert_eq!(lookback.floor(), Version::new(1), "64, the limit");
        lookback.count(Version::new(5), 1);
        assert_eq!(lookback.floor(), Version::new(2));
        lookback.count(Version::new(6), 1000);
        assert_eq!(lookback.floor(), Version::new(5), "the newest stays");
    }

    #[test]
    fn small_writes_share_a_run() {
        let mut lookback = limited(6400);
        for version in 1..=1000 {
            lookback.count(Version::new(version), 10);
        }
        assert_eq!(lookback.runs.len(), 64, "of 100 bytes each");
        assert_eq!(lookback.floor(), Version::new(360));
    }

    #[test]
    fn what_the_retention_forgot_counts_no_more() {
        let limit = HistoryLimit::new(NonZeroU64::new(64).unwrap());
        let mut lookback = Lookback::new(Retention::new(NonZeroU64::MIN)).within(limit);
        lookback.count(Version::new(1), 60);
        lookback.count(Version::new(2), 60);
        assert_eq!(lookback.floor(), Version::ZERO, "60 bytes left");
        assert_eq!(lookback.runs.len(), 1);
    }

    #[test]
    fn nothing_is_counted_without_a_limit() {
        let unlimited = Lookback::new(Retention::DEFAULT);
        let mut lookback = unlimited.clone();
        lookback.count(Version::new(1), u64::MAX);
        lookback.count(Version::new(2), u64::MAX);
        assert_eq!(lookback, unlimited);
    }

    #[test]
    fn it_roundtrips_and_refuses_versions_out_of_order() {
        let mut lookback = limited(64);
        for version in 1..=5 {
            lookback.count(Version::new(version), 30);
        }
        for (kept, newest) in [
            (lookback.clone(), 5),
            (Lookback::new(Retention::DEFAULT), 0),
        ] {
            let bytes = encoded(&kept);
            let mut reader = Reader::new(&bytes);
            let read = Lookback::decode(&mut reader, Version::new(newest));
            assert_eq!(read, Ok(kept));
            assert_eq!(reader.finish(), Ok(()));
        }
        let read = |kept: &Lookback, newest| {
            Lookback::decode(&mut Reader::new(&encoded(kept)), Version::new(newest))
        };
        assert_eq!(read(&lookback, 4), Err(DecodeError::Invalid), "newer");
        let mut twice = lookback.clone();
        twice.runs.extend(lookback.runs.back());
        assert_eq!(read(&twice, 5), Err(DecodeError::Invalid), "repeated");
        let mut behind = lookback.clone();
        behind.floor = Version::new(4);
        assert_eq!(read(&behind, 5), Err(DecodeError::Invalid), "forgotten");
        lookback.limit = None;
        assert_eq!(read(&lookback, 5), Err(DecodeError::Invalid), "no limit");
    }

    #[test]
    fn a_read_looks_no_further_back_than_either_bound() {
        let mut lookback = limited(64);
        for version in 1..=5 {
            lookback.count(Version::new(version), 60);
        }
        let newest = Version::new(5);
        let horizon = Version::new(4);
        assert_eq!(lookback.horizon(newest), horizon, "the limit's");
        assert_eq!(lookback.readable(newest, horizon), Ok(()));
        assert_eq!(lookback.readable(newest, newest), Ok(()));
        let behind = Version::new(3);
        let forgotten = Unreadable::Forgotten {
            at: behind,
            horizon,
        };
        assert_eq!(lookback.readable(newest, behind), Err(forgotten));
        let next = Version::new(6);
        let ahead = Unreadable::Ahead { at: next, newest };
        assert_eq!(lookback.readable(newest, next), Err(ahead));
        assert_eq!(
            lookback.horizon(Version::new(5000)),
            Version::new(904),
            "the retention's"
        );
    }
}
