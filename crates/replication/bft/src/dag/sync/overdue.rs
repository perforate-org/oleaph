//! What a member lacks, until it is sure that it did not come.
//!
//! A member learns of what others sent it in the order it came, and one
//! that is slower than they are finds that it lacks blocks which came long
//! ago, and wait behind what it learns of now. Asked for, they would come
//! again, and it would fall back further for each. So of all it lacks it
//! asks for nothing before it took in whatever had come when it first
//! lacked it: what is then still lacking was lost, or is on its way.
//!
//! That puts off no ask for longer than the answer would wait to be taken
//! in, and nobody can put it off further: what comes later does not count.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_consensus::NodeId;

use super::super::{BlockId, Round};

/// Counts the messages that come to a member's node, and those of them that
/// the member takes in, in the order they came.
#[derive(Debug, Default)]
pub(in crate::dag) struct Arrivals {
    came: AtomicU64,
    taken: AtomicU64,
}

impl Arrivals {
    /// One more came.
    pub(in crate::dag) fn come(&self) {
        let _before = self.came.fetch_add(1, Ordering::Relaxed);
    }

    /// The member takes in the next `count` of them.
    pub(in crate::dag) fn take(&self, count: usize) {
        let count = u64::try_from(count).unwrap_or(u64::MAX);
        let _before = self.taken.fetch_add(count, Ordering::Relaxed);
    }
}

/// Something a member lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::dag) enum Lack {
    /// What the others would send it, were it to say how far it holds
    /// blocks.
    Any,
    /// The block of a member in a round.
    Made(NodeId, Round),
    /// The block of a name.
    Named(BlockId),
}

/// What a member lacks and has not asked for, with whom to ask if one is
/// known to hold it, and how many messages had come by then.
#[derive(Debug, Default)]
pub(in crate::dag) struct Overdue {
    arrivals: Arc<Arrivals>,
    lacks: BTreeMap<Lack, (u64, Option<NodeId>)>,
}

impl Overdue {
    /// What counts the messages that come to the member's node: with nothing
    /// counted, none is taken to wait.
    pub(in crate::dag) fn arrivals(&self) -> Arc<Arrivals> {
        Arc::clone(&self.arrivals)
    }

    /// Notes that it lacks `lack`, which `holder` holds, if it did not lack
    /// it before.
    pub(in crate::dag) fn note(&mut self, lack: Lack, holder: Option<NodeId>) {
        let since = (self.arrivals.came.load(Ordering::Relaxed), holder);
        let _since = self.lacks.entry(lack).or_insert(since);
    }

    /// Those of what it lacks that may have been lost: it took in all that
    /// had come when it noted them. They are noted no more.
    pub(in crate::dag) fn due(&mut self) -> Vec<(Lack, Option<NodeId>)> {
        let taken = self.arrivals.taken.load(Ordering::Relaxed);
        let due = self.lacks.iter().filter(|(_, (since, _))| since.le(&taken));
        let due: Vec<_> = due.map(|(lack, (_, holder))| (*lack, *holder)).collect();
        for (lack, _) in &due {
            let _noted = self.lacks.remove(lack);
        }
        due
    }

    /// Notes that it lacks none of `blocks` any more. It may let go of them
    /// soon, and does not know them then.
    pub(in crate::dag) fn found(&mut self, blocks: &[BlockId]) {
        for block in blocks {
            let _noted = self.lacks.remove(&Lack::Named(*block));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Lack, Overdue};
    use crate::dag::{BlockId, NodeId, Round};

    #[test]
    fn what_a_member_lacks_is_due_once_it_took_in_all_that_had_come() {
        let of = |round| Lack::Made(NodeId::new(1), Round::new(round));
        let holder = Some(NodeId::new(1));
        let mut overdue = Overdue::default();
        let arrivals = overdue.arrivals();
        let come = |count: usize| (0..count).for_each(|_| arrivals.come());
        overdue.note(of(1), holder);
        assert_eq!(overdue.due(), [(of(1), holder)], "nothing waits");
        assert_eq!(overdue.due(), [], "once");

        come(5);
        arrivals.take(2);
        overdue.note(of(2), holder);
        come(2);
        arrivals.take(2);
        // What comes later does not put it off, nor another want of it.
        overdue.note(of(2), None);
        overdue.note(Lack::Any, None);
        assert_eq!(overdue.due(), []);
        come(2);
        arrivals.take(1);
        assert_eq!(overdue.due(), [(of(2), holder)]);
        arrivals.take(2);
        assert_eq!(overdue.due(), [(Lack::Any, None)]);

        // One that it finds meanwhile it lacks no more.
        let block = BlockId::new([7; 32]);
        overdue.note(Lack::Named(block), holder);
        overdue.found(&[block]);
        arrivals.take(2);
        assert_eq!(overdue.due(), []);
    }
}
