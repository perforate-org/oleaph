//! When a shard grows too large: the footprint above which it splits.

use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;

use oleaph_storage::{Footprint, Medium};

use crate::reading::Reading;

/// The largest [`Footprint`] a shard keeps before it splits in two.
///
/// A shard's snapshot is about as large as its footprint, and a new
/// replica, or one that fell behind, receives the whole snapshot, so the
/// ceiling bounds what a replica moves at once, and what it encodes each
/// time it takes a snapshot. Smaller shards also spread load over more
/// Raft groups; each group costs its heartbeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ceiling(NonZeroU64);

impl Ceiling {
    /// 512 MiB, for a CFT shard that keeps its keys in memory. Measured with
    /// three nodes on one machine of four cores, and a graph of 10 million edges
    /// at random, which takes 380 MiB as one shard: as seven of up to
    /// 128 MiB it took twice the memory, most of it for the vertices that
    /// stand for those of other shards; it was read at a half to a twentieth
    /// of the speed, and changed at half. Of 768 MiB, one was as fast as of
    /// 380 MiB, but a member that was away took 25 s to have all of it, and up to
    /// 3.4 GB of memory meanwhile.
    pub const DEFAULT: Self = match NonZeroU64::new(512 << 20) {
        Some(bytes) => Self(bytes),
        None => Self(NonZeroU64::MIN),
    };

    /// 8 GiB, for a CFT shard that keeps its keys in pages. Its snapshot
    /// is a checkpoint of them, cut into chunks a new replica fetches,
    /// and it splits by forking its pages, so nothing it does at once
    /// grows with it but the chunks it sends. Measured with 512-byte
    /// values on four cores: 8 GiB fills in 251 s, takes 9.3 GiB on disk,
    /// splits in 10 ms, and cuts into chunks in 24 s; a shard of 16 GiB,
    /// larger than that machine's 15 GiB of memory, applied its writes
    /// five times slower.
    pub const PAGED: Self = match NonZeroU64::new(8 << 30) {
        Some(bytes) => Self(bytes),
        None => Self(NonZeroU64::MIN),
    };

    /// 4 GiB, for a BFT shard. A checkpoint of it names the files its keys
    /// are in, and it splits by naming them on both sides, so what stops a
    /// member then grows little with it. To split spreads no load while the
    /// committee stays the same: measured with four members that share four
    /// cores, and 1.3 GB of 1000-byte values, one shard took 2,459 writes a
    /// second, and four of a quarter each 1,041. What bounds it is how soon a
    /// member that held nothing has all of it: of a shard of 4 GiB after 54 s
    /// with no writes meanwhile, and after 123 s with 160 a second, in up to
    /// 1.3 GiB of memory. That shard split in 50 ms. None larger was measured.
    pub const BFT: Self = match NonZeroU64::new(4 << 30) {
        Some(bytes) => Self(bytes),
        None => Self(NonZeroU64::MIN),
    };

    /// 128 MiB, for the graph of a BFT shard alone. Each checkpoint
    /// copies and hashes all of its pages, wherever they are, while the member
    /// stands still: measured on four cores, for 65 ms with 127 MiB of pages, and
    /// for 530 ms with 957 MiB.
    pub const GRAPH: Self = match NonZeroU64::new(128 << 20) {
        Some(bytes) => Self(bytes),
        None => Self(NonZeroU64::MIN),
    };

    /// A ceiling of `bytes`.
    #[must_use]
    pub const fn new(bytes: NonZeroU64) -> Self {
        Self(bytes)
    }

    /// The bytes.
    #[must_use]
    pub const fn bytes(self) -> NonZeroU64 {
        self.0
    }

    /// The ceiling for a shard whose split waits for something that is worth
    /// a while, as a member that is away: a quarter above this one, so that a
    /// shard does not grow without bound for what never comes.
    #[must_use]
    pub const fn waiting(self) -> Self {
        Self(self.0.saturating_add(self.0.get() >> 2))
    }

    /// Where a shard whose state is `reading` should split: where what it
    /// holds, its keys and its graph, halves when its footprint is above the
    /// ceiling, otherwise `None`. Also `None` when the shard is a single key
    /// or a single partition, which no split can cut.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn split_point<M: Medium>(
        self,
        reading: Reading<'_, M>,
    ) -> Result<Option<Vec<u8>>, M::Error> {
        if reading.footprint()? > Footprint::new(self.0.get()) {
            reading.middle()
        } else {
            Ok(None)
        }
    }

    /// Where a shard whose state is `reading` should split for its graph:
    /// where that halves when it alone takes more than the ceiling, otherwise
    /// `None`. Also `None` when the graph is a single partition.
    #[must_use]
    pub fn graph_split_point<M>(self, reading: Reading<'_, M>) -> Option<Vec<u8>> {
        let is_above = reading.graph_footprint() > Footprint::new(self.0.get());
        is_above.then(|| reading.graph_middle()).flatten()
    }
}

impl Default for Ceiling {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A ceiling as one word: a count and its unit, `B`, `KiB`, `MiB` or
/// `GiB`, as `64MiB`.
impl FromStr for Ceiling {
    type Err = BadCeiling;

