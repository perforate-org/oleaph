//! How often those from each network ask for something, and how often they
//! fail to prove who they are.
//!
//! Nobody is kept from anything by it: it is a record of who goes faster than
//! the honest do, from which one can tell whom a limit would stop.
//!
//! Each network has a budget for each [`Act`] that refills with time, as a
//! leaky bucket's does (the generic cell rate algorithm). All that is kept of
//! one is the moment from which it is full again, and nothing at all once
//! that is past. So a full table loses nothing by forgetting those who rest;
//! while none does, a newcomer is not counted. It may be missed then, but
//! nobody is ever said to be faster than it was.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::time::Instant;

use crate::network::Network;

/// The networks whose budgets are kept at once, for each act.
const NETWORKS: usize = 16 << 10;
/// The networks that went beyond theirs which are remembered, for each act.
const REMEMBERED: usize = 256;
/// How long passes at least between two searches of a full table for those
/// who rest: were each newcomer to search it, a crowd of them would cost as
/// much as what is counted.
const SEARCHES: Duration = Duration::from_secs(1);

/// How long after the counting began something is.
type Moment = Duration;

/// What this process counts.
static HERE: LazyLock<Senders> = LazyLock::new(Senders::default);

/// What is counted of a network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Act {
    /// It asked for something.
    Request,
    /// What it showed to prove who it is did not hold: a signature that is
    /// wrong or has expired, or a key or a pass that nobody knows.
    Failure,
}

impl Act {
    /// All there are.
    pub const ALL: [Self; 2] = [Self::Request, Self::Failure];

    /// How often a network may do it.
    #[must_use]
    pub const fn pace(self) -> Pace {
        match self {
            Self::Request => Pace {
                every: Duration::from_millis(10),
                spare: Duration::from_secs(30),
            },
            Self::Failure => Pace {
                every: Duration::from_secs(1),
                spare: Duration::from_secs(60),
            },
        }
    }
}

impl fmt::Display for Act {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Request => "request",
            Self::Failure => "failure",
        })
    }
}

/// How often something may happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// Once in so long, for good.
    every: Duration,
    /// As often at once as it may in so long.
    spare: Duration,
}

impl Pace {
    /// How often it may happen in `long`, for good.
    #[must_use]
    pub fn in_all_of(self, long: Duration) -> u128 {
        let every = self.every.as_nanos();
        long.as_nanos().checked_div(every).unwrap_or_default()
    }

    /// How often it may happen at once, after a rest.
    #[must_use]
    pub fn at_once(self) -> u128 {
        self.in_all_of(self.spare)
    }

    /// When the budget is full again that was to be so at `full`, once
    /// something more takes of it at `now`: `None` if it has too little left.
    fn after(self, full: Moment, now: Moment) -> Option<Moment> {
        let full = full.max(now).saturating_add(self.every);
        (full.saturating_sub(now) <= self.spare).then_some(full)
    }
}

/// How often a network did something beyond its [`Pace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Excess {
    network: Network,
    times: u64,
    first: Duration,
    last: Duration,
}

impl Excess {
    /// Who did.
    #[must_use]
    pub const fn network(&self) -> Network {
        self.network
    }

    /// How many times.
    #[must_use]
    pub const fn times(&self) -> u64 {
        self.times
    }

    /// How long ago it first did.
    #[must_use]
    pub const fn first(&self) -> Duration {
        self.first
    }

    /// How long ago it last did.
    #[must_use]
    pub const fn last(&self) -> Duration {
        self.last
    }
}

/// How often something happened, whoever did it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    all: u64,
    beyond: u64,
}

impl Tally {
    /// How often in all.
    #[must_use]
    pub const fn all(self) -> u64 {
        self.all
    }

    /// How often beyond the pace of who did.
    #[must_use]
    pub const fn beyond(self) -> u64 {
        self.beyond
    }
}

/// How often each network did what.
#[derive(Debug)]
pub struct Senders {
    began: Instant,
    requests: Mutex<Counted>,
    failures: Mutex<Counted>,
}

impl Default for Senders {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            requests: Mutex::default(),
            failures: Mutex::default(),
        }
    }
}

impl Senders {
    /// Those of this process, by whichever door they come.
    #[must_use]
    pub fn here() -> &'static Self {
        &HERE
    }

    const fn counted(&self, act: Act) -> &Mutex<Counted> {
        match act {
            Act::Request => &self.requests,
            Act::Failure => &self.failures,
        }
    }

    /// Counts that someone from `network` did `act` now. This machine has no
    /// pace: what it passes on may come from anyone.
    pub fn count(&self, network: Option<Network>, act: Act) {
        let now = self.began.elapsed();
        self.counted(act).lock().note(network, act.pace(), now);
    }

    /// How often `act` happened since the process began.
    #[must_use]
    pub fn tally(&self, act: Act) -> Tally {
        self.counted(act).lock().tally()
    }

    /// Who did `act` beyond its pace, those that did last before the others.
    #[must_use]
    pub fn beyond(&self, act: Act) -> Vec<Excess> {
        self.counted(act).lock().told(self.began.elapsed())
    }
}

