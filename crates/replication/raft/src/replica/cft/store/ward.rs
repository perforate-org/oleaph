//! The replicas of a store that do not run as they should: those whose disk
//! failed, which it opens again in a while, and those whose disk lost a part
//! of them, until they hold it again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::time::Duration;

use oleaph_shard::ShardId;
use openraft_rt::Instant;

/// How long a replica that failed waits until the store opens it again. Each
/// time it fails again soon it waits twice as long, but no longer than
/// [`LONGEST`].
const SHORTEST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(30);

/// What became of a replica that its node's operator should know of.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Notice {
    /// The disk lost a part of the replica, or its state was not the one the
    /// others came to: it takes what it lacks from them.
    Lost {
        /// Its shard.
        shard: ShardId,
        /// What was lost or wrong, as far as it is known.
        what: String,
    },
    /// It holds all that its shard does again.
    Mended {
        /// Its shard.
        shard: ShardId,
    },
}

impl fmt::Display for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lost { shard, what } => write!(
                f,
                "the replica of {shard} here takes what it lacks from the other nodes: {what}"
            ),
            Self::Mended { shard } => {
                write!(f, "the replica of {shard} here holds all of it again")
            }
        }
    }
}

/// Where a replica that failed stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// It does not run.
    Down,
    /// The store opens it.
    Opening,
    /// It runs since.
    Up,
}

/// A replica that failed.
#[derive(Debug)]
struct Case<I> {
    state: State,
    /// Since when it is down, or up.
    since: I,
    /// How long it is down before it is opened again, and how long it has
    /// to run before it counts as mended.
    wait: Duration,
    /// Why it failed last.
    why: String,
}

impl<I: Instant> Case<I> {
    /// Whether it was as it is for as long as it has to by `now`.
    fn waited(&self, now: I) -> bool {
        now.saturating_duration_since(self.since) >= self.wait
    }
}

/// Whether the store still opens replicas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Course {
    Open,
    Closed,
}

/// The replicas of one store that do not run as they should, and what to tell
/// of them. `I` is a moment of the runtime's clock.
#[derive(Debug)]
pub(super) struct Ward<I> {
    failed: BTreeMap<ShardId, Case<I>>,
    /// Those whose disk lost a part of them.
    healing: BTreeSet<ShardId>,
    untold: VecDeque<Notice>,
    course: Course,
}

impl<I> Default for Ward<I> {
    fn default() -> Self {
        Self {
            failed: BTreeMap::new(),
            healing: BTreeSet::new(),
            untold: VecDeque::new(),
            course: Course::Open,
        }
    }
}

impl<I: Instant> Ward<I> {
    /// Why the replica of `shard` cannot be had now, if it cannot.
    pub(super) fn refuses(&self, shard: ShardId) -> Option<String> {
        if self.course == Course::Closed {
            return Some("the store is closed".to_owned());
        }
        let case = self.failed.get(&shard)?;
        (case.state != State::Up).then(|| case.why.clone())
    }

    /// Whether the store may open the replica of `shard` at `now`: it did not
    /// fail, or long enough ago.
    pub(super) fn admits(&self, shard: ShardId, now: I) -> bool {
        self.course == Course::Open
            && self.failed.get(&shard).is_none_or(|case| match case.state {
                State::Down => case.waited(now),
                State::Opening => false,
                State::Up => true,
            })
    }

    /// The replicas that are down, and why.
    pub(super) fn down(&self) -> impl Iterator<Item = (ShardId, &str)> {
        let failed = self.failed.iter();
        failed
            .filter(|(_, case)| case.state != State::Up)
            .map(|(shard, case)| (*shard, case.why.as_str()))
    }

    /// Has the store open the replica of `shard`, which failed, at `now`, if
    /// it may ([`Ward::admits`]): nobody else opens it then.
    pub(super) fn opens(&mut self, shard: ShardId, now: I) -> bool {
        let due = self.admits(shard, now);
        if let Some(case) = self.failed.get_mut(&shard).filter(|_| due) {
            case.state = State::Opening;
        }
        due
    }

    /// Notes that the replica of `shard` runs from `now` on, whose disk had
    /// lost what `lost` tells, if something.
    pub(super) fn runs(&mut self, shard: ShardId, lost: Option<&str>, now: I) {
        if let Some(case) = self.failed.get_mut(&shard) {
            case.state = State::Up;
            case.since = now;
        }
        if let Some(what) = lost
            && self.healing.insert(shard)
        {
            let what = what.to_owned();
            self.untold.push_back(Notice::Lost { shard, what });
        }
    }

    /// Notes that the replica of `shard` failed at `now`, as `why` tells.
    pub(super) fn fails(&mut self, shard: ShardId, why: String, now: I) {
        let before = self.failed.remove(&shard);
        let wait = before.map_or(SHORTEST, |case| case.wait.saturating_mul(2).min(LONGEST));
        let case = Case {
            state: State::Down,
            since: now,
            wait,
            why,
        };
        let _none = self.failed.insert(shard, case);
    }

