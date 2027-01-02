//! Writes on the fast path (CURP): a writer sends a write to the leader
//! and to every other voter at once, and it is done in one round trip
//! once the leader appended it and a superquorum of voters, the leader
//! among them, recorded it in the leader's term.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use oleaph_storage::{Outcome, WriteBatch};

use crate::error::Result;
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
    /// applies as its state tells: done once `needed` of `witnesses`, a
    /// superquorum of the voters with the leader, recorded it in `term`. No
    /// change of members was under way.
    Appended {
        /// The leader's term.
        term: u64,
        /// Where it went in the log.
        index: u64,
        /// The other voters whose records count, each in the incarnation
        /// the leader heard from: one that lost its disk since has another.
        witnesses: BTreeMap<NodeId, u64>,
        /// How many of `witnesses` must record it.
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
    /// It holds a record of it, durably: the writer counts the record if
    /// both are what the leader's answer names.
    Recorded {
        /// The term it recorded it in.
        term: u64,
        /// The incarnation of the voter, another once it lost its disk.
        incarnation: u64,
    },
    /// It did not record it: it holds another write of one of its keys,
    /// leads, takes no part in deciding, or takes no writes on the fast
    /// path.
    Declined,
}

/// What a replica does with writes on the fast path: it takes none unless
/// it says otherwise.
pub trait FastPath {
    /// As the leader, appends `batch`, the write `id` on the fast path
    /// (see [`FastId`]) sent once its gateway had `given_up` on others,
    /// and records it as a witness: it answers as `wait`
    /// says once its disk holds both, or once it applied it if its state
    /// does not tell yet that the batch applies as it is, or a change of
    /// members is under way. A replica that takes no writes on the fast
    /// path refuses it.
    ///
    /// # Errors
    ///
    /// As [`crate::Replicated::propose`], and [`Error::Failed`](crate::Error::Failed)
    /// when the replica takes no writes on the fast path.
    fn accept(
        &self,
        _id: FastId,
        _given_up: GivenUp,
        _batch: WriteBatch,
        _wait: Wait,
    ) -> impl Future<Output = Result<Accepted>> + Send {
        async { Err(no_fast_path()) }
    }

    /// As a voter that does not lead, records `batch`, the write `id` on
    /// the fast path, unless it holds another write of one of its keys,
    /// and answers once its disk holds the record.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`](crate::Error::Failed) when the replica stopped.
    fn witness(
        &self,
        _id: FastId,
        _batch: WriteBatch,
    ) -> impl Future<Output = Result<Witnessed>> + Send {
        async { Ok(Witnessed::Declined) }
    }
}

/// The error of a replica that takes no writes on the fast path.
fn no_fast_path() -> crate::Error {
    crate::Error::Failed("this replica takes no writes on the fast path".into())
}

/// A shared replica takes what the replica takes.
impl<T: FastPath + ?Sized> FastPath for Arc<T> {
    fn accept(
        &self,
        id: FastId,
        given_up: GivenUp,
        batch: WriteBatch,
        wait: Wait,
    ) -> impl Future<Output = Result<Accepted>> + Send {
        T::accept(self, id, given_up, batch, wait)
    }

    fn witness(
        &self,
        id: FastId,
        batch: WriteBatch,
    ) -> impl Future<Output = Result<Witnessed>> + Send {
        T::witness(self, id, batch)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures_util::FutureExt as _;
    use oleaph_storage::WriteBatch;

    use super::{FastId, FastPath, GivenUp, Wait, Witnessed};
    use crate::error::Error;

    #[test]
    fn an_id_names_its_gateway_and_number() {
        let id = FastId::new(3, 4);
        assert_eq!((id.gate(), id.seq()), (3, 4));
    }

    /// A replica that says nothing of the fast path.
    struct Plain;

    impl FastPath for Plain {}

    #[test]
    fn a_replica_takes_no_writes_on_the_fast_path_unless_it_says_so() {
        let shared = Arc::new(Plain);
        let batch = || WriteBatch::new().put("a", "1");
        let accepted = shared
            .accept(
                FastId::new(1, 1),
                GivenUp::default(),
                batch(),
                Wait::Appended,
            )
            .now_or_never();
        assert!(
            matches!(accepted, Some(Err(Error::Failed(_)))),
            "{accepted:?}"
        );
        let witnessed = shared.witness(FastId::new(1, 1), batch()).now_or_never();
        assert!(
            matches!(witnessed, Some(Ok(Witnessed::Declined))),
            "{witnessed:?}"
        );
    }
}