/// How often each network did one thing.
#[derive(Debug, Default)]
struct Counted {
    tally: Tally,
    /// When the budget of each is full again.
    full: BTreeMap<Network, Moment>,
    /// When it was last searched for those that are.
    searched: Option<Moment>,
    beyond: BTreeMap<Network, Beyond>,
}

/// How often a network went beyond its pace, and when.
#[derive(Debug, Clone, Copy)]
struct Beyond {
    times: u64,
    first: Moment,
    last: Moment,
}

impl Counted {
    const fn tally(&self) -> Tally {
        self.tally
    }

    /// Counts that someone did it at `now`, which those from one `network`
    /// may do at `pace`.
    fn note(&mut self, network: Option<Network>, pace: Pace, now: Moment) {
        self.tally.all = self.tally.all.saturating_add(1);
        if let Some(network) = network {
            self.count(network, pace, now);
        }
    }

    /// Takes of the budget of `network`, which refills at `pace`, at `now`.
    fn count(&mut self, network: Network, pace: Pace, now: Moment) {
        let known = self.full.get(&network).copied();
        if known.is_none() && !self.has_room(now) {
            return;
        }
        match pace.after(known.unwrap_or(now), now) {
            Some(full) => drop(self.full.insert(network, full)),
            None => self.exceed(network, now),
        }
    }

    /// Whether there is room for the budget of one more, once those that are
    /// full at `now` are forgotten.
    fn has_room(&mut self, now: Moment) -> bool {
        if self.full.len() < NETWORKS {
            return true;
        }
        let searched = self.searched.map(|then| now.saturating_sub(then));
        if searched.is_some_and(|ago| ago < SEARCHES) {
            return false;
        }
        self.searched = Some(now);
        self.full.retain(|_, full| *full > now);
        self.full.len() < NETWORKS
    }

    /// Remembers that `network` went beyond its budget at `now`, in place of
    /// whoever did so longest ago if there are too many.
    fn exceed(&mut self, network: Network, now: Moment) {
        self.tally.beyond = self.tally.beyond.saturating_add(1);
        if self.beyond.len() >= REMEMBERED && !self.beyond.contains_key(&network) {
            let longest = self.beyond.iter().min_by_key(|(_, beyond)| beyond.last);
            if let Some(gone) = longest.map(|(gone, _)| *gone) {
                let _forgotten = self.beyond.remove(&gone);
            }
        }
        let beyond = self.beyond.entry(network).or_insert(Beyond {
            times: 0,
            first: now,
            last: now,
        });
        beyond.times = beyond.times.saturating_add(1);
        beyond.last = now;
    }

