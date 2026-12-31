//! How much is kept.

use crate::{Moment, Place};

/// One mebibyte.
const MIB: u64 = 1 << 20;
/// A day, in milliseconds.
const DAY: u64 = 24 * 60 * 60 * 1000;
/// What an area may log is one of this many of what an app may that shares no
/// shard: many share a node's disk with it.
const SHARERS: u64 = 16;

/// How much a node keeps, and for how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long an entry is kept, in milliseconds.
    keep: u64,
    /// The most bytes on disk for one app.
    app: u64,
    /// The most bytes on disk for all.
    total: u64,
    /// The most bytes one app may have kept in a second, before they are
    /// compressed.
    second: u64,
    /// The bytes a file may have before the next is begun.
    file: u64,
}

impl Default for Limits {
    /// A week, 1 GiB for an app, 10 GiB for all, and 1 MiB a second.
    fn default() -> Self {
        Self {
            keep: 7 * DAY,
            app: 1024 * MIB,
            total: 10 * 1024 * MIB,
            second: MIB,
            file: 32 * MIB,
        }
    }
}

impl Limits {
    /// The same, but at most `bytes` on disk for all apps together.
    #[must_use]
    pub const fn within(self, bytes: u64) -> Self {
        Self {
            total: bytes,
            ..self
        }
    }

    /// Of when the oldest entries are that are kept at `now`.
    pub(crate) const fn since(&self, now: Moment) -> Moment {
        now.before(self.keep)
    }

    /// Whether `bytes` are more than one app may have on disk.
    pub(crate) const fn is_much_of_one(&self, bytes: u64) -> bool {
        bytes > self.app
    }

    /// The same, as they are for all the apps of `place` together if that is an
    /// area, and for each otherwise.
    pub(crate) const fn of(self, place: &Place) -> Self {
        match place {
            Place::Space(_) => self,
            Place::Area { .. } => Self {
                app: self.app.div_ceil(SHARERS),
                second: self.second.div_ceil(SHARERS),
                ..self
            },
        }
    }

    /// Whether `bytes` are more than all apps together may have on disk.
    pub(crate) const fn is_much_of_all(&self, bytes: u64) -> bool {
        bytes > self.total
    }

    /// Whether a file of `bytes` takes in no more.
    pub(crate) const fn is_full(&self, bytes: u64) -> bool {
        bytes >= self.file
    }

    /// The most bytes one app may have kept in a second.
    pub(crate) const fn second(&self) -> u64 {
        self.second
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{DAY, Limits, MIB};
    use crate::{Moment, Place};

    /// Limits that a test comes up against: ten hours, 100 bytes for an app,
    /// 150 for all, 20 in a file.
    pub(crate) const SMALL: Limits = Limits {
        keep: 10 * 60 * 60 * 1000,
        app: 100,
        total: 150,
        second: 1 << 20,
        file: 20,
    };

    #[test]
    fn a_week_is_kept_within_a_gibibyte_for_an_app() {
        let limits = Limits::default();
        let now = Moment::from_millis(8 * DAY);
        assert_eq!(limits.since(now), Moment::from_millis(DAY));
        assert_eq!((DAY, MIB), (86_400_000, 1_048_576));
        assert!(!limits.is_much_of_one(1 << 30) && limits.is_much_of_one((1 << 30) + 1));
        assert!(!limits.is_much_of_all(10 << 30) && limits.is_much_of_all((10 << 30) + 1));
        assert!(!limits.is_full((32 << 20) - 1) && limits.is_full(32 << 20));
        assert_eq!(limits.second(), 1 << 20);
        assert_eq!(limits.of(&Place::Space(7)), limits);
        let limits = limits.within(5);
        assert!(!limits.is_much_of_all(5) && limits.is_much_of_all(6));
    }

    //= docs/shared-shards.md#run-apps
    //# A node keeps up to 64 MiB for all the apps of such a space together, and at
    //# most 64 KiB a second.
    #[test]
    fn a_space_that_shares_a_shard_has_a_part_of_that() {
        let area = Place::Area {
            shard: 1,
            prefix: [7].into(),
        };
        let limits = Limits::default();
        let less = limits.of(&area);
        assert_eq!(less.second(), 64 << 10);
        assert!(!less.is_much_of_one(64 << 20) && less.is_much_of_one((64 << 20) + 1));
    }
}
