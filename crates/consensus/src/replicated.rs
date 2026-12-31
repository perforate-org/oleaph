//! What a replica of a shard offers, whatever protocol replicates it.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use std::ops::Bound;

use oleaph_shard::{Reading, Shard};
use oleaph_storage::{Command, Deadline, KeyValue, Medium, Outcome, Version};
use oleaph_turns::Whose;
use oleaph_watches::Watched;

use crate::error::Result;
use crate::fast::FastPath;
use crate::history::History;
use crate::node::{NodeId, Peer};

/// What a Raft replica is doing in its shard's consensus.
///
/// It is for an operator to look at. Layers above consensus ask [`Replicated::route`]
/// and [`Replicated::duty`] instead: in a Byzantine fault tolerant shard
/// the leader changes every view, and every replica takes writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role {
    /// Receives what is decided but takes no part in deciding it.
    Learner,
    /// Takes part in deciding and follows a leader.
    Follower,
    /// Seeks to lead.
    Candidate,
    /// Proposes what is decided: writes go to it.
    Leader,
    /// Shut down.
    Stopped,
}

/// Where to send a write, or a call that must run where writes do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Route {
    /// This replica takes it.
    Here,
    /// The leader takes it, and this replica does not lead.
    Leader(NodeId),
    /// No replica is known to take it now: try again later.
    Unknown,
}

impl Route {
    /// The node to send to first, if any: this replica's own node when it
    /// takes the write.
    #[must_use]
    pub const fn node(self, here: NodeId) -> Option<NodeId> {
        match self {
            Self::Here => Some(here),
            Self::Leader(leader) => Some(leader),
            Self::Unknown => None,
        }
    }
}

/// Whether a chore that one replica of a shard runs at a time, such as
/// reporting the shard to the meta shard, is this replica's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Duty {
    /// This replica runs it now.
    Mine,
    /// Another replica runs it, or none does until a leader is known.
    Others,
}

/// What a read of a replica sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reads {
    /// Every write that returned before the read, as a Raft leader
    /// confirms it still leads.
    Linearizable,
    /// Every block the replica decided, at the version of its state: it
    /// may lag the others, and a faulty replica may lie. Checking a read
    /// against a quorum's proof comes with state hashes.
    Decided,
}

/// The nodes that hold a shard's replicas, each with the [`Peer`] it is
/// reached at, and where in the shard's history that membership was set:
/// a later change has a later position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    voters: BTreeSet<NodeId>,
    peers: BTreeMap<NodeId, Peer>,
    position: u64,
}

impl Members {
    /// `peers`, of which `voters` take part in deciding, set at
    /// `position`.
    #[must_use]
    pub const fn new(
        voters: BTreeSet<NodeId>,
        peers: BTreeMap<NodeId, Peer>,
        position: u64,
    ) -> Self {
        Self {
            voters,
            peers,
            position,
        }
    }

    /// Every node, voter or learner, with its peer.
    pub fn peers(&self) -> impl Iterator<Item = (NodeId, &Peer)> {
        self.peers.iter().map(|(id, peer)| (*id, peer))
    }

    /// `node`'s peer, if it is a member.
    #[must_use]
    pub fn peer(&self, node: NodeId) -> Option<&Peer> {
        self.peers.get(&node)
    }

    /// Whether `node` takes part in deciding.
    #[must_use]
    pub fn votes(&self, node: NodeId) -> bool {
        self.voters.contains(&node)
    }

    /// Where in the shard's history the membership was set.
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.position
    }
}

/// A replica of one shard, as the layers above consensus see it.
///
/// Its writes in one round trip are its [`FastPath`].
pub trait Replicated: FastPath + Watched + Send + Sync {
    /// Where the replica keeps the shard's keys: what
    /// [`Replicated::read`] reads from.
    type Medium: Medium;

    /// A transaction on the shard's state.
    type Txn<'replica>: Transaction + Send
    where
        Self: 'replica;

    /// The node this replica runs on.
    fn node(&self) -> NodeId;

    /// The shard, as this replica holds it now.
    fn shard(&self) -> Shard;

    /// The moment now on the clock that this replica stamps commands with, and
    /// so the one to judge the deadlines of values by.
    fn moment(&self) -> Deadline;

    /// What [`Replicated::read`] and [`Replicated::begin`] see.
    const READS: Reads;

