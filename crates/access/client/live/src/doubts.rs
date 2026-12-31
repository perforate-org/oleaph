//! Which members of committees said that something changed when nobody else
//! did.
//!
//! One that lies has what it watches read again and again, or never says that
//! nothing changed. That costs reads, and no more. So that it costs few, who
//! was alone with it several times is asked last for a while. One that is
//! honest may be alone now and then: when it starts again, it forgets what it
//! watched.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use oleaph_client::Voice;
use oleaph_consensus::NodeId;
use oleaph_storage::Deadline;
use parking_lot::Mutex;

/// How often one may be alone with a change until it is asked last.
const MOST: usize = 3;

/// For how long that counts.
const LASTS: Duration = Duration::from_secs(60);

/// When each was alone with a change lately, at most [`MOST`] times.
#[derive(Debug, Default)]
pub(crate) struct Doubts(Mutex<BTreeMap<NodeId, VecDeque<Deadline>>>);

impl Doubts {
    /// Notes that `voice` told at `now` of a change of which nobody else did.
    pub(crate) fn alone(&self, voice: Voice, now: Deadline) {
        self.note(voice, now, 1);
    }

    /// Notes that at `now` `voice` had not said for long whether something
    /// changed.
    pub(crate) fn evades(&self, voice: Voice, now: Deadline) {
        self.note(voice, now, MOST);
    }

    fn note(&self, voice: Voice, now: Deadline, times: usize) {
        let Voice::Member(node) = voice else {
            return;
        };
        let mut all = self.0.lock();
        let each = all.entry(node).or_default();
        each.extend(std::iter::repeat_n(now, times));
        let more = each.len().saturating_sub(MOST);
        let _former = each.drain(..more).count();
        drop(all);
    }

    /// Those to ask last at `now`.
    pub(crate) fn last(&self, now: Deadline) -> std::collections::BTreeSet<NodeId> {
        let mut all = self.0.lock();
        all.retain(|_, each| {
            each.retain(|then| now.since(*then) < LASTS);
            !each.is_empty()
        });
        let often = all.iter().filter(|(_, each)| each.len() >= MOST);
        let often = often.map(|(node, _)| *node).collect();
        drop(all);
        often
    }
}

#[cfg(test)]
mod tests {
    use super::{Deadline, Doubts, LASTS, NodeId, Voice};

    #[test]
    fn who_is_alone_several_times_within_a_while_is_asked_last() {
        let doubts = Doubts::default();
        let [one, two] = [1, 2].map(NodeId::new);
        let at = |secs: u64| Deadline::from_millis(secs * 1_000);
        doubts.alone(Voice::Leader, at(0));
        for secs in [1, 2, 3] {
            assert!(doubts.last(at(secs)).is_empty());
            doubts.alone(Voice::Member(one), at(secs));
        }
        assert_eq!(doubts.last(at(3)), [one].into());
        doubts.evades(Voice::Member(two), at(4));
        assert_eq!(doubts.last(at(4)), [one, two].into(), "at once");
        let lasts = LASTS.as_secs();
        assert_eq!(doubts.last(at(1 + lasts)), [two].into());
        doubts.alone(Voice::Member(one), at(1 + lasts));
        assert_eq!(doubts.last(at(1 + lasts)), [one, two].into(), "again");
        assert!(doubts.last(at(4 + 2 * lasts)).is_empty());
    }
}
