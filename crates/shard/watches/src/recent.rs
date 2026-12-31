//! What a shard changed lately, for a watch of what was read a moment ago.

use std::collections::VecDeque;
use std::ops::RangeInclusive;

use oleaph_graph::Spot;
use oleaph_storage::Version;

use crate::reads::Reads;
use crate::stretch::{Place as _, Stretch};

/// How many changes are kept at most.
const MOST: usize = 65_536;

/// About how many bytes they take at most.
const MOST_BYTES: usize = 8_388_608;

/// Where one change shows.
#[derive(Debug)]
pub(crate) enum Touch {
    Key(Box<[u8]>),
    Keys(Stretch<Box<[u8]>>),
    Spots(Stretch<Spot>),
}

impl Touch {
    /// Whether it may change what was read.
    fn changes(&self, reads: &Reads) -> bool {
        match self {
            Self::Key(key) => reads.looked_keys().looks_at(key),
            Self::Keys(keys) => reads.looked_keys().meets(keys),
            Self::Spots(spots) => reads.looked_spots().meets(spots),
        }
    }

    fn size(&self) -> usize {
        size_of::<(Versions, Self)>().saturating_add(match self {
            Self::Key(key) => key.size(),
            Self::Keys(keys) => keys.size(),
            Self::Spots(_) => 0,
        })
    }
}

/// The versions that one change is of: any one of them, when it is not known
/// which.
pub(crate) type Versions = RangeInclusive<Version>;

/// The last changes, the oldest first.
#[derive(Debug, Default)]
pub(crate) struct Recent {
    changes: VecDeque<(Versions, Touch)>,
    size: usize,
    /// The first version of which all are kept; `None` while nothing applied
    /// since they are.
    from: Option<Version>,
}

impl Recent {
    /// Begins `versions`, the newest.
    pub(crate) fn begin(&mut self, versions: &Versions) {
        let _from = self.from.get_or_insert_with(|| *versions.start());
    }

    /// Keeps that `touch` is of `versions`, the newest.
    pub(crate) fn push(&mut self, versions: Versions, touch: Touch) {
        self.size = self.size.saturating_add(touch.size());
        self.changes.push_back((versions, touch));
        if self.changes.len() > MOST || self.size > MOST_BYTES {
            self.forget();
        }
    }

    /// Forgets the oldest, and all else of its versions.
    fn forget(&mut self) {
        let Some((oldest, _)) = self.changes.front() else {
            return;
        };
        let oldest = *oldest.end();
        let is_oldest = |(versions, _): &&(Versions, Touch)| *versions.end() <= oldest;
        // They are few, and the first: a search among all would take longer.
        let count = self.changes.iter().take_while(is_oldest).count();
        for (_, touch) in self.changes.drain(..count) {
            self.size = self.size.saturating_sub(touch.size());
        }
        self.from = Some(after(oldest));
    }

    /// Whether every version past `at`, up to `newest`, is kept.
    pub(crate) fn has_past(&self, at: Version, newest: Version) -> bool {
        at >= newest || self.from.is_some_and(|from| from <= after(at))
    }

    /// Whether some change of a version that was not seen, as `sees` tells,
    /// may change what was read. All versions up to `at` were seen.
    pub(crate) fn changed(
        &self,
        reads: &Reads,
        at: Version,
        sees: impl Fn(Version) -> bool,
    ) -> bool {
        let past = self
            .changes
            .partition_point(|(versions, _)| *versions.end() <= at);
        let past = self.changes.range(past..);
        let is_seen = |versions: &Versions| {
            let (first, last) = (versions.start().get(), versions.end().get());
            (first..=last)
                .map(Version::new)
                .all(|version| version <= at || sees(version))
        };
        { past }.any(|(versions, touch)| touch.changes(reads) && !is_seen(versions))
    }
}

/// The version after `version`.
const fn after(version: Version) -> Version {
    Version::new(version.get().saturating_add(1))
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Version;

    use super::{MOST, MOST_BYTES, Recent, Touch};

    /// The changes of `count` versions, each of a key of `length` bytes, and
    /// whether the first of them is kept.
    fn is_first_kept(count: usize, length: usize) -> bool {
        let mut recent = Recent::default();
        let versions = (1..).map(Version::new).take(count);
        let newest = versions.clone().last().unwrap();
        for version in versions {
            recent.begin(&(version..=version));
            recent.push(version..=version, Touch::Key(vec![0; length].into()));
        }
        recent.has_past(Version::ZERO, newest)
    }

    #[test]
    fn as_many_changes_are_kept_as_there_is_room_for() {
        assert!(is_first_kept(MOST, 1));
        assert!(!is_first_kept(MOST + 1, 1), "too many");
        let eighth = MOST_BYTES.div_euclid(8);
        assert!(is_first_kept(7, eighth));
        assert!(!is_first_kept(9, eighth), "too long");
        let most = MOST_BYTES - Touch::Key([].into()).size();
        assert!(is_first_kept(1, most));
        assert!(!is_first_kept(1, most + 1), "a byte too long");
    }

    #[test]
    fn what_is_forgotten_takes_no_room() {
        let mut recent = Recent::default();
        for version in (1..).map(Version::new).take(MOST + 9) {
            recent.push(version..=version, Touch::Key([1].into()));
        }
        assert_eq!(recent.changes.len(), MOST);
        let sizes = recent.changes.iter().map(|(_, touch)| touch.size());
        assert_eq!(recent.size, sizes.sum::<usize>());
    }
}
