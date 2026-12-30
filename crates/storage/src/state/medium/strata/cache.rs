//! Keys that pages hold as they are, in memory too: those read of late.

use std::borrow::Cow;
use std::ops::Bound;
use std::sync::Arc;

use parking_lot::Mutex;

use super::touches::{Seen, Touches};
use crate::state::Version;
use crate::state::Versions;
use crate::state::medium::{Depth, History, Keys as _, Memory, Sure as _};

/// What memory reads with: it keeps no version newer than the state's,
/// and reads every one it keeps whatever the newest.
const IN_MEMORY: Depth = Depth::whole(Version::ZERO);

/// The most keys that wait to come into the cache; more are left out until
/// they are read again.
const WAITING: usize = 1 << 14;

/// Copies in memory of keys that pages hold as they are, and what was
/// read of late, by which keys come and go.
///
/// A key that a point read finds in pages comes into the cache when it was
/// read shortly before too: a scan, or a key read once, pushes nothing
/// out. A clone shares the keys as they are, and what is read of it counts
/// for both.
#[derive(Debug, Clone, Default)]
pub(super) struct Cache {
    keys: Memory,
    touches: Touches,
    waiting: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Cache {
    /// Notes a point read of `key`, wherever it lies.
    pub(super) fn touch(&self, key: &[u8]) -> Seen {
        self.touches.touch(key)
    }

    /// Whether `key` was read of late.
    pub(super) fn is_warm(&self, key: &[u8]) -> bool {
        self.touches.seen(key) == Seen::Again
    }

    /// The versions of `key`, if they are here.
    pub(super) fn get(&self, key: &[u8]) -> Option<History<'_>> {
        self.keys.versions(key, IN_MEMORY).sure()
    }

    /// Has `key` wait to come here, unless too many do or another reader
    /// is just adding one.
    pub(super) fn want(&self, key: &[u8]) {
        if let Some(mut waiting) = self.waiting.try_lock()
            && waiting.len() < WAITING
        {
            waiting.push(key.to_vec());
        }
    }

    /// At most `most` of the keys that wait, which no longer do.
    pub(super) fn wanted(&self, most: usize) -> Vec<Vec<u8>> {
        let mut waiting = self.waiting.lock();
        let most = most.min(waiting.len());
        let rest = waiting.split_off(most);
        std::mem::replace(&mut *waiting, rest)
    }

    /// Keeps `versions` of `key`, as the pages hold them.
    pub(super) fn keep(&mut self, key: &[u8], versions: Versions) {
        self.keys.keep(key, versions);
    }

    /// Takes `key` out: it changes, or leaves.
    pub(super) fn take(&mut self, key: &[u8]) -> Option<Versions> {
        self.keys.take(key)
    }

    /// The first `most` keys here between two bounds.
    pub(super) fn first(
        &self,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        most: usize,
    ) -> Vec<Vec<u8>> {
        self.keys
            .range(start, end, IN_MEMORY)
            .take(most)
            .map(|record| Cow::into_owned(record.sure().0))
            .collect()
    }

    /// Forgets what was read before the last turn; `keys` are about how
    /// many the shard reads from memory.
    pub(super) fn turn(&mut self, keys: usize) {
        self.touches.turn(keys);
    }

    pub(super) fn bytes(&self) -> u64 {
        self.keys.bytes()
    }

    pub(super) const fn len(&self) -> usize {
        self.keys.len()
    }

    /// The keys at or after `at`, taken out, with nothing said of when they
    /// were read.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        Self {
            keys: self.keys.part_off(at),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound::Unbounded;

    use super::{Cache, Memory, Version, Versions, WAITING};

    #[test]
    fn copies_are_split_with_their_keys() {
        let mut low = Cache::default();
        let mut memory = Memory::default();
        for key in [b"b", b"n"] {
            let mut versions = Versions::default();
            versions.write(Version::new(1), Some([1].into()));
            low.keep(key, versions.clone());
            memory.keep(key, versions);
        }
        assert_eq!(low.bytes(), memory.bytes(), "as many bytes as in memory");
        let high = low.split_off(b"m");
        let keys = |cache: &Cache| cache.first((Unbounded, Unbounded), 9);
        assert_eq!(keys(&low), [b"b"]);
        assert_eq!(keys(&high), [b"n"]);
    }

    #[test]
    fn only_so_many_keys_wait() {
        let cache = Cache::default();
        for key in 0..=WAITING {
            cache.want(&key.to_be_bytes());
        }
        assert_eq!(cache.wanted(1).len(), 1, "as many as asked for");
        let rest = cache.wanted(usize::MAX).len();
        assert_eq!(rest.checked_add(1), Some(WAITING), "the rest");
    }
}