    fn from_str(word: &str) -> Result<Self, Self::Err> {
        let digits = word
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(word.len());
        let (count, unit) = word.split_at(digits);
        let shift = match unit {
            "B" => 0,
            "KiB" => 10,
            "MiB" => 20,
            "GiB" => 30,
            _ => return Err(BadCeiling::Unit),
        };
        let count: u64 = count.parse().map_err(|_| BadCeiling::Count)?;
        let bytes = count.checked_mul(1 << shift).ok_or(BadCeiling::Count)?;
        NonZeroU64::new(bytes).map(Self).ok_or(BadCeiling::Count)
    }
}

/// Why a word is no [`Ceiling`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadCeiling {
    /// The count is none, not a number, or too large.
    #[error("a ceiling counts at least one byte, and at most what a u64 counts")]
    Count,
    /// The unit is none of `B`, `KiB`, `MiB` and `GiB`.
    #[error("a ceiling's unit is B, KiB, MiB or GiB")]
    Unit,
}

/// The bytes, as `67108864 B`.
impl fmt::Display for Ceiling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} B", self.0)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Sure as _;
    use std::num::NonZeroU64;

    use oleaph_graph::{Change, Vgp};
    use oleaph_storage::group::beside;
    use oleaph_storage::{Command, Version, WriteBatch};

    use super::{BadCeiling, Ceiling};
    use crate::reading::Reading;
    use crate::state::ShardState;

    fn ceiling(bytes: u64) -> Ceiling {
        Ceiling::new(NonZeroU64::new(bytes).unwrap())
    }

    fn state(keys: &[&str]) -> ShardState {
        let mut state = ShardState::default();
        for (step, key) in (1..).zip(keys) {
            let batch = WriteBatch::new().put(*key, "value");
            let _outcome = state.apply(Version::new(step), Command::Kv(batch)).sure();
        }
        state
    }

    #[test]
    fn a_split_that_waits_does_so_for_a_quarter_more() {
        assert_eq!(ceiling(1000).waiting(), ceiling(1250));
        assert_eq!(ceiling(u64::MAX).waiting(), ceiling(u64::MAX));
    }

    #[test]
    fn a_shard_splits_only_above_the_ceiling() {
        let four = state(&["a", "b", "c", "d"]);
        let four = Reading::from(&four);
        let footprint = four.footprint().sure().bytes();
        assert_eq!(ceiling(footprint).split_point(four).sure(), None, "at it");
        assert_eq!(
            ceiling(footprint - 1).split_point(four).sure(),
            Some(b"c".to_vec()),
            "just above it"
        );
        let one = state(&["a"]);
        let one = Reading::from(&one);
        assert_eq!(ceiling(1).split_point(one).sure(), None, "one key");
        assert_eq!(Ceiling::default(), Ceiling::DEFAULT, "default");
        assert_eq!(Ceiling::DEFAULT.bytes().get(), 512 << 20, "512 MiB");
        assert_eq!(ceiling(12).to_string(), "12 B", "display");
    }

    #[test]
    fn a_shard_splits_for_its_graph_only_when_that_alone_is_above_the_ceiling() {
        let mut state = state(&["a", "b", "c", "d"]);
        for (step, vgp) in (5..).zip([3, 5, 9, 11]) {
            let vgp = Vgp::new(vgp);
            let labels = Vec::new();
            let added = Command::Graph(Change::AddNode { vgp, labels });
            let _outcome = state.apply(Version::new(step), added).sure();
        }
        let reading = Reading::from(&state);
        let graph = reading.graph_footprint().bytes();
        let all = reading.footprint().sure().bytes();
        assert!(graph < all, "the keys take some of it");
        assert_eq!(ceiling(graph).graph_split_point(reading), None, "at it");
        let middle = beside(Vgp::new(9)).to_vec();
        let above = ceiling(graph - 1).graph_split_point(reading);
        assert_eq!(above, Some(middle), "just above it");
        assert_eq!(Ceiling::GRAPH.bytes().get(), 128 << 20, "128 MiB");
    }

    #[test]
    fn a_ceiling_reads_as_a_count_and_a_unit() {
        for (word, bytes) in [
            ("1B", 1),
            ("3KiB", 3 << 10),
            ("64MiB", 64 << 20),
            ("2GiB", 2 << 30),
        ] {
            assert_eq!(word.parse(), Ok(ceiling(bytes)), "{word}");
        }
        assert_eq!("4GiB".parse(), Ok(Ceiling::BFT), "the BFT default");
        for (word, error) in [
            ("0MiB", BadCeiling::Count),
            ("MiB", BadCeiling::Count),
            ("17179869184GiB", BadCeiling::Count),
            ("64", BadCeiling::Unit),
            ("64mib", BadCeiling::Unit),
            ("64 MiB", BadCeiling::Unit),
            ("-1MiB", BadCeiling::Unit),
        ] {
            assert_eq!(word.parse::<Ceiling>(), Err(error), "{word}");
        }
    }
}