    /// The replicas that may be mended at `now`, once they hold all of their
    /// shard: those whose disk lost a part of them, and those that have run
    /// for a while since they failed.
    pub(super) fn recovering(&self, now: I) -> BTreeSet<ShardId> {
        let ran = |case: &Case<I>| case.state == State::Up && case.waited(now);
        let failed = self.failed.iter();
        failed
            .filter(|(_, case)| ran(case))
            .map(|(shard, _)| *shard)
            .chain(self.healing.iter().copied())
            .filter(|shard| self.failed.get(shard).is_none_or(ran))
            .collect()
    }

    /// Notes that the replica of `shard` holds all that its shard does.
    pub(super) fn mended(&mut self, shard: ShardId) {
        if self.healing.contains(&shard) {
            self.untold.push_back(Notice::Mended { shard });
        }
        self.forget(shard);
    }

    /// Forgets the replica of `shard`, which the store holds no more.
    pub(super) fn forget(&mut self, shard: ShardId) {
        let _case = self.failed.remove(&shard);
        let _healing = self.healing.remove(&shard);
    }

    /// Opens none from now on.
    pub(super) const fn close(&mut self) {
        self.course = Course::Closed;
    }

    /// The next notice that nobody was told yet.
    pub(super) fn tell(&mut self) -> Option<Notice> {
        self.untold.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_shard::ShardId;
    use openraft_rt::AsyncRuntime as _;
    use openraft_rt_sim::{SimInstant, SimRuntime};

    use super::{LONGEST, Notice, SHORTEST, Ward};

    const SHARD: ShardId = ShardId::new(3);

    /// A moment.
    fn moment() -> SimInstant {
        SimRuntime::with_seed(1).block_on(async { SimInstant::try_now().unwrap() })
    }

    fn told(ward: &mut Ward<SimInstant>) -> Vec<Notice> {
        std::iter::from_fn(|| ward.tell()).collect()
    }

    //= docs/cluster.md#when-a-node-or-a-disk-fails
    //# The node tries them again after a second, then less and less often, up to
    //# every 30 seconds.
    #[test]
    fn a_replica_that_fails_again_and_again_is_opened_less_and_less_often() {
        let mut ward = Ward::default();
        let mut now = moment();
        assert!(ward.admits(SHARD, now), "nothing is known of it");
        let mut waits = Vec::new();
        for _ in 0..7 {
            ward.fails(SHARD, "full".to_owned(), now);
            assert_eq!(ward.refuses(SHARD).as_deref(), Some("full"));
            let mut wait = Duration::ZERO;
            while !ward.admits(SHARD, now + wait) {
                wait += SHORTEST;
            }
            waits.push(wait.as_secs());
            now += wait;
            assert!(ward.opens(SHARD, now) && !ward.opens(SHARD, now), "once");
            assert!(!ward.admits(SHARD, now + LONGEST), "it is being opened");
            assert!(ward.refuses(SHARD).is_some());
            ward.runs(SHARD, None, now);
            assert!(ward.admits(SHARD, now) && ward.refuses(SHARD).is_none());
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn a_replica_counts_as_mended_only_after_it_ran_for_a_while() {
        let mut ward = Ward::default();
        let now = moment();
        ward.fails(SHARD, "full".to_owned(), now);
        assert_eq!(ward.down().collect::<Vec<_>>(), [(SHARD, "full")]);
        ward.runs(SHARD, Some("the end"), now);
        assert_eq!(ward.down().count(), 0);
        assert!(ward.recovering(now).is_empty(), "it may fail again at once");
        let later = now + SHORTEST;
        assert_eq!(ward.recovering(later), [SHARD].into());
        ward.mended(SHARD);
        assert!(ward.recovering(later).is_empty());
        let lost = Notice::Lost {
            shard: SHARD,
            what: "the end".to_owned(),
        };
        let mended = Notice::Mended { shard: SHARD };
        assert_eq!(told(&mut ward), [lost, mended]);

        ward.fails(SHARD, "full".to_owned(), now);
        ward.runs(SHARD, None, now);
        ward.mended(SHARD);
        assert_eq!(told(&mut ward), [], "it lacked nothing");
        ward.runs(SHARD, Some("the end"), now);
        assert_eq!(ward.recovering(now), [SHARD].into(), "it did not fail");
        ward.forget(SHARD);
        assert!(ward.recovering(now).is_empty());
    }

    #[test]
    fn a_closed_store_opens_nothing() {
        let mut ward = Ward::default();
        ward.close();
        assert!(!ward.admits(SHARD, moment()));
        assert!(ward.refuses(SHARD).is_some());
    }

    #[test]
    fn a_notice_tells_the_operator_of_which_shard_and_why() {
        let lost = Notice::Lost {
            shard: SHARD,
            what: "the end".to_owned(),
        };
        for (notice, words) in [
            (lost, "takes what it lacks from the other nodes: the end"),
            (Notice::Mended { shard: SHARD }, "holds all of it again"),
        ] {
            let told = notice.to_string();
            assert!(
                told.contains(&SHARD.to_string()) && told.contains(words),
                "{told}"
            );
        }
    }
}
