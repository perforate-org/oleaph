//! What names a transaction across shards, where it is decided, and
//! until when its coordinator may be at work on it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fmt, io};

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::span::{SpaceId, Spans};
use crate::version::Version;

/// A transaction across shards, named by its coordinator. Ids must not
/// repeat: a shard that decided a transaction treats any later command
/// with its id as that transaction's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TxnId(u128);

impl TxnId {
    /// The transaction `id`.
    #[must_use]
    pub const fn new(id: u128) -> Self {
        Self(id)
    }

    /// The raw id.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }

    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

impl fmt::Display for TxnId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t{:x}", self.0)
    }
}

/// Until when the coordinator of a transaction across shards may still be
/// at work on it.
///
/// It is a moment on the clock coordinators share, to the nanosecond, so
/// that what happens one after another happens at one moment after
/// another. Past it, whoever finds the transaction's locks may resolve it at its primary.
///
/// Shards only keep a deadline and hand it to whoever runs into the lock:
/// applying entries never reads a clock, so every replica decides alike.
/// A clock that is off only resolves a transaction too early, which
/// aborts it, or too late, which keeps its keys locked longer; the
/// primary decides either way, so the outcome is the same everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Deadline(u64);

impl Deadline {
    /// The start of the shared clock.
    pub const ZERO: Self = Self(0);

    /// The last moment there is, in the year 2554.
    pub const MAX: Self = Self(u64::MAX);

    /// The moment `millis` milliseconds into the shared clock, or the last
    /// there is.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis.saturating_mul(NANOS))
    }

    /// The whole milliseconds into the shared clock, for those who count
    /// no finer: to compare moments, or to name one, take all of it.
    #[must_use]
    pub const fn millis(self) -> u64 {
        self.0.div_euclid(NANOS)
    }

    /// The moment `nanos` nanoseconds into the shared clock.
    #[must_use]
    pub const fn from_nanos(nanos: u64) -> Self {
        Self(nanos)
    }

    /// Nanoseconds into the shared clock: all there is to it.
    #[must_use]
    pub const fn nanos(self) -> u64 {
        self.0
    }

    /// The moment `time` is on the wall clock, which the shared clock is:
    /// nanoseconds since the Unix epoch, none before it.
    #[must_use]
    pub fn of(time: SystemTime) -> Self {
        Self::ZERO.after(time.duration_since(UNIX_EPOCH).unwrap_or_default())
    }

    /// The moment `length` after this one, or the last there is: when what
    /// begins now means to be done, if it takes that long.
    #[must_use]
    pub fn after(self, length: Duration) -> Self {
        Self(self.0.saturating_add(nanos(length)))
    }

    /// The moment `length` before this one, or the clock's start.
    #[must_use]
    pub fn ago(self, length: Duration) -> Self {
        Self(self.0.saturating_sub(nanos(length)))
    }

    /// How long after `earlier` this moment is: nothing, if it is not.
    #[must_use]
    pub const fn since(self, earlier: Self) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }

    /// The first moment after this one.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// The last moment before this one, or the clock's start.
    #[must_use]
    pub const fn before(self) -> Self {
        Self(self.0.saturating_sub(1))
    }

    /// The furthest a command stamped with this moment moves a shard's
    /// clock to follow another shard's: further than the clocks of leaders
    /// kept on time drift apart, and short enough that a wrong moment does
    /// not spoil the deadlines of the shard's values.
    #[must_use]
    pub(crate) fn furthest(self) -> Self {
        self.after(MOST_AHEAD)
    }

    /// What a leader whose clock is at this moment stamps a command with
    /// that something at `seen`, on another shard, led to: no sooner than
    /// `seen`, so that a cut of every shard at one moment never holds the
    /// effect without the cause, but at most ten seconds past this moment,
    /// lest a wrong clock spoil the shard's deadlines.
    #[must_use]
    pub fn following(self, seen: Self) -> Self {
        self.max(seen.min(self.furthest()))
    }

    /// Whether the deadline has passed at `now`.
    #[must_use]
    pub fn has_passed(self, now: Self) -> bool {
        now > self
    }

    /// Whether a client that says it is this moment may be believed at
    /// `clock`: the two are at most a minute apart.
    #[must_use]
    pub fn is_near(self, clock: Self) -> bool {
        self.0.abs_diff(clock.0) <= nanos(DRIFT)
    }

    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

/// The nanoseconds in a millisecond.
const NANOS: u64 = 1_000_000;

/// See [`Deadline::furthest`].
const MOST_AHEAD: Duration = Duration::from_secs(10);

