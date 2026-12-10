//! Writes on the fast path (CURP): a writer sends a write to the leader
//! and to every other voter at once, and it is done in one round trip
//! once the leader appended it and a superquorum of voters, the leader
//! among them, recorded it in the leader's term.

use std::collections::BTreeSet;

use oleaph_storage::Outcome;

use crate::node::NodeId;

/// Which write on the fast path: the gateway that sent it and the
/// gateway's number for it. A replica applies each once, however often
/// it is sent or taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FastId {
    gate: u64,
    seq: u64,
}

impl FastId {
    /// A gateway has fewer than this many writes under way at once, so a
    /// shard holds a write numbered this many or more below the highest it
    /// applied from that gateway as done or given up long ago.
    pub const WINDOW: u64 = 1 << 16;

    /// The write `seq` of the gateway `gate`.
    #[must_use]
    pub const fn new(gate: u64, seq: u64) -> Self {
        Self { gate, seq }
    }

    /// The gateway that sent it.
    #[must_use]
    pub const fn gate(self) -> u64 {
        self.gate
    }

    /// The gateway's number for it.
    #[must_use]
    pub const fn seq(self) -> u64 {
        self.seq
    }
}

/// The writes of a gateway, by number, it gave up on before it sent a
/// write: it told their writers they may or may not apply.
///
/// A replica that
/// applies the write applies none of them after, so a write given up on
/// never lands after a later write of the same gateway, as a new leader
/// may otherwise take it back from the witnesses' records.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct GivenUp(BTreeSet<u64>);

/// The writes numbered so.
impl FromIterator<u64> for GivenUp {
    fn from_iter<I: IntoIterator<Item = u64>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// Their numbers, lowest first.
impl IntoIterator for GivenUp {
    type Item = u64;
    type IntoIter = std::collections::btree_set::IntoIter<u64>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// How long the leader waits before it answers a write on the fast path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Wait {
    /// Until its disk holds it, if its state tells already that it
    /// applies: the writer counts the witnesses' records.
    Appended,
    /// Until it applied it: the writer counted too few records, or asks
    /// again after the leader changed. A write applies once, however
    /// often it is appended.
    Applied,
}

/// What the leader did with a write on the fast path.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Accepted {
    /// It appended it to its log, durably, in `term` at `index`, and it
    /// applies as its state tells: done once `needed` of `voters`, a
    /// superquorum with the leader among them, recorded it in `term`. No
    /// change of members was under way.
    Appended {
        /// The leader's term.
        term: u64,
        /// Where it went in the log.
        index: u64,
        /// The voters as the leader appended it.
        voters: BTreeSet<NodeId>,
        /// How many of `voters`, the leader among them, must record it.
        needed: usize,
    },
    /// It committed and applied it, which did this: done, whatever the
    /// witnesses recorded.
    Applied(Outcome),
}

/// What a voter did with a write on the fast path, as a witness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Witnessed {
    /// It recorded it, durably, in `term`: the writer counts the record
    /// if that is the term the leader appended it in.
    Recorded(u64),
    /// It did not record it: it holds another write of one of its keys,
    /// leads, takes no part in deciding, or takes no writes on the fast
    /// path.
    Declined,
}

#[cfg(test)]
mod tests {
    use super::FastId;

    #[test]
    fn an_id_names_its_gateway_and_number() {
        let id = FastId::new(3, 4);
        assert_eq!((id.gate(), id.seq()), (3, 4));
    }
}
