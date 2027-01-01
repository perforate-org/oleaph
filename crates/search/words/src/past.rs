//! What changed lately in a shard, for what was before.

use std::collections::{BTreeSet, VecDeque};

use oleaph_data::Worded;
use oleaph_feed::Legible;
use oleaph_storage::{Deadline, Unsettled};

/// Which entries changed since a moment, by when the indexes took them.
///
/// The indexes have what their replica holds, which depends on when they took
/// it. What is asked for is of one moment: so those that changed since are read
/// again as they were then, and put in place of what the indexes have.
#[derive(Debug)]
pub(crate) struct Past {
    /// What changed until then is not known.
    since: Deadline,
    /// The oldest first.
    rounds: VecDeque<Turn>,
}

/// Some changes that the indexes took at once.
#[derive(Debug)]
struct Turn {
    /// The shard's clock as they were taken: none of them is of later, and
    /// all that came by later rounds may be.
    until: Deadline,
    keys: Vec<Vec<u8>>,
}

impl Past {
    /// Nothing yet, for indexes that read everything from `since` on.
    pub(crate) const fn new(since: Deadline) -> Self {
        Self {
            since,
            rounds: VecDeque::new(),
        }
    }

    /// Notes that the indexes took what `keys` tell of when the shard's clock was
    /// `until`.
    pub(crate) fn took(&mut self, until: Deadline, keys: Vec<Vec<u8>>) {
        if !keys.is_empty() {
            self.rounds.push_back(Turn { until, keys });
        }
    }

    /// Forgets what nobody can ask about, as `state` tells of it no more.
    pub(crate) fn forget(&mut self, state: &dyn Legible) {
        let gone = self.rounds.iter().take_while(|turn| {
            let told = state.settled(turn.until, Deadline::ZERO);
            matches!(told, Err(Unsettled::Forgotten))
        });
        let gone = gone.count();
        drop(self.rounds.drain(..gone));
    }

    /// The entries of `index` that may have changed after `moment`.
    ///
    /// # Errors
    ///
    /// When it does not go back so far.
    pub(crate) fn after(&self, moment: Deadline, index: u32) -> Result<Vec<Vec<u8>>, Unsettled> {
        if moment < self.since {
            return Err(Unsettled::Forgotten);
        }
        let later = self.rounds.iter().filter(|turn| turn.until > moment);
        let of_index = later.flat_map(|turn| &turn.keys).filter(|key| {
            let told = Worded::told_by(key);
            told.is_some_and(|told| told.index == index)
        });
        let once: BTreeSet<_> = of_index.cloned().collect();
        Ok(once.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use oleaph_data::{NodeId, Worded};
    use oleaph_shard::{Shard, ShardStateOn};
    use oleaph_storage::{Command, Deadline, KvState, Retention, Unsettled, Version, WriteBatch};

    use super::Past;

    fn key(index: u32, node: u32) -> Vec<u8> {
        let node = NodeId::new(1, node);
        Worded { index, node }.key()
    }

    #[test]
    fn what_changed_after_a_moment_is_told_once_and_by_index() {
        let at = Deadline::from_nanos;
        let mut past = Past::new(at(10));
        past.took(at(20), vec![key(7, 1), key(8, 1)]);
        past.took(at(30), vec![key(7, 2), key(7, 1)]);
        past.took(at(40), Vec::new());
        assert_eq!(past.rounds.len(), 2, "nothing is no round");
        assert_eq!(past.after(at(9), 7), Err(Unsettled::Forgotten));
        assert_eq!(past.after(at(10), 7), Ok(vec![key(7, 1), key(7, 2)]));
        assert_eq!(past.after(at(10), 8), Ok(vec![key(8, 1)]));
        assert_eq!(past.after(at(20), 8), Ok(Vec::new()), "it was so then");
        assert_eq!(past.after(at(29), 7), Ok(vec![key(7, 1), key(7, 2)]));
        assert_eq!(past.after(at(30), 7), Ok(Vec::new()));
    }

    #[test]
    fn what_the_state_still_tells_of_is_kept() {
        let state = ShardStateOn::new(Shard::first(), KvState::default());
        let mut past = Past::new(Deadline::ZERO);
        past.took(Deadline::from_nanos(20), vec![key(7, 1)]);
        past.forget(&state);
        assert_eq!(past.rounds.len(), 1);
    }

    #[test]
    fn what_the_state_tells_of_no_more_is_forgotten() {
        let at = Deadline::from_nanos;
        let mut kv = KvState::new(Retention::new(NonZeroU64::MIN));
        let mut past = Past::new(Deadline::ZERO);
        for version in 1..=4 {
            let put = Command::Kv(WriteBatch::new().put("k", "x"));
            let moment = at(version * 10);
            let _done = kv.apply_at(Version::new(version), moment, put).unwrap();
            past.took(moment, vec![key(7, 1)]);
        }
        past.forget(&ShardStateOn::new(Shard::first(), kv));
        let kept: Vec<_> = past.rounds.iter().map(|turn| turn.until).collect();
        assert_eq!(kept, [at(30), at(40)], "the last one is of now");
    }
}