    /// Who went beyond their budgets, as told at `now`, the last first.
    fn told(&self, now: Moment) -> Vec<Excess> {
        let beyond = self.beyond.iter();
        let mut told: Vec<Excess> = beyond
            .map(|(&network, beyond)| Excess {
                network,
                times: beyond.times,
                first: now.saturating_sub(beyond.first),
                last: now.saturating_sub(beyond.last),
            })
            .collect();
        told.sort_by_key(Excess::last);
        told
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use proptest::prelude::*;

    use super::{Act, Counted, NETWORKS, Pace, REMEMBERED, Senders};
    use crate::network::Network;

    fn network(number: usize) -> Network {
        let number = u32::try_from(number).unwrap();
        Network::of(std::net::Ipv4Addr::from_bits(0x0a00_0000 | number).into()).unwrap()
    }

    /// Four a second, and eight at once.
    const PACE: Pace = Pace {
        every: Duration::from_millis(250),
        spare: Duration::from_secs(2),
    };

    //= docs/protection.md#who-asks-too-often
    //# **Requests: 100 a second, and 3,000 at once after a rest.**
    //= docs/protection.md#who-asks-too-often
    //# **Failures to prove who they are: 1 a second, and 60 at once after a
    //# rest.**
    #[test]
    fn a_pace_says_how_often() {
        let paces = Act::ALL.map(|act| {
            let pace = act.pace();
            (act, pace.in_all_of(Duration::from_secs(1)), pace.at_once())
        });
        assert_eq!(paces, [(Act::Request, 100, 3_000), (Act::Failure, 1, 60)]);
    }

    #[test]
    fn who_goes_faster_than_the_pace_is_remembered() {
        let start = Duration::from_secs(5);
        let mut counted = Counted::default();
        for _ in 0..8 {
            counted.count(network(1), PACE, start);
        }
        assert!(counted.beyond.is_empty(), "as many as may come at once");
        let soon = start + Duration::from_millis(249);
        counted.count(network(1), PACE, start);
        counted.count(network(1), PACE, soon);
        counted.count(network(2), PACE, soon);
        // It got nothing for those, so they cost it nothing.
        counted.count(network(1), PACE, start + PACE.every);
        let told = counted.told(start + PACE.every);
        let [excess] = *told else {
            panic!("only one went faster: {told:?}");
        };
        assert_eq!(excess.network(), network(1));
        assert_eq!(excess.times(), 2);
        let millis = Duration::from_millis;
        assert_eq!((excess.first(), excess.last()), (millis(250), millis(1)));
        assert_eq!(counted.tally.beyond(), 2);
    }

    //= docs/protection.md#who-asks-too-often
    //# The node counts for 16,384 senders at once, and remembers the last 256
    //# who did too much, until it stops.
    #[test]
    fn a_crowd_takes_no_more_room() {
        let start = Duration::from_secs(5);
        let mut counted = Counted::default();
        // Each has its whole budget again a second later, to the moment, but
        // for one that has it sooner.
        counted.count(network(NETWORKS - 1), PACE, start);
        for number in 0..NETWORKS - 1 {
            for _ in 0..4 {
                counted.count(network(number), PACE, start);
            }
        }
        for _ in 0..9 {
            counted.count(network(NETWORKS), PACE, start);
        }
        assert_eq!(counted.full.len(), 16_384);
        assert!(counted.beyond.is_empty(), "a newcomer is let be");
        for _ in 0..8 {
            counted.count(network(0), PACE, start);
        }
        assert_eq!(counted.beyond.len(), 1, "one that is known is not");

        // One rests by now, but it is only just that it was searched.
        let soon = start + Duration::from_millis(999);
        counted.count(network(NETWORKS), PACE, soon);
        assert!(!counted.full.contains_key(&network(NETWORKS)));
        assert_eq!(counted.full.len(), 16_384);
        let later = start + Duration::from_secs(1);
        counted.count(network(NETWORKS), PACE, later);
        assert_eq!(counted.full.len(), 2, "those who rest are forgotten");
    }

    #[test]
    fn whoever_went_beyond_longest_ago_is_forgotten_first() {
        let start = Duration::from_secs(5);
        let mut counted = Counted::default();
        let at = |number: usize| start + Duration::from_millis(u64::try_from(number).unwrap());
        for number in 0..REMEMBERED {
            counted.exceed(network(number), at(number));
        }
        counted.exceed(network(0), at(REMEMBERED));
        assert_eq!(counted.beyond.len(), 256, "all of them");
        counted.exceed(network(REMEMBERED), at(REMEMBERED + 1));
        assert_eq!(counted.beyond.len(), 256);
        assert!(counted.beyond.contains_key(&network(0)));
        assert!(!counted.beyond.contains_key(&network(1)));
        assert!(counted.beyond.contains_key(&network(REMEMBERED)));
    }

    #[test]
    fn each_act_is_counted_apart_and_this_machine_has_no_pace() {
        let senders = Senders::default();
        for _ in 0..100 {
            for from in [None, Some(network(1)), Some(network(2))] {
                senders.count(from, Act::Request);
            }
            senders.count(None, Act::Failure);
            senders.count(Some(network(1)), Act::Failure);
        }
        senders.count(Some(network(3)), Act::Request);
        let tallies = Act::ALL.map(|act| senders.tally(act).all());
        assert_eq!(tallies, [301, 200]);
        assert!(senders.beyond(Act::Request).is_empty());
        let beyond = senders.beyond(Act::Failure);
        assert_eq!(beyond.len(), 1);
        assert!(beyond.iter().all(|excess| excess.network() == network(1)));
        assert!(senders.tally(Act::Failure).beyond() > 30);
    }

    #[test]
    fn there_is_one_record_in_a_process_and_acts_have_names() {
        for act in Act::ALL {
            Senders::here().count(None, act);
            assert!(Senders::here().tally(act).all() > 0, "{act}");
        }
        assert_eq!(Act::ALL.map(|act| act.to_string()), ["request", "failure"]);
    }

    #[test]
    fn those_who_went_beyond_last_are_told_first() {
        let mut counted = Counted::default();
        for (number, after) in [(1, 2), (2, 3), (3, 1)] {
            counted.exceed(network(number), Duration::from_secs(after));
        }
        let told = counted.told(Duration::from_secs(3));
        let told: Vec<_> = told.iter().map(super::Excess::network).collect();
        assert_eq!(told, [network(2), network(1), network(3)]);
    }

    proptest! {
        /// However it spreads what it does, a sender does no more within its
        /// pace than the pace says, and nothing of one that keeps to it is
        /// held against it.
        #[test]
        fn a_sender_is_held_to_its_pace_and_to_no_less(
            waits in proptest::collection::vec(0_u64..1_200, 1..200),
        ) {
            let start = Duration::from_secs(5);
            let times = u128::try_from(waits.len()).unwrap();
            let mut counted = Counted::default();
            let mut steady = Counted::default();
            let (mut now, mut then) = (start, start);
            for wait in waits {
                now = now.saturating_add(Duration::from_millis(wait));
                counted.count(network(1), PACE, now);
                then = then.saturating_add(PACE.every.max(Duration::from_millis(wait)));
                steady.count(network(1), PACE, then);
            }
            prop_assert_eq!(steady.tally.beyond(), 0);
            let beyond = u128::from(counted.tally.beyond());
            let passed = now.saturating_sub(start);
            let may = PACE.at_once().saturating_add(PACE.in_all_of(passed));
            prop_assert!(times <= may.saturating_add(beyond));
        }
    }
}
