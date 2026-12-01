//! Versions of the state, how many of them stay readable, and why one
//! cannot be read.
//!
//! Verus proves what the horizon and the windows are, for every version
//! and retention (`verus/README.md`).

use std::fmt;
use std::num::NonZeroU64;

use oleaph_wal::Lsn;
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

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

    /// Which window of [`Retention::get`] versions `version` falls in.
    /// Every time the newest version enters a new window, every key
    /// forgets the versions behind the horizon; two versions in one window
    /// are less than the retention apart, so that happens at least once
    /// every retention's worth of versions.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        reason = "the retention is never 0, and a window is a whole number of retentions"
    )]
    pub(crate) const fn window(self, version: Version) -> (window: u64)
        ensures
            window == version.raw() / self.kept(),
    {
        version.0 / self.0.get()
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

/// Two versions in one window are less than `kept` apart.
pub proof fn a_window_is_shorter_than_the_retention(kept: int, a: int, b: int)
    requires
        kept >= 1,
        0 <= a <= b,
        a / kept == b / kept,
    ensures
        b - a < kept,
{
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(a, kept);
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(b, kept);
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

    use super::{Retention, Version};
    use oleaph_wal::Lsn;

    #[test]
    fn the_horizon_trails_the_newest_version() {
        let retention = Retention::new(NonZeroU64::new(3).unwrap());
        assert_eq!(retention.horizon(Version::new(10)), Version::new(7), "back");
        assert_eq!(retention.horizon(Version::new(2)), Version::ZERO, "floor");
        assert_eq!(retention.window(Version::new(5)), 1, "window");
        assert_eq!(retention.window(Version::new(6)), 2, "next window");
        assert_eq!(Retention::default().get().get(), 4096, "default");
    }

    #[test]
    fn versions_show_and_convert() {
        assert_eq!(Version::new(4).to_string(), "v4", "display");
        assert_eq!(Version::from(Lsn::new(9)), Version::new(9), "from lsn");
        assert_eq!(Version::new(9).get(), 9, "raw");
    }
}
