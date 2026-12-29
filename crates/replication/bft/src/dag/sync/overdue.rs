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

use oleaph_consensus::NodeId;

use super::super::{BlockId, Round};

/// How many messages came to a member's node since it started, and how many
/// of those, the first of them, the member took in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::dag) struct Arrived {
    came: u64,
    taken: u64,
}

impl Arrived {
    /// `taken` of the `came` that came.
    pub(in crate::dag) const fn new(came: u64, taken: u64) -> Self {
        Self { came, taken }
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
#[derive(Debug, Clone, Default)]
pub(in crate::dag) struct Overdue {
    arrived: Arrived,
    lacks: BTreeMap<Lack, (u64, Option<NodeId>)>,
}

impl Overdue {
    /// Learns what `arrived` by now.
    pub(in crate::dag) const fn learn(&mut self, arrived: Arrived) {
        self.arrived = arrived;
    }

    /// Notes that it lacks `lack`, which `holder` holds, if it did not lack
    /// it before.
    pub(in crate::dag) fn note(&mut self, lack: Lack, holder: Option<NodeId>) {
        let since = (self.arrived.came, holder);
        let _since = self.lacks.entry(lack).or_insert(since);
    }

    /// Those of what it lacks that may have been lost: it took in all that
    /// had come when it noted them. They are noted no more.
    pub(in crate::dag) fn due(&mut self) -> Vec<(Lack, Option<NodeId>)> {
        let taken = self.arrived.taken;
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

    /// Forgets all it lacks.
    pub(in crate::dag) fn clear(&mut self) {
        self.lacks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{Arrived, Lack, Overdue};
    use crate::dag::{NodeId, Round};

    #[test]
    fn what_a_member_lacks_is_due_once_it_took_in_all_that_had_come() {
        let of = |round| Lack::Made(NodeId::new(1), Round::new(round));
        let holder = Some(NodeId::new(1));
        let mut overdue = Overdue::default();
        overdue.note(of(1), holder);
        assert_eq!(overdue.due(), [(of(1), holder)], "nothing waits");
        assert_eq!(overdue.due(), [], "once");

        overdue.learn(Arrived::new(5, 2));
        overdue.note(of(2), holder);
        overdue.learn(Arrived::new(7, 4));
        // What comes later does not put it off, nor another want of it.
        overdue.note(of(2), None);
        overdue.note(Lack::Any, None);
        assert_eq!(overdue.due(), []);
        overdue.learn(Arrived::new(9, 5));
        assert_eq!(overdue.due(), [(of(2), holder)]);
        overdue.learn(Arrived::new(9, 7));
        assert_eq!(overdue.due(), [(Lack::Any, None)]);

        overdue.note(of(3), holder);
        overdue.clear();
        overdue.learn(Arrived::new(9, 9));
        assert_eq!(overdue.due(), []);
    }
}