    /// Where writes to the shard go now.
    fn route(&self) -> Route;

    /// Whether this replica runs the shard's chores now.
    fn duty(&self) -> Duty;

    /// The members this replica knows of, decided or not: who may send to
    /// it.
    fn members(&self) -> Members;

    /// Starts a transaction that reads one version of the shard's state,
    /// as of every write that returned before, and commits its writes as
    /// one decided command.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`](crate::Error::NotLeader) when this replica
    /// does not lead.
    fn begin(&self) -> impl Future<Output = Result<Self::Txn<'_>>> + Send;

    /// Runs `read` against the shard's state, its keys and its graph, as [`Replicated::READS`]
    /// says.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`](crate::Error::NotLeader) when this replica
    /// does not lead.
    fn read<R: Send>(
        &self,
        read: impl FnOnce(Reading<'_, Self::Medium>) -> R + Send,
    ) -> impl Future<Output = Result<R>> + Send;

    /// As [`Replicated::read`], for a read that may take long, such as a call
    /// of an app: where it can, the replica has it read a copy of the state
    /// ([`Reading::source`]), on another thread, so that neither the shard's
    /// writes nor what else the node answers wait for it. Where more ask than
    /// it reads for at once, they take turns, by whose each read is.
    ///
    /// # Errors
    ///
    /// As [`Replicated::read`].
    fn read_apart<R: Send + 'static>(
        &self,
        _whose: Whose,
        read: impl FnOnce(Reading<'_, Self::Medium>) -> R + Send + 'static,
    ) -> impl Future<Output = Result<R>> + Send {
        self.read(read)
    }

    /// As the leader, has everything that commits from now on commit past
    /// `moment`, or as a member of a committee waits until it does, and
    /// until this replica applied what may commit by then: a [`Reading`] of
    /// a later [`Replicated::read`] then tells as of it, once told so
    /// ([`Reading::pledged`]). It returns the moment it did so for, which is
    /// an earlier one when it cannot.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`](crate::Error::NotLeader) when this replica
    /// does not lead.
    fn pledge(&self, moment: Deadline) -> impl Future<Output = Result<Deadline>> + Send;

    /// Some of what the shard changed after the first of these moments, up to
    /// the second, as this replica applied it: it ends early where more could
    /// still commit, unless by `pledged`, up to which this replica pledged that
    /// nothing does. One that keeps none of it says that it is not kept.
    ///
    /// # Errors
    ///
    /// When what it kept cannot be read.
    fn changed(&self, _time: (Deadline, Deadline), _pledged: Deadline) -> Result<History> {
        Ok(History::Unkept)
    }

    /// Replicates `command` and applies it, and returns what applying it
    /// did. An abort is an [`Outcome::Aborted`], not an error: the
    /// command ordered and applied, writing nothing.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`](crate::Error::NotLeader) when this replica
    /// does not lead, [`Error::Discarded`](crate::Error::Discarded) when
    /// a new leader dropped it, and
    /// [`Error::Misrouted`](crate::Error::Misrouted) when the shard does
    /// not hold what it touches.
    fn propose(&self, command: Command) -> impl Future<Output = Result<Outcome>> + Send;
}

/// A transaction on a replicated shard: it reads one version and holds
/// its writes back until it commits. Dropping it writes nothing.
pub trait Transaction {
    /// The value of `key`, with the transaction's own writes applied.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`](crate::Error::Misrouted) when the shard does
    /// not hold `key`, and [`Error::Storage`](crate::Error::Storage) when
    /// the version it reads is forgotten.
    fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>>;

    /// The entries between `start` and `end` that the shard holds, in key
    /// order, with the transaction's own writes applied.
    ///
    /// # Errors
    ///
    /// As [`Transaction::get`] when the version is forgotten.
    fn range(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<Vec<KeyValue>>;

    /// Sets `key` to `value` when the transaction commits.
    fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>);

    /// Removes `key` when the transaction commits.
    fn delete(&mut self, key: impl Into<Vec<u8>>);

