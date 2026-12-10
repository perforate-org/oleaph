//! What the coordinator of a transaction needs of the shards: where a key
//! is, and a way to the leader of each.

use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

use oleaph_consensus::{FastId, NodeId};
use oleaph_meta::{Assurance, Mix};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Abort, Deadline, TxnId};

use crate::remote::{Call, Reply};

/// The shards, as a client reaches them. [`Client`](crate::Client)
/// reaches them over the network; a simulation reaches its replicas
/// directly.
pub trait Shards: Sync {
    /// The shard that holds `key` of `namespace`, as far as this client
    /// knows, or `None` when it knows no shards of the namespace.
    fn locate(&self, namespace: NamespaceId, key: &[u8]) -> Option<ShardId>;

    /// How `namespace` is kept, as far as this client knows, or `None`
    /// when it knows no such namespace.
    fn assurance(&self, namespace: NamespaceId) -> Option<Assurance>;

    /// Every shard of every namespace, learned afresh.
    fn refresh(&self) -> impl Future<Output = Vec<Shard>> + Send;

    /// Makes `call` on the leader of `shard`, following the leaders that
    /// replicas name: the leader's reply, or `None` when no leader
    /// answered in time.
    fn call(&self, shard: ShardId, call: Call) -> impl Future<Output = Option<Reply>> + Send;

    /// Now, on the clock that coordinators share.
    fn now(&self) -> Deadline;

    /// Waits `length`, as a coordinator does before it asks again. Not at
    /// all, unless the shards keep a clock that runs.
    fn pause(&self, _length: Duration) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// An id that no other transaction has.
    fn next_txn(&self) -> TxnId;

    /// Where a write on the fast path to `shard` goes, with an id no
    /// other write has, when its namespace takes writes on the fast path:
    /// `None` when it does not, or this client does not know.
    fn fast(&self, _shard: ShardId) -> Option<Witnesses> {
        None
    }

    /// Makes `call` on the replica of `shard` on `node` alone, following
    /// no leader it names: its reply, or `None` when it did not answer in
    /// time.
    fn call_on(
        &self,
        _shard: ShardId,
        _node: NodeId,
        _call: Call,
    ) -> impl Future<Output = Option<Reply>> + Send {
        async { None }
    }
}

/// A write on the fast path, about to go: its id, and the replicas it
/// goes to as a witness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Witnesses {
    id: FastId,
    replicas: BTreeSet<NodeId>,
}

impl Witnesses {
    /// The write `id`, to go to `replicas`.
    #[must_use]
    pub const fn new(id: FastId, replicas: BTreeSet<NodeId>) -> Self {
        Self { id, replicas }
    }

    /// Its id and the replicas.
    #[must_use]
    pub fn into_parts(self) -> (FastId, BTreeSet<NodeId>) {
        (self.id, self.replicas)
    }
}

/// Why a step of a transaction failed. The transaction should be dropped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// No leader of the shard answered in time.
    #[error("no leader answered")]
    Unanswered,
    /// The client knows no shards of the namespace: there is no such
    /// namespace, or not yet.
    #[error("no shards of {0} are known")]
    Unmapped(NamespaceId),
    /// The transaction would span two namespaces of different assurances
    /// that have no leave to mix.
    #[error("{0} are not given leave to mix in one transaction")]
    Unmixed(Mix),
    /// The shard does not hold the key: it split.
    #[error("shard {} does not hold the key", .0.id())]
    Misrouted(Box<Shard>),
    /// The shard could not read: the version is forgotten or ahead of
    /// it, or a lock is in the way.
    #[error("refused: {0}")]
    Refused(Abort),
    /// A write may or may not have applied: no leader answered once it
    /// was sent, or a new leader dropped it from the log.
    #[error("the write may or may not have applied")]
    Uncertain,
    /// Other writes to what the command read came first, every time it
    /// tried.
    #[error("other writes came first")]
    Contended,
    /// The shard failed, or answered what the call does not expect.
    #[error("failed: {0}")]
    Failed(String),
    /// The keys of a script lie on several shards, and a script runs on
    /// one.
    #[error("the script's keys lie on several shards")]
    Scattered,
}

impl Error {
    /// The error a reply stands for, when it is not the one expected.
    pub(crate) fn of(reply: Reply) -> Self {
        match reply {
            Reply::Misrouted(shard) => Self::Misrouted(Box::new(shard)),
            Reply::Refused(abort) => Self::Refused(abort),
            Reply::Failed(failed) => Self::Failed(failed),
            other @ (Reply::Map { .. }
            | Reply::Begun { .. }
            | Reply::Value(_)
            | Reply::Values(_)
            | Reply::Entries(_)
            | Reply::Parcel(_)
            | Reply::Digests(_)
            | Reply::Applied(_)
            | Reply::NotLeader(_)
            | Reply::Discarded(_)
            | Reply::NoReplica
            | Reply::Status(_)
            | Reply::Certified(_)
            | Reply::Uncertified
            | Reply::Vouchers(_)
            | Reply::Listed(_)
            | Reply::Successions(_)
            | Reply::Divided(_)
            | Reply::Appended { .. }
            | Reply::Witnessed(_)) => Self::Failed(format!("unexpected reply {other:?}")),
        }
    }
}