/// How far a client's clock may be from a shard's for the shard to run a
/// call at the moment the client says.
const DRIFT: Duration = Duration::from_secs(60);

/// `length` in nanoseconds, or the most there are.
fn nanos(length: Duration) -> u64 {
    u64::try_from(length.as_nanos()).unwrap_or(u64::MAX)
}

impl fmt::Display for Deadline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ns", self.0)
    }
}

/// When a shard did its part of a transaction across shards: the version
/// it made, and the moment, on the clock shards share.
///
/// A part prepared at a moment commits past it, and a commit's moment is
/// the same on every shard, whenever each is told
/// (`specs/snapshot/snapshot.qnt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    version: Version,
    moment: Deadline,
}

impl Stamp {
    /// `version`, at `moment`.
    #[must_use]
    pub const fn new(version: Version, moment: Deadline) -> Self {
        Self { version, moment }
    }

    /// The version, of the shard it was done on.
    #[must_use]
    pub const fn version(self) -> Version {
        self.version
    }

    /// The moment.
    #[must_use]
    pub const fn moment(self) -> Deadline {
        self.moment
    }

    /// Appends `version u64 | moment u64`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.version.get().to_le_bytes());
        self.moment.encode(out);
    }

    /// Reads a stamp written by [`Stamp::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let version = Version::new(reader.read()?);
        Ok(Self::new(version, Deadline::decode(reader)?))
    }
}

/// The moments a transaction across shards may commit at.
///
/// They are past the one each of its parts was prepared at, so that no shard
/// answered a read as of the commit before (`specs/snapshot/snapshot.qnt`),
/// and before any value it read alive expires, so that whoever finds the
/// value gone comes after it (`specs/txn/txn.qnt`, `expiry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moments {
    first: Deadline,
    end: Deadline,
}

impl Moments {
    /// Those from `first` on.
    #[must_use]
    pub const fn since(first: Deadline) -> Self {
        Self {
            first,
            end: Deadline::MAX,
        }
    }

    /// Those past `prepared`, the moment a part was prepared at.
    #[must_use]
    pub const fn past(prepared: Deadline) -> Self {
        Self::since(prepared.next())
    }

    /// Those of these before `end`.
    #[must_use]
    pub fn until(self, end: Deadline) -> Self {
        Self {
            first: self.first,
            end: self.end.min(end),
        }
    }

    /// Those that are of `other` too.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self {
            first: self.first.max(other.first),
            end: self.end.min(other.end),
        }
    }

    /// The first of them.
    #[must_use]
    pub const fn first(self) -> Deadline {
        self.first
    }

    /// The first of them that is not before `now`, if there is one.
    #[must_use]
    pub fn at(self, now: Deadline) -> Option<Deadline> {
        let at = self.first.max(now);
        (at < self.end).then_some(at)
    }

    /// Whether all of them are of `other` too.
    #[must_use]
    pub fn lie_in(self, other: Self) -> bool {
        self.and(other) == self
    }

    /// Appends `first u64 | end u64`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        self.first.encode(out);
        self.end.encode(out);
    }

    /// Reads what [`Moments::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let first = Deadline::decode(reader)?;
        let end = Deadline::decode(reader)?;
        Ok(Self { first, end })
    }
}

/// Where a transaction across shards is decided: its primary key, and the
/// space that key is a key of. A transaction may span spaces, so
/// the key alone does not say which shard holds it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Primary {
    space: SpaceId,
    key: Vec<u8>,
}

impl Primary {
    /// `key` of `space`.
    #[must_use]
    pub fn new(space: SpaceId, key: impl Into<Vec<u8>>) -> Self {
        Self {
            space,
            key: key.into(),
        }
    }

