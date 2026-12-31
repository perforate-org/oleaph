//! How much of a key's history a reader needs.

use crate::state::Version;

/// How far back a reader of [`Keys`](crate::state::Keys) needs the versions of a
/// key.
///
/// A medium may give it no more than that: one on disk then reads the
/// newest value of a key alone, however much of its history it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Depth {
    newest: Version,
    back_to: Version,
}

impl Depth {
    /// Every version there is, none newer than `newest`, the state's.
    #[must_use]
    pub const fn whole(newest: Version) -> Self {
        Self::back_to(Version::ZERO, newest)
    }

    /// The versions a read at `at` or later sees, none newer than `newest`,
    /// the state's.
    #[must_use]
    pub const fn back_to(at: Version, newest: Version) -> Self {
        Self {
            newest,
            back_to: at,
        }
    }

    /// The version a read at `newest`, the state's, sees.
    #[must_use]
    pub const fn last(newest: Version) -> Self {
        Self::back_to(newest, newest)
    }

    /// The state's version: a medium keeps no newer one.
    #[must_use]
    pub const fn newest(self) -> Version {
        self.newest
    }

    /// Whether a key's last version, `last`, is all the reader needs of it.
    #[must_use]
    pub fn needs_only(self, last: Version) -> bool {
        last <= self.back_to
    }
}

#[cfg(test)]
mod tests {
    use super::Depth;
    use crate::state::Version;

    #[test]
    fn older_versions_are_needed_only_where_the_last_is_too_new() {
        let [read, wrote, newest] = [3, 5, 9].map(Version::new);
        assert!(
            Depth::last(newest).needs_only(wrote),
            "the last one is the one now"
        );
        assert!(
            Depth::back_to(wrote, newest).needs_only(wrote),
            "it was there by then"
        );
        assert!(
            !Depth::back_to(read, newest).needs_only(wrote),
            "it came after"
        );
        assert!(!Depth::whole(newest).needs_only(wrote), "all are asked for");
    }
}