    /// Commits the writes as one command and returns the version they
    /// made, once it is decided and this replica applied it.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`](crate::Error::Storage) with
    /// [`oleaph_storage::Error::Aborted`] when a write after its read
    /// version touched what it read: running it again may succeed.
    fn commit(self) -> impl Future<Output = Result<Version>> + Send;
}

/// A shared replica is the replica.
impl<T: Replicated + ?Sized> Replicated for Arc<T> {
    type Medium = T::Medium;
    type Txn<'replica>
        = T::Txn<'replica>
    where
        Self: 'replica;

    fn node(&self) -> NodeId {
        T::node(self)
    }

    fn shard(&self) -> Shard {
        T::shard(self)
    }

    fn moment(&self) -> Deadline {
        T::moment(self)
    }

    const READS: Reads = T::READS;

    fn route(&self) -> Route {
        T::route(self)
    }

    fn duty(&self) -> Duty {
        T::duty(self)
    }

    fn members(&self) -> Members {
        T::members(self)
    }

    fn begin(&self) -> impl Future<Output = Result<Self::Txn<'_>>> + Send {
        T::begin(self)
    }

    fn read<R: Send>(
        &self,
        read: impl FnOnce(Reading<'_, Self::Medium>) -> R + Send,
    ) -> impl Future<Output = Result<R>> + Send {
        T::read(self, read)
    }

    fn read_apart<R: Send + 'static>(
        &self,
        whose: Whose,
        read: impl FnOnce(Reading<'_, Self::Medium>) -> R + Send + 'static,
    ) -> impl Future<Output = Result<R>> + Send {
        T::read_apart(self, whose, read)
    }

    fn pledge(&self, moment: Deadline) -> impl Future<Output = Result<Deadline>> + Send {
        T::pledge(self, moment)
    }

    fn changed(&self, time: (Deadline, Deadline), pledged: Deadline) -> Result<History> {
        T::changed(self, time, pledged)
    }

    fn propose(&self, command: Command) -> impl Future<Output = Result<Outcome>> + Send {
        T::propose(self, command)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_watches::Watched;
    use std::collections::{BTreeMap, BTreeSet};
    use std::net::{Ipv4Addr, SocketAddr};
    use std::ops::Bound;
    use std::sync::Arc;

    use futures_util::FutureExt as _;
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_shard::{Reading, Shard, ShardState};
    use oleaph_storage::{Command, Deadline, KeyValue, Memory, Outcome, Version, WriteBatch};

    use super::{Duty, Members, Reads, Replicated, Route, Transaction};
    use crate::error::{Error, Result};
    use crate::fast::FastPath;
    use crate::node::{NodeId, Peer};

    fn peer(id: u8) -> Peer {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [id; 32]).verifying_key();
        Peer::new(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7000), key)
    }

    /// Node 3, a voter, and node 4, a learner, set at position 5.
    fn members() -> Members {
        let voters = BTreeSet::from([NodeId::new(3)]);
        let peers = BTreeMap::from([(NodeId::new(3), peer(3)), (NodeId::new(4), peer(4))]);
        Members::new(voters, peers, 5)
    }

    /// A replica on node 3 that leads the whole key space.
    struct Fixed;

    /// A transaction that reads nothing and commits at version 7.
    struct Empty;

    impl Transaction for Empty {
        fn get(&mut self, _key: &[u8]) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn range(&mut self, _start: Bound<&[u8]>, _end: Bound<&[u8]>) -> Result<Vec<KeyValue>> {
            Ok(Vec::new())
        }

        fn put(&mut self, _key: impl Into<Vec<u8>>, _value: impl Into<Vec<u8>>) {}

        fn delete(&mut self, _key: impl Into<Vec<u8>>) {}

        async fn commit(self) -> Result<Version> {
            Ok(Version::new(7))
        }
    }

    impl FastPath for Fixed {}

    impl Watched for Fixed {}

    impl Replicated for Fixed {
        type Medium = Memory;
        type Txn<'replica> = Empty;

        fn node(&self) -> NodeId {
            NodeId::new(3)
        }

        fn moment(&self) -> Deadline {
            Deadline::ZERO
        }

        fn shard(&self) -> Shard {
            Shard::first()
        }

        const READS: Reads = Reads::Linearizable;

        fn route(&self) -> Route {
            Route::Here
        }

        fn duty(&self) -> Duty {
            Duty::Mine
        }

        fn members(&self) -> Members {
            members()
        }

        async fn begin(&self) -> Result<Empty> {
            Ok(Empty)
        }

