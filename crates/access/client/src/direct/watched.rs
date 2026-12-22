//! Keys a client watches before it writes, as Redis `WATCH` does.

use std::collections::BTreeSet;

use oleaph_shard::ShardId;
use oleaph_storage::{Version, Watch};

use crate::shards::Error;

/// Keys, and the shard and version they were watched at.
///
/// The versions of two shards cannot be compared, so a script that watches
/// them runs only on the shard they were watched on: where another shard
/// holds them by now, they count as changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watched {
    /// The shards the keys were watched on: more than one once keys of
    /// several shards are watched together, which no script can run on.
    shards: BTreeSet<ShardId>,
    watch: Watch,
}

impl Watched {
    /// `keys`, watched at the version `at` of `shard`.
    #[must_use]
    pub fn new(shard: ShardId, at: Version, keys: impl IntoIterator<Item = Vec<u8>>) -> Self {
        Self {
            shards: BTreeSet::from([shard]),
            watch: Watch::new(at, keys),
        }
    }

    /// These keys and `later`, watched after them, together: from the older
    /// of the two versions, so that a write after either is seen.
    #[must_use]
    pub fn and(mut self, later: Self) -> Self {
        let at = self.watch.at().min(later.watch.at());
        let keys = self.watch.keys().iter().chain(later.watch.keys());
        self.watch = Watch::new(at, keys.cloned());
        self.shards.extend(later.shards);
        self
    }

    /// What a script watches to run on `shard`.
    ///
    /// # Errors
    ///
    /// [`Error::Outdated`] when the keys were watched on another shard.
    pub fn on(&self, shard: ShardId) -> Result<Watch, Error> {
        if self.shards.iter().all(|watched| *watched == shard) {
            Ok(self.watch.clone())
        } else {
            Err(Error::Outdated)
        }
    }

    /// The keys.
    pub fn keys(&self) -> impl Iterator<Item = &[u8]> {
        self.watch.keys().iter().map(Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardId;
    use oleaph_storage::{Version, Watch};

    use super::Watched;
    use crate::shards::Error;

    const HERE: ShardId = ShardId::new(1);
    const THERE: ShardId = ShardId::new(2);

    #[test]
    fn keys_watched_together_stand_from_the_older_version() {
        let first = Watched::new(HERE, Version::new(3), [b"a".to_vec()]);
        let later = Watched::new(HERE, Version::new(5), [b"b".to_vec()]);
        let both = first.and(later);
        assert_eq!(both.keys().collect::<Vec<_>>(), [b"a", b"b"], "both keys");
        assert_eq!(
            both.on(HERE),
            Ok(Watch::new(Version::new(3), [b"a".to_vec(), b"b".to_vec()])),
            "the older version"
        );
    }

    #[test]
    fn keys_watched_on_another_shard_do_not_stand() {
        let here = Watched::new(HERE, Version::new(3), [b"a".to_vec()]);
        assert_eq!(here.on(THERE), Err(Error::Outdated), "they moved");
        let mixed = here.and(Watched::new(THERE, Version::new(3), [b"b".to_vec()]));
        assert_eq!(mixed.on(HERE), Err(Error::Outdated), "b was there");
        assert_eq!(mixed.on(THERE), Err(Error::Outdated), "a was here");
    }
}
