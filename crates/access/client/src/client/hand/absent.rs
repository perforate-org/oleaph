//! The members of a committee a client could not reach lately, which it
//! hands a write and asks something of only after all the others.
//!
//! A gateway hands each write to the members in turn. One that went
//! away answers nothing: the writes handed to it would wait out their
//! whole lifetime, and with them the batches in flight, until none is
//! left to fly. A member that answered nothing for [`GRACE`] counts as
//! away: the client hands its writes and its questions to the others
//! first. So does one that did not answer about a write that took long and
//! settled without it ([`Usual`](super::Usual)). The client asks a member
//! that is away once every [`PROBE`] until it answers again, beside
//! the members a write needs, so that no write waits to learn whether it
//! is back. A member that is only slow answers within the grace, and keeps
//! its turn.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_storage::Deadline;
use parking_lot::Mutex;

/// How long a member answers nothing before the client counts it away.
const GRACE: Duration = Duration::from_secs(2);

/// How often the client asks a member it counts away whether it is back.
const PROBE: Duration = Duration::from_secs(1);

/// How much later than enough others a member may answer about a write that
/// took long: where the whole committee took long, all answer at about once.
const AMONG: Duration = Duration::from_millis(20);

/// The members that answered nothing since they last answered.
#[derive(Debug, Default)]
pub(crate) struct Absent {
    members: Mutex<BTreeMap<NodeId, Unanswered>>,
}

/// Since when a member answered nothing, and when the client last asked
/// it.
#[derive(Debug, Clone, Copy)]
struct Unanswered {
    since: Deadline,
    asked: Deadline,
}

impl Absent {
    /// The member `id` answered.
    pub(crate) fn answered(&self, id: NodeId) {
        let _back = self.members.lock().remove(&id);
    }

    /// The member `id` was asked at `now`, and did not answer.
    pub(crate) fn missed(&self, id: NodeId, now: Deadline) {
        let _first = self.members.lock().entry(id).or_insert(Unanswered {
            since: now,
            asked: now,
        });
    }

    /// The member `id` was asked before `now`, and did not answer though
    /// others did, long since: it counts as away unless it answers soon.
    pub(crate) fn passed_by(&self, id: NodeId, now: Deadline) {
        let since = now.ago(GRACE.saturating_sub(AMONG));
        let _missed = self
            .members
            .lock()
            .entry(id)
            .and_modify(|unanswered| unanswered.since = unanswered.since.min(since))
            .or_insert(Unanswered { since, asked: now });
    }

    /// Whether the member `id` counts as away at `now`: it answered nothing
    /// for the grace.
    pub(crate) fn away(&self, id: NodeId, now: Deadline) -> bool {
        self.since(id, now).is_some()
    }

    /// Since when the member `id` answered nothing, if it counts as away.
    fn since(&self, id: NodeId, now: Deadline) -> Option<Deadline> {
        let unanswered = self.members.lock().get(&id).copied()?;
        unanswered.away(now).then_some(unanswered.since)
    }

    /// The members of `committee` in the order to hand the `turn`-th write
    /// to them, or to ask after it, those that count as away at `now` after
    /// all the others, the one that has been for longest last.
    ///
    /// Each of the others is the first of as many turns, and each of the
    /// rest the second of as many of those: what one does not take is
    /// shared out among all the rest, and is not left to the one after it.
    pub(crate) fn by_turn(
        &self,
        committee: &BTreeSet<NodeId>,
        turn: usize,
        now: Deadline,
    ) -> impl Iterator<Item = NodeId> + use<> {
        let mut here = Vec::new();
        let mut away = BTreeMap::new();
        for id in committee {
            match self.since(*id, now) {
                Some(since) => drop(away.insert(*id, since)),
                None => here.push(*id),
            }
        }
        let mut last = shared_out(away.keys().copied().collect(), turn);
        last.sort_by_key(|id| away.get(id).copied().map(Reverse));
        shared_out(here, turn).into_iter().chain(last)
    }

    /// The members of `committee` to ask for a proof at `now`: all but
    /// those that count as away, unless all do.
    pub(crate) fn present(&self, committee: &BTreeSet<NodeId>, now: Deadline) -> BTreeSet<NodeId> {
        let here = |id: &NodeId| !self.away(*id, now);
        let present: BTreeSet<_> = committee.iter().copied().filter(here).collect();
        if present.is_empty() {
            committee.clone()
        } else {
            present
        }
    }

    /// Those of `members` that count as away at `now`, and that it is time
    /// to ask whether they are back, which this counts as.
    pub(crate) fn probed(
        &self,
        members: impl IntoIterator<Item = NodeId>,
        now: Deadline,
    ) -> BTreeSet<NodeId> {
        let mut absent = self.members.lock();
        members
            .into_iter()
            .filter(|id| {
                absent
                    .get_mut(id)
                    .is_some_and(|unanswered| unanswered.probe(now))
            })
            .collect()
    }
}

impl Unanswered {
    fn away(&self, now: Deadline) -> bool {
        passed(self.since, GRACE, now)
    }

    /// Whether to ask the member at `now` whether it is back, which counts
    /// as asking it.
    fn probe(&mut self, now: Deadline) -> bool {
        let due = self.away(now) && passed(self.asked, PROBE, now);
        if due {
            self.asked = now;
        }
        due
    }
}

