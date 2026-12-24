//! What names a transaction across shards, where it is decided, and
//! until when its coordinator may be at work on it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fmt, io};

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::span::NamespaceId;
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
/// It is a moment on the clock coordinators share, to the microsecond, so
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
    /// The moment `millis` milliseconds into the shared clock.
    #[must_use]
    pub const fn new(millis: u64) -> Self {
        Self(millis.saturating_mul(MICROS))
    }

    /// The whole milliseconds into the shared clock.
    #[must_use]
    pub const fn millis(self) -> u64 {
        self.0.div_euclid(MICROS)
    }

    /// The moment `micros` microseconds into the shared clock.
    #[must_use]
    pub const fn from_micros(micros: u64) -> Self {
        Self(micros)
    }

    /// Microseconds into the shared clock: all there is to it.
    #[must_use]
    pub const fn micros(self) -> u64 {
        self.0
    }

    /// The moment `time` is on the wall clock, which the shared clock is:
    /// microseconds since the Unix epoch, none before it.
    #[must_use]
    pub fn of(time: SystemTime) -> Self {
        let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        Self(u64::try_from(since.as_micros()).unwrap_or(u64::MAX))
    }

    /// The moment `length` after this one: when what begins now means to be
    /// done, if it takes that long.
    #[must_use]
    pub fn after(self, length: Duration) -> Self {
        let length = u64::try_from(length.as_micros()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(length))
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
    pub(crate) const fn furthest(self) -> Self {
        Self(self.0.saturating_add(MOST_AHEAD))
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
    pub const fn is_near(self, clock: Self) -> bool {
        self.0.abs_diff(clock.0) <= DRIFT
    }

    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

/// The microseconds in a millisecond.
const MICROS: u64 = 1_000;

/// See [`Deadline::furthest`], in microseconds.
const MOST_AHEAD: u64 = 10_000 * MICROS;

/// How far, in microseconds, a client's clock may be from a shard's for the
/// shard to run a call at the moment the client says: a minute.
const DRIFT: u64 = 60_000 * MICROS;

impl fmt::Display for Deadline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}us", self.0)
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

/// Where a transaction across shards is decided: its primary key, and the
/// namespace that key is a key of. A transaction may span namespaces, so
/// the key alone does not say which shard holds it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Primary {
    namespace: NamespaceId,
    key: Vec<u8>,
}

impl Primary {
    /// `key` of `namespace`.
    #[must_use]
    pub fn new(namespace: NamespaceId, key: impl Into<Vec<u8>>) -> Self {
        Self {
            namespace,
            key: key.into(),
        }
    }

    /// The namespace.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// The key.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Whether the key is at or after `at`: which half of a split at `at`
    /// keeps what is decided here.
    pub(crate) fn is_from(&self, at: &[u8]) -> bool {
        self.key.as_slice() >= at
    }

    /// Appends `namespace u32 | key`, the key length prefixed.
    ///
    /// # Errors
    ///
    /// When the key is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.namespace.get().to_le_bytes());
        put_bytes(out, &self.key)
    }

    /// Reads a primary written by [`Primary::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let namespace = NamespaceId::new(reader.read()?);
        Ok(Self::new(namespace, reader.bytes()?))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::Deadline;

    #[test]
    fn a_leader_follows_another_shard_as_far_as_clocks_may_differ() {
        let clock = Deadline::from_micros(50);
        for (seen, stamped) in [
            (0, 50),
            (50, 50),
            (51, 51),
            (50 + 10_000_000, 50 + 10_000_000),
            (51 + 10_000_000, 50 + 10_000_000),
        ] {
            assert_eq!(
                clock.following(Deadline::from_micros(seen)).micros(),
                stamped
            );
        }
    }

    #[test]
    fn a_moment_is_kept_to_the_microsecond() {
        let moment = Deadline::from_micros(1_999);
        assert_eq!(moment.millis(), 1, "whole ones");
        assert_eq!(moment.next(), Deadline::new(2));
        assert_eq!(Deadline::new(2).before(), moment);
        assert_eq!(moment.after(Duration::from_micros(1)), Deadline::new(2));
        assert_eq!(moment.after(Duration::MAX), Deadline::from_micros(u64::MAX));
        let time = std::time::UNIX_EPOCH + Duration::from_nanos(1_999_999);
        assert_eq!(Deadline::of(time), moment);
        assert_eq!(moment.to_string(), "1999us");
    }

    #[test]
    fn a_shard_believes_a_clock_a_minute_from_its_own() {
        let clock = Deadline::from_micros(100_000_000);
        for (told, near) in [
            (100_000_000 - 60_000_000, true),
            (100_000_000 + 60_000_000, true),
            (100_000_000 - 60_000_000 - 1, false),
            (100_000_000 + 60_000_000 + 1, false),
        ] {
            assert_eq!(Deadline::from_micros(told).is_near(clock), near, "{told}");
        }
    }
}
