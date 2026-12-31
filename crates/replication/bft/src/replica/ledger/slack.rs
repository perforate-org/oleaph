//! Where a ledger keeps its keys, and how many of them stay in memory.

use oleaph_storage::Footprint;

/// About how many bytes a key in memory takes beside what
/// [`Footprint`](oleaph_storage::Footprint) counts: its leaf in the tree, a
/// part of the branches above that, and what is left free around both.
const BESIDE_KEY: u64 = 128;

/// Where a [`Ledger`](super::Ledger) keeps its keys.
///
/// Both are kept through a restart alike. What is in files already is read
/// from there with either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum KeysIn {
    /// In memory, all of them.
    #[default]
    Memory,
    /// In files, but for those that changed lately, and read from them as
    /// they are needed.
    Files(Slack),
}

/// How many bytes of keys may change before some are written into files.
///
/// A file is written whole, whatever part of it changed. So the more may
/// wait, the more of each file changed by the time it is written, and the
/// less is written in all: with changes all over the keys, about as many
/// times what changed as all of them take what may wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slack {
    least: u64,
}

impl Slack {
    /// Enough that a small shard stays in memory whole.
    pub const DEFAULT: Self = Self::at_least(32 << 20);

    /// The part of all keys that may wait: one in this many bytes.
    const PART: u64 = 16;

    /// As [`Slack::DEFAULT`], but that it is `least` bytes for a small
    /// shard.
    #[must_use]
    pub const fn at_least(least: u64) -> Self {
        Self { least }
    }

    /// How many bytes may wait of a shard whose keys take `held`.
    pub(super) fn of(self, held: u64) -> u64 {
        self.least.max(held.div_ceil(Self::PART))
    }
}

/// About how many bytes `waiting` keys that are in memory, `changed`, take
/// there, with what the tree has of each. The rest of what a ledger holds,
/// which writing keys into files makes no less, does not count.
pub(super) fn in_memory(changed: Footprint, waiting: usize) -> u64 {
    let waiting = u64::try_from(waiting).unwrap_or(u64::MAX);
    let beside = waiting.saturating_mul(BESIDE_KEY);
    changed.bytes().saturating_add(beside)
}

#[cfg(test)]
mod tests {
    use super::Slack;

    #[test]
    fn a_part_of_a_large_shard_may_wait_and_all_of_a_small_one() {
        let slack = Slack::at_least(100);
        assert_eq!([slack.of(0), slack.of(1_600)], [100, 100]);
        assert_eq!(slack.of(3_200), 200, "a sixteenth");
        assert_eq!(Slack::DEFAULT.of(0), 32 * 1024 * 1024);
    }
}
