//! When a cluster of more nodes than hold each shard moves replicas.

use std::num::NonZeroU64;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{UsageError, mib, read};

/// How long a node may be silent, how much of its disk stays free, and how
/// much of its memory its keys may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Upkeep {
    lost_after: Duration,
    reserve: Reserve,
    memory: Option<NonZeroU64>,
}

impl Upkeep {
    /// Half an hour, longer than a restart or a repair of the network, as
    /// `TiKV`'s placement driver waits, and [`Reserve::DEFAULT`].
    pub const DEFAULT: Self = Self {
        lost_after: Duration::from_secs(1_800),
        reserve: Reserve::DEFAULT,
        memory: None,
    };

    /// Notes the `value` of `option`, `--lost-after`, `--keep-free` or
    /// `--memory`.
    pub(super) fn note(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--lost-after" => {
                self.lost_after = read("--lost-after", &value("--lost-after")?, seconds)?;
            }
            "--keep-free" => {
                self.reserve = read("--keep-free", &value("--keep-free")?, Reserve::percent)?;
            }
            "--memory" => self.memory = Some(read("--memory", &value("--memory")?, mib)?),
            other => return Err(UsageError::Option(other.to_owned())),
        }
        Ok(())
    }

    /// How long a node is silent before others take its replicas.
    #[must_use]
    pub const fn lost_after(self) -> Duration {
        self.lost_after
    }

    /// How much of this node's disk stays free.
    #[must_use]
    pub const fn reserve(self) -> Reserve {
        self.reserve
    }

    /// How many bytes of memory the keys and graphs of its shards may take
    /// together, if it is told.
    #[must_use]
    pub const fn memory(self) -> Option<NonZeroU64> {
        self.memory
    }
}

/// A number of seconds.
fn seconds(text: &str) -> Option<Duration> {
    text.parse().ok().map(Duration::from_secs)
}

/// How much of its disk, in percent, a node keeps free: it takes in no
/// replica that would leave it less.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Reserve(u8);

impl Reserve {
    /// A fifth: room to grow in, and to write snapshots.
    pub const DEFAULT: Self = Self(20);

    /// As many percent as `text` says, fewer than all.
    fn percent(text: &str) -> Option<Self> {
        let percent = text.parse().ok()?;
        (percent < 100).then_some(Self(percent))
    }

    /// How much of `total` that is, of hundredths rounded up.
    #[must_use]
    pub fn of(self, total: u64) -> u64 {
        total.div_ceil(100).saturating_mul(self.0.into())
    }
}

impl Default for Reserve {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::Reserve;

    //= docs/cluster.md#where-replicas-are
    //# No replica moves to a node whose disk is more than 80 % full
    #[test]
    fn a_reserve_is_a_part_of_the_disk() {
        assert_eq!(Reserve::percent("99").map(|kept| kept.of(1_000)), Some(990));
        assert_eq!(Reserve::percent("0").map(|kept| kept.of(1_000)), Some(0));
        assert_eq!(Reserve::percent("100"), None);
        assert_eq!(Reserve::default().of(1_000), 200);
        assert_eq!(Reserve::DEFAULT.of(901), 200, "rounded up");
    }
}