/// `members` from the one whose `turn` it is on, around, and those after it
/// from another on each time its turn comes.
fn shared_out(mut members: Vec<NodeId>, turn: usize) -> Vec<NodeId> {
    let around = turn.checked_div(members.len()).unwrap_or_default();
    let first = turn.checked_rem(members.len()).unwrap_or_default();
    members.rotate_left(first);
    if let Some((_first, rest)) = members.split_first_mut() {
        let second = around.checked_rem(rest.len()).unwrap_or_default();
        rest.rotate_left(second);
    }
    members
}

/// Whether `length` passed from `from` to `now`.
fn passed(from: Deadline, length: Duration, now: Deadline) -> bool {
    now.since(from) >= length
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{AMONG, Absent, GRACE, PROBE};
    use oleaph_consensus::NodeId;
    use oleaph_storage::Deadline;

    fn at(millis: u128) -> Deadline {
        Deadline::from_millis(u64::try_from(millis).unwrap())
    }

    #[test]
    fn a_member_that_answers_nothing_for_the_grace_is_asked_only_now_and_then() {
        let absent = Absent::default();
        let [one, two] = [1, 2].map(NodeId::new);
        let grace = GRACE.as_millis();
        let probe = PROBE.as_millis();
        let probed = |millis| absent.probed([one, two], at(millis));
        assert!(!absent.away(one, at(grace)), "never missed");
        absent.missed(one, at(0));
        assert!(!absent.away(one, at(grace - 1)), "within the grace");
        assert_eq!(probed(grace - 1), [].into(), "and has its turn");
        // Missing again does not move when it started missing.
        absent.missed(one, at(grace - 1));
        assert!(absent.away(one, at(grace)));
        assert!(!absent.away(two, at(grace)), "it answers");
        assert_eq!(probed(grace), [one].into(), "none since it missed");
        assert_eq!(probed(grace + probe - 1), [].into(), "between probes");
        assert_eq!(probed(grace + probe), [one].into(), "the next");
        assert!(absent.away(one, at(grace + probe)), "until it answers");
        absent.answered(one);
        assert!(!absent.away(one, at(grace * 10)), "back");
        absent.passed_by(one, at(grace * 11));
        assert!(!absent.away(one, at(grace * 11)), "it may answer yet");
        let passed = grace * 11 + AMONG.as_millis();
        assert!(absent.away(one, at(passed)), "others did long since");
        assert_eq!(probed(passed), [].into(), "asked just now");
        // Of two that are away, the one that has been for longer comes last.
        absent.passed_by(two, at(passed));
        let order = |first| absent.by_turn(&[one, two].into(), first, at(passed * 2));
        assert_eq!(order(0).collect::<Vec<_>>(), [two, one]);
        assert_eq!(order(1).collect::<Vec<_>>(), [two, one]);
        absent.answered(two);
        assert_eq!(probed(grace * 11 + probe), [one].into(), "and later");
        absent.answered(one);
        assert_eq!(probed(grace * 10), [].into());
    }

    /// How many of `turns` turns of a committee of four each of its members
    /// is at `position`, with the members `away`.
    fn shares(away: &[u64], position: usize, turns: usize) -> Vec<(u64, usize)> {
        let absent = Absent::default();
        for id in away {
            absent.missed(NodeId::new(*id), at(0));
        }
        let now = at(GRACE.as_millis());
        let committee = (1..=4).map(NodeId::new).collect();
        let mut shares = BTreeMap::new();
        for turn in 0..turns {
            let order: Vec<_> = absent.by_turn(&committee, turn, now).collect();
            let all: BTreeSet<_> = order.iter().copied().collect();
            assert_eq!(all, committee, "turn {turn}");
            let count: &mut usize = shares.entry(order[position].get()).or_default();
            *count = count.saturating_add(1);
        }
        shares.into_iter().collect()
    }

    #[test]
    fn the_writes_a_member_does_not_take_are_shared_out_among_all_the_rest() {
        assert_eq!(shares(&[], 0, 12), [(1, 3), (2, 3), (3, 3), (4, 3)]);
        assert_eq!(shares(&[1], 0, 12), [(2, 4), (3, 4), (4, 4)], "away");
        assert_eq!(shares(&[1], 3, 12), [(1, 12)], "the last");
        assert_eq!(shares(&[1, 3], 0, 12), [(2, 6), (4, 6)], "two away");
        // Those handed what the first refuses, before it counts as away.
        let absent = Absent::default();
        let committee = (1..=4).map(NodeId::new).collect();
        let order = |turn| -> Vec<u64> {
            let order = absent.by_turn(&committee, turn, at(0));
            order.map(NodeId::get).collect()
        };
        assert_eq!(order(0), [1, 2, 3, 4]);
        assert_eq!(order(4), [1, 3, 4, 2]);
        assert_eq!(order(8), [1, 4, 2, 3]);
        assert_eq!(order(12), order(0));
        assert_eq!(order(7), [4, 2, 3, 1]);
        assert_eq!(absent.by_turn(&BTreeSet::new(), 3, at(0)).count(), 0);
    }
}
