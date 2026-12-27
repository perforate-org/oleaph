//! How long the writes to a shard take to settle, and from when on one takes
//! so much longer that the client hands it to one more member.
//!
//! A member that stops takes the writes it holds with it, and its connection
//! says so only a second later. By then every write under way waits, as one
//! in four goes to that member. So a write that takes much longer than most
//! goes to another member too, as Dean and Barroso hedge requests in "The
//! Tail at Scale" (CACM 2013): the ingress has one id, and applies once
//! whoever hands it in. Much longer is what TCP takes for a loss (RFC 6298):
//! the mean, and four times the mean deviation from it. Where the whole
//! committee slows down, so does that, and the [`Budget`](super::Budget)
//! bounds what is handed on meanwhile.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_shard::ShardId;
use parking_lot::Mutex;

/// The least that is much longer: less may be a pause of any member.
const LEAST: Duration = Duration::from_millis(100);

/// The most: by then a connection tells itself that its member stopped.
const MOST: Duration = Duration::from_secs(1);

/// How long the writes to each shard took lately.
#[derive(Debug, Default)]
pub(crate) struct Usual {
    shards: Mutex<BTreeMap<ShardId, Took>>,
}

/// How long writes took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Took {
    mean: Duration,
    /// The mean deviation from it.
    spread: Duration,
}

impl Usual {
    /// Notes that a write to `shard` took so long to settle.
    pub(crate) fn note(&self, shard: ShardId, took: Duration) {
        let mut shards = self.shards.lock();
        let usual = shards
            .get(&shard)
            .map_or_else(|| Took::first(took), |before| before.then(took));
        let _before = shards.insert(shard, usual);
    }

    /// How long a write to `shard` takes before another member is handed it
    /// too: `None` before any settled.
    pub(crate) fn overdue(&self, shard: ShardId) -> Option<Duration> {
        let Took { mean, spread } = *self.shards.lock().get(&shard)?;
        Some(
            mean.saturating_add(spread.saturating_mul(4))
                .clamp(LEAST, MOST),
        )
    }
}

impl Took {
    /// One that `took` so long: it says nothing of how others deviate, and
    /// counts half of itself for that.
    fn first(took: Duration) -> Self {
        Self {
            mean: took,
            spread: share(took, 2),
        }
    }

    /// These and one more that `took` so long: it counts for an eighth of the
    /// mean, and for a quarter of the deviation.
    fn then(self, took: Duration) -> Self {
        let off = took.abs_diff(self.mean);
        Self {
            mean: share(self.mean.saturating_mul(7).saturating_add(took), 8),
            spread: share(self.spread.saturating_mul(3).saturating_add(off), 4),
        }
    }
}

/// One of `parts` equal parts of `length`.
fn share(length: Duration, parts: u32) -> Duration {
    length.checked_div(parts).unwrap_or(length)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_shard::ShardId;

    use super::Usual;

    #[test]
    fn a_write_is_overdue_by_the_mean_and_four_deviations() {
        let usual = Usual::default();
        let [one, two] = [1, 2].map(ShardId::new);
        let millis = Duration::from_millis;
        assert_eq!(usual.overdue(one), None, "none settled yet");
        usual.note(one, millis(80));
        assert_eq!(usual.overdue(one), Some(millis(80 + 4 * 40)));
        usual.note(one, millis(160));
        // The mean is 90, and the deviation (3 * 40 + 80) / 4.
        assert_eq!(usual.overdue(one), Some(millis(90 + 4 * 50)));
        assert_eq!(usual.overdue(two), None, "each shard its own");
        usual.note(two, millis(1));
        assert_eq!(usual.overdue(two), Some(millis(100)), "the least");
        usual.note(two, millis(9_000));
        assert_eq!(usual.overdue(two), Some(millis(1_000)), "the most");
    }
}
