//! When a replica compacts its log.

use crate::position::Index;

/// When a replica puts a snapshot in place of the entries it applied.
///
/// Taking an image costs about as much as the state is large, so a
/// replica that takes one after a fixed number of entries spends more of
/// its time on images the larger its state grows. One that waits until
/// its commands since the last image take about as many bytes as that
/// image ([`Compaction::with_state`]) spends a bounded share of its work
/// on them, however large its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compaction {
    /// The fewest entries applied past the last snapshot.
    entries: u64,
    /// The bytes of commands that do for as many entries, however few they
    /// are, if any do.
    enough: Option<u64>,
    growth: Growth,
    /// The most bytes the commands applied past it take, however few they
    /// are, if they are bounded.
    limit: Option<u64>,
}

/// What else a [`Compaction`] waits for, past its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Growth {
    /// Nothing.
    Entries,
    /// Commands since the last image that take as many bytes as it did,
    /// or `most` bytes, whichever is fewer.
    State { most: u64 },
}

impl Compaction {
    /// Once `entries` are applied past the last snapshot.
    #[must_use]
    pub const fn every(entries: u64) -> Self {
        Self {
            entries,
            enough: None,
            growth: Growth::Entries,
            limit: None,
        }
    }

    /// Once at least `entries` are applied past the last snapshot, and
    /// their commands take as many bytes as the last image, or `most`
    /// bytes, whichever is fewer: a replica that keeps its log no longer
    /// than `most` bytes past its state.
    #[must_use]
    pub const fn with_state(entries: u64, most: u64) -> Self {
        Self {
            entries,
            enough: None,
            growth: Growth::State { most },
            limit: None,
        }
    }

    /// The same, but commands of `bytes` do for the fewest entries: a few
    /// large ones are worth an image as many small ones are.
    #[must_use]
    pub const fn enough(mut self, bytes: u64) -> Self {
        self.enough = Some(bytes);
        self
    }

    /// The same, but also once the commands applied past the last snapshot
    /// take `bytes`, however few they are. The log since that snapshot is
    /// in memory and on the disk, so a count of entries alone bounds
    /// neither where the commands are large.
    #[must_use]
    pub const fn within(mut self, bytes: u64) -> Self {
        self.limit = Some(bytes);
        self
    }

    /// Never on its own, only when a follower needs one.
    #[must_use]
    pub const fn never() -> Self {
        Self::every(u64::MAX)
    }

    /// Whether to put off the next image while a replica fetches the last,
    /// which took `imaged` bytes: the next would take its place, and the
    /// replica would have to begin again. It is put off until the commands
    /// applied since, which took `logged` bytes, take as many, by when a
    /// replica that is to catch up at all has fetched it, or come to the
    /// limit.
    pub(super) const fn put_off(self, (logged, imaged): (u64, u64)) -> bool {
        match self.limit {
            Some(limit) if logged >= limit => false,
            Some(_) | None => logged < imaged,
        }
    }

    /// Whether `applied` is far enough past `base`, whose image took
    /// `imaged` bytes, where the commands applied since took `logged`.
    pub(super) const fn due(
        self,
        base: Index,
        applied: Index,
        (logged, imaged): (u64, u64),
    ) -> bool {
        if let Some(limit) = self.limit
            && logged >= limit
        {
            return true;
        }
        let few = applied.get().saturating_sub(base.get()) < self.entries;
        let little = match self.enough {
            Some(enough) => logged < enough,
            None => true,
        };
        if few && little {
            return false;
        }
        match self.growth {
            Growth::Entries => true,
            Growth::State { most } => logged >= imaged || logged >= most,
        }
    }
}
