//! How a node's archiving goes, for whoever watches the node: when it last
//! sent everything, and how its rounds, checks and trims ended.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use oleaph_metrics::{Exposition, Label, Values};

/// It stands still while rounds fail, and also while one hangs.
const SENT: Values = Values::gauge(
    "oleaph_archive_sent_timestamp_seconds",
    "When the last round that sent everything this node had to send began; 0 before the first.",
);

const ROUNDS: Values = Values::counter(
    "oleaph_archive_rounds_total",
    "Rounds of sending to the archive, by how they ended.",
);

const CHECKS: Values = Values::counter(
    "oleaph_archive_checks_total",
    "Checks that the archive restores, by what they found; an unsound one found moments it does not give back.",
);

const TRIMS: Values = Values::counter(
    "oleaph_archive_trims_total",
    "Removals of what the archive need not keep any more, by how they ended.",
);

/// How a piece of the archiving ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Ended {
    /// A round that sent everything.
    Sent,
    /// A round that did not.
    Unsent,
    /// A check that found the archive to restore.
    Sound,
    /// A check that found it not to.
    Unsound,
    /// A check that could not be made.
    Unchecked,
    /// A trim.
    Trimmed,
    /// A trim that left files that were to go.
    Untrimmed,
}

impl Ended {
    const ALL: [Self; 7] = [
        Self::Sent,
        Self::Unsent,
        Self::Sound,
        Self::Unsound,
        Self::Unchecked,
        Self::Trimmed,
        Self::Untrimmed,
    ];

    /// The family it counts in, and its label there.
    const fn sample(self) -> (Values, &'static str) {
        match self {
            Self::Sent => (ROUNDS, "ok"),
            Self::Unsent => (ROUNDS, "failed"),
            Self::Sound => (CHECKS, "sound"),
            Self::Unsound => (CHECKS, "unsound"),
            Self::Unchecked => (CHECKS, "failed"),
            Self::Trimmed => (TRIMS, "ok"),
            Self::Untrimmed => (TRIMS, "failed"),
        }
    }
}

/// How often each end came since the node started.
#[derive(Debug, Default)]
pub struct Tally {
    ended: BTreeMap<Ended, u64>,
    /// When the last round that sent everything began.
    sent: Option<SystemTime>,
}

impl Tally {
    /// Counts one more that `ended` so.
    pub fn count(&mut self, ended: Ended) {
        let count = self.ended.entry(ended).or_default();
        *count = count.saturating_add(1);
    }

    /// Counts a round that began at `began` and sent everything.
    pub fn sent(&mut self, began: SystemTime) {
        self.sent = Some(began);
        self.count(Ended::Sent);
    }

    /// The tally, as a page in the Prometheus text format. An end that did
    /// not come yet is there too, as zero, so that its first is seen as a
    /// rise.
    #[must_use]
    pub fn page(&self) -> String {
        let mut out = Exposition::default();
        let sent = self.sent.unwrap_or(UNIX_EPOCH);
        let sent = sent.duration_since(UNIX_EPOCH).unwrap_or_default();
        out.value(&SENT, &[], sent.as_secs());
        for ended in Ended::ALL {
            let (family, result) = ended.sample();
            let count = self.ended.get(&ended).copied().unwrap_or_default();
            out.value(&family, &[Label::new("result", &result)], count);
        }
        out.into_text()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{Ended, Tally};

    /// The samples of `tally`'s page.
    fn samples(tally: &Tally) -> Vec<String> {
        let page = tally.page();
        let lines = page.lines().filter(|line| !line.starts_with('#'));
        lines.map(str::to_owned).collect()
    }

    #[test]
    fn every_end_is_counted_apart_and_starts_at_zero() {
        let mut tally = Tally::default();
        assert_eq!(
            samples(&tally),
            [
                "oleaph_archive_sent_timestamp_seconds 0",
                "oleaph_archive_rounds_total{result=\"ok\"} 0",
                "oleaph_archive_rounds_total{result=\"failed\"} 0",
                "oleaph_archive_checks_total{result=\"sound\"} 0",
                "oleaph_archive_checks_total{result=\"unsound\"} 0",
                "oleaph_archive_checks_total{result=\"failed\"} 0",
                "oleaph_archive_trims_total{result=\"ok\"} 0",
                "oleaph_archive_trims_total{result=\"failed\"} 0",
            ]
        );
        tally.sent(UNIX_EPOCH + Duration::from_millis(12_900));
        for (times, ended) in (2..).zip(Ended::ALL) {
            for _ in 0..times {
                tally.count(ended);
            }
        }
        let counts: Vec<String> = samples(&tally)
            .iter()
            .filter_map(|line| line.rsplit(' ').next().map(str::to_owned))
            .collect();
        assert_eq!(counts, ["12", "3", "3", "4", "5", "6", "7", "8"]);
    }
}