        async fn pledge(&self, moment: Deadline) -> Result<Deadline> {
            Ok(moment.before())
        }

        async fn propose(&self, _command: Command) -> Result<Outcome> {
            Ok(Outcome::Committed(Version::new(9)))
        }

        async fn read<R: Send>(
            &self,
            read: impl FnOnce(Reading<'_, Memory>) -> R + Send,
        ) -> Result<R> {
            Ok(read(Reading::from(&ShardState::default())))
        }
    }

    #[test]
    fn a_route_names_whom_to_ask_first() {
        let here = NodeId::new(3);
        assert_eq!(Route::Here.node(here), Some(here), "here");
        let leader = NodeId::new(2);
        assert_eq!(Route::Leader(leader).node(here), Some(leader), "leader");
        assert_eq!(Route::Unknown.node(here), None, "nobody yet");
    }

    #[test]
    fn members_tell_voters_from_learners() {
        let members = members();
        assert!(members.votes(NodeId::new(3)), "a voter");
        assert!(!members.votes(NodeId::new(4)), "a learner");
        assert_eq!(members.peer(NodeId::new(4)), Some(&peer(4)), "its peer");
        assert_eq!(members.peer(NodeId::new(5)), None, "a stranger");
        let ids: Vec<u64> = members.peers().map(|(id, _)| id.get()).collect();
        assert_eq!(ids, [3, 4], "every member");
        assert_eq!(members.position(), 5, "where it was set");
    }

    #[test]
    fn a_shared_replica_is_the_replica() {
        let shared = Arc::new(Fixed);
        assert_eq!(shared.node(), NodeId::new(3), "node");
        assert_eq!(shared.shard(), Shard::first(), "shard");
        assert_eq!(shared.route(), Route::Here, "route");
        assert_eq!(shared.duty(), Duty::Mine, "duty");
        assert_eq!(
            <Arc<Fixed> as Replicated>::READS,
            Reads::Linearizable,
            "reads"
        );
        assert_eq!(shared.members(), members(), "members");
        let read = shared
            .read(|state| state.kv().version())
            .now_or_never()
            .unwrap();
        assert_eq!(read.unwrap(), Version::ZERO, "read");
        let pledged = shared
            .pledge(Deadline::from_millis(4))
            .now_or_never()
            .unwrap();
        assert_eq!(
            pledged.unwrap(),
            Deadline::from_millis(4).before(),
            "pledge"
        );
        let proposed = shared
            .propose(Command::Kv(WriteBatch::new().put("k", "v")))
            .now_or_never()
            .unwrap();
        assert_eq!(
            proposed.unwrap(),
            Outcome::Committed(Version::new(9)),
            "propose"
        );
        let mut txn = shared.begin().now_or_never().unwrap().unwrap();
        assert_eq!(txn.get(b"k").unwrap(), None, "get");
        assert!(
            txn.range(Bound::Unbounded, Bound::Unbounded)
                .unwrap()
                .is_empty(),
            "range"
        );
        txn.put("k", "v");
        txn.delete("k");
        let committed = txn.commit().now_or_never().unwrap();
        assert_eq!(committed.unwrap(), Version::new(7), "commit");
    }

    #[test]
    fn errors_name_the_leader_or_an_abort() {
        let leader = Some(NodeId::new(2));
        let not_leader = Error::NotLeader { leader };
        assert_eq!(not_leader.redirect(), Some(leader), "not the leader");
        let discarded = Error::Discarded { leader: None };
        assert_eq!(discarded.redirect(), Some(None), "discarded");
        let failed = Error::Failed("stopped".into());
        assert_eq!(failed.redirect(), None, "no redirect");
        let abort = oleaph_storage::Abort::RolledBack(oleaph_storage::TxnId::new(1));
        let aborted = Error::Storage(oleaph_storage::Error::Aborted(abort));
        assert_eq!(aborted.redirect(), None, "no redirect either");
        let lost = Error::Lost { leader };
        assert_eq!(lost.redirect(), Some(leader), "lost");
        for (error, again, why) in [
            (&aborted, true, "an abort"),
            (&lost, true, "a lost write"),
            (&discarded, false, "a discarded write may commit"),
            (&not_leader, false, "not the leader"),
            (&failed, false, "failed"),
        ] {
            assert_eq!(error.may_run_again(), again, "{why}");
        }
    }
}