    /// The space.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.space
    }

    /// The key.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// The space, unless the shard of `space` that holds the keys in
    /// `held` holds the key too: whose shard it is that decides, where that
    /// one does not.
    #[must_use]
    pub fn elsewhere(&self, space: SpaceId, held: &Spans) -> Option<SpaceId> {
        let here = self.space == space && held.contains(&self.key);
        (!here).then_some(self.space)
    }

    /// Whether the key is at or after `at`: which half of a split at `at`
    /// keeps what is decided here.
    pub(crate) fn is_from(&self, at: &[u8]) -> bool {
        self.key.as_slice() >= at
    }

    /// Appends `space u32 | key`, the key length prefixed.
    ///
    /// # Errors
    ///
    /// When the key is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.space.get().to_le_bytes());
        put_bytes(out, &self.key)
    }

    /// Reads a primary written by [`Primary::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let space = SpaceId::new(reader.read()?);
        Ok(Self::new(space, reader.bytes()?))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Deadline, Moments, Primary};
    use crate::span::{End, SpaceId, Span, Spans};

    #[test]
    fn a_transaction_commits_at_the_moments_all_its_parts_may() {
        let [three, five, nine] = [3, 5, 9].map(Deadline::from_nanos);
        let one = Moments::past(three).until(nine);
        assert_eq!(one.first(), Deadline::from_nanos(4), "past it");
        assert_eq!(one.at(three), Some(Deadline::from_nanos(4)), "not before");
        assert_eq!(one.at(five), Some(five), "now");
        assert_eq!(one.at(nine.before()), Some(nine.before()), "the last");
        assert_eq!(one.at(nine), None, "over");
        let another = Moments::since(five);
        let both = Moments::since(five).until(nine);
        assert_eq!(one.and(another), both);
        assert_eq!(another.and(one), both);
        assert!(both.lie_in(one) && both.lie_in(another) && both.lie_in(both));
        assert!(!one.lie_in(another), "it starts before");
        assert!(!another.lie_in(one), "it ends after");
    }

    #[test]
    fn a_primary_is_elsewhere_unless_the_shard_holds_its_key() {
        let [ours, theirs] = [5, 9].map(SpaceId::new);
        let held = Spans::from(Span::new("a", End::Before(b"m".to_vec())).unwrap());
        let decided = |of, key: &str| Primary::new(of, key).elsewhere(ours, &held);
        assert_eq!(decided(ours, "a"), None, "here");
        assert_eq!(decided(ours, "z"), Some(ours), "on a shard beside it");
        assert_eq!(decided(theirs, "a"), Some(theirs), "in another space");
    }

    #[test]
    fn a_leader_follows_another_shard_as_far_as_clocks_may_differ() {
        let clock = Deadline::from_nanos(50);
        for (seen, stamped) in [
            (0, 50),
            (50, 50),
            (51, 51),
            (50 + 10_000_000_000, 50 + 10_000_000_000),
            (51 + 10_000_000_000, 50 + 10_000_000_000),
        ] {
            assert_eq!(clock.following(Deadline::from_nanos(seen)).nanos(), stamped);
        }
    }

    #[test]
    fn a_moment_is_kept_to_the_nanosecond() {
        let moment = Deadline::from_nanos(1_999_999);
        assert_eq!(moment.millis(), 1, "whole ones");
        assert_eq!(moment.next(), Deadline::from_millis(2));
        assert_eq!(Deadline::from_millis(2).before(), moment);
        assert_eq!(
            moment.after(Duration::from_nanos(1)),
            Deadline::from_millis(2)
        );
        assert_eq!(moment.after(Duration::MAX), Deadline::MAX);
        assert_eq!(
            Deadline::from_millis(2).ago(Duration::from_nanos(1)),
            moment
        );
        assert_eq!(moment.ago(Duration::MAX), Deadline::ZERO);
        assert_eq!(
            Deadline::from_millis(2).since(moment),
            Duration::from_nanos(1)
        );
        assert_eq!(moment.since(Deadline::from_millis(2)), Duration::ZERO);
        assert_eq!(Deadline::from_millis(u64::MAX), Deadline::MAX);
        let time = std::time::UNIX_EPOCH + Duration::from_nanos(1_999_999);
        assert_eq!(Deadline::of(time), moment);
        assert_eq!(moment.to_string(), "1999999ns");
    }

    #[test]
    fn a_shard_believes_a_clock_a_minute_from_its_own() {
        let clock = Deadline::from_nanos(100_000_000_000);
        for (told, near) in [
            (100_000_000_000 - 60_000_000_000, true),
            (100_000_000_000 + 60_000_000_000, true),
            (100_000_000_000 - 60_000_000_000 - 1, false),
            (100_000_000_000 + 60_000_000_000 + 1, false),
        ] {
            assert_eq!(Deadline::from_nanos(told).is_near(clock), near, "{told}");
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Primary;
    use oleaph_codec::Reader;

    /// Decoding a primary never panics, and a decoded primary encodes back to
    /// exactly the bytes it was read from.
    #[kani::proof]
    #[kani::unwind(14)]
    fn primaries_decode_totally_and_roundtrip() {
        let buf: [u8; 12] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(decoded) = Primary::decode(&mut reader) {
            let read = len - reader.rest().len();
            let mut out = Vec::new();
            assert!(decoded.encode(&mut out).is_ok(), "small key");
            assert_eq!(out.as_slice(), &buf[..read], "roundtrip");
        }
    }
}
