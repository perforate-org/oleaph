//! The members of a committee a client could not reach lately, which it
//! hands no write and asks nothing of, but now and then once to see
//! whether they are back.
//!
//! A gateway hands each write to the members in turn. One that went
//! away answers nothing: the writes handed to it would wait out their
//! whole lifetime, and with them the batches in flight, until none is
//! left to fly. A member that answered nothing for [`GRACE`] counts as
//! away: the client hands its writes and its questions to the others,
//! and asks it once every [`PROBE`] until it answers again. A member
//! that is only slow answers within the grace, and keeps its turn.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_storage::Deadline;
use parking_lot::Mutex;

/// How long a member answers nothing before the client counts it away.
const GRACE: Duration = Duration::from_secs(2);

/// How often the client asks a member it counts away whether it is back.
const PROBE: Duration = Duration::from_secs(1);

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

    /// Whether to ask the member `id` at `now`: it answered last, or has
    /// not answered for less than the grace, or it is time to see whether
    /// it is back. Asking it so counts as the probe.
    pub(crate) fn asks(&self, id: NodeId, now: Deadline) -> bool {
        self.members
            .lock()
            .get_mut(&id)
            .is_none_or(|unanswered| unanswered.asks(now))
    }

    /// Whether each of `members` counts as away at `now`, without probing.
    pub(crate) fn all_away<'a>(
        &self,
        members: impl IntoIterator<Item = &'a NodeId>,
        now: Deadline,
    ) -> bool {
        let absent = self.members.lock();
        members.into_iter().all(|id| {
            absent
                .get(id)
                .is_some_and(|unanswered| passed(unanswered.since, GRACE, now))
        })
    }
}

impl Unanswered {
    /// Whether to ask the member at `now`: it has not answered for less
    /// than the grace, or it is time to see whether it is back, which
    /// asking it now counts as.
    fn asks(&mut self, now: Deadline) -> bool {
        if !passed(self.since, GRACE, now) {
            return true;
        }
        let probe = passed(self.asked, PROBE, now);
        if probe {
            self.asked = now;
        }
        probe
    }
}

/// Whether `length` passed from `from` to `now`.
fn passed(from: Deadline, length: Duration, now: Deadline) -> bool {
    let length = u64::try_from(length.as_millis()).unwrap_or(u64::MAX);
    now.millis().saturating_sub(from.millis()) >= length
}

#[cfg(test)]
mod tests {
    use super::{Absent, GRACE, PROBE};
    use oleaph_consensus::NodeId;
    use oleaph_storage::Deadline;

    fn at(millis: u128) -> Deadline {
        Deadline::new(u64::try_from(millis).unwrap())
    }

    #[test]
    fn a_member_that_answers_nothing_for_the_grace_is_asked_only_now_and_then() {
        let absent = Absent::default();
        let one = NodeId::new(1);
        let two = NodeId::new(2);
        assert!(absent.asks(one, at(0)), "never missed");
        absent.missed(one, at(0));
        let grace = GRACE.as_millis();
        let probe = PROBE.as_millis();
        assert!(absent.asks(one, at(grace - 1)), "within the grace");
        assert!(!absent.all_away([&one], at(grace - 1)));
        // Missing again does not move when it started missing.
        absent.missed(one, at(grace - 1));
        assert!(absent.all_away([&one], at(grace)));
        assert!(!absent.all_away([&one, &two], at(grace)), "two answers");
        assert!(absent.asks(one, at(grace)), "a probe: none since it missed");
        assert!(!absent.asks(one, at(grace + 1)), "away between probes");
        assert!(!absent.asks(one, at(grace + probe - 1)));
        assert!(absent.asks(one, at(grace + probe)), "the next probe");
        absent.answered(one);
        assert!(absent.asks(one, at(grace + probe + 1)), "back");
        assert!(!absent.all_away([&one], at(grace * 10)));
    }
}
