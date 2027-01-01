//! What the coordinator of a transaction needs of the shards: where a key
//! is, and a way to the leader of each.

pub(crate) mod fetching;
pub(crate) mod limits;
pub(crate) mod meets;
pub(crate) mod pauses;
pub(crate) mod reach;
pub(crate) mod results;
pub(crate) mod silent;
pub(crate) mod time;
pub(crate) mod turns;
pub(crate) mod untold;
pub(crate) mod voices;

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::future::Future;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{FastId, GivenUp, NodeId};
use oleaph_graph::Vgp;
use oleaph_meta::keepers::Layouts;
use oleaph_meta::{Assurance, Mix};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::group::{beside, partitions};
use oleaph_storage::{
    Abort, Allowance, AppName, Deadline, Editions, End, Outcome, Pauses, Searchable, Settling,
    Span, TxnId, Unsettled, Version,
};

use self::untold::Untold;
use self::voices::{Attended, Trusting, Voice};
use crate::remote::{Call, Judging, Live, Placed, Reply, Request};

/// The shards, as a client reaches them. [`Client`](crate::Client)
/// reaches them over the network; a simulation reaches its replicas
/// directly.
pub trait Shards: Sync {
    /// The shard that holds `key` of `space`, as far as this client
    /// knows, or `None` when it knows no shards of the space.
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId>;

    /// The graph partitions of `space`, each run of them with the
    /// shard that holds it, ascending, as [`Shards::parts`] finds them:
    /// empty when this client knows no shards of the space.
    fn partitions(&self, space: SpaceId) -> Vec<(RangeInclusive<Vgp>, ShardId)> {
        let end = End::Before(beside(Vgp::PAST).to_vec());
        let all = Span::new(beside(Vgp::FIRST), end);
        let parts = all.map(|all| self.parts(space, &all));
        let runs = parts.into_iter().flatten();
        runs.filter_map(|(part, shard)| Some((partitions(&part)?, shard)))
            .collect()
    }

    /// The shard [`Shards::locate`] names, with the keys it holds, as far
    /// as this client knows: `None` when it does not know them.
    fn located(&self, _space: SpaceId, _key: &[u8]) -> Option<Shard> {
        None
    }

    /// The parts of `span` that shards of `space` hold, ascending, each
    /// with its shard, as [`Shards::located`] finds them: what comes after a
    /// shard whose keys this client does not know counts as that shard's.
    fn parts(&self, space: SpaceId, span: &Span) -> Vec<(Span, ShardId)> {
        let mut parts = Vec::new();
        let mut rest = Some(span.clone());
        while let Some(left) = rest.take()
            && let Some(shard) = self.locate(space, left.start())
        {
            let held = self.located(space, left.start());
            let head = held.and_then(|held| held.keys().head(&left));
            let (part, after) = head.unwrap_or((left, None));
            parts.push((part, shard));
            rest = after;
        }
        parts
    }

    /// How `space` is kept, as far as this client knows, or `None`
    /// when it knows no such space.
    fn assurance(&self, space: SpaceId) -> Option<Assurance>;

    /// Every shard of every space, learned afresh.
    fn refresh(&self) -> impl Future<Output = Vec<Shard>> + Send;

    /// Every shard of `space`, learned afresh from whatever this client
    /// believes about it, by default what [`Shards::refresh`] asks: `None` when
    /// it knows no such space, or that did not tell.
    fn refresh_of(&self, space: SpaceId) -> impl Future<Output = Option<Vec<Shard>>> + Send {
        let all = self.refresh();
        async move {
            let mut shards = all.await;
            shards.retain(|shard| shard.space() == space);
            (!shards.is_empty()).then_some(shards)
        }
    }

    /// The shard that others know by its own id, of the one that this client
    /// routes by `shard`: it is another where the client gave a space of a
    /// shared shard an id that no one else knows.
    fn known_as(&self, shard: ShardId) -> ShardId {
        shard
    }

    /// Makes `call` on the leader of `shard`, following the leaders that
    /// replicas name: the leader's reply, or `None` when no leader
    /// answered in time.
    fn call(&self, shard: ShardId, call: Call) -> impl Future<Output = Option<Reply>> + Send;

    /// Makes `live`, a read whose answer is to be kept up to date, on `shard`:
    /// what it came to, by the word of those that `trusting` names, or `None`
    /// when too few of them answered in time. Of all that applied, a member
    /// that knows less of the shard than this client saw tells that it may lack
    /// some.
    fn attend(
        &self,
        shard: ShardId,
        live: Live,
        trusting: Trusting<'_>,
    ) -> impl Future<Output = Option<Attended>> + Send {
        let voice = match trusting {
            Trusting::Shard(_) => Some(Voice::Leader),
            Trusting::Member(node) => Some(Voice::Member(node)),
            Trusting::Beside => None,
        };
        async move {
            let call = Call::Live(Box::new(live));
            let voice = voice?;
            let reply = match voice {
                Voice::Leader => self.call(shard, call).await?,
                Voice::Member(node) => self.ask_one(node, Request::Shard(shard, call)).await?,
            };
            Some(Attended::of(voice, reply))
        }
    }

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
    /// other write has, when its space takes writes on the fast path:
    /// `None` when it does not, or this client does not know.
    fn fast(&self, _shard: ShardId) -> Option<Witnesses> {
        None
    }

    /// The nodes that hold a replica of `shard`, as far as this client
    /// knows: `None` when it does not know.
    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        None
    }

    /// Makes `request` on `node` alone, following no leader it names: its
    /// reply, or `None` when it did not answer in time, or keeps no replica
    /// of the shard asked, as far as this client knows. A call on a shard is
    /// for its replica there, and what concerns a chunk of a space is
    /// for any node.
    fn ask_one(
        &self,
        _node: NodeId,
        _request: Request,
    ) -> impl Future<Output = Option<Reply>> + Send {
        async { None }
    }

    /// Who is to keep which piece of the chunks of crash fault tolerant
    /// spaces, as far as this client knows: no one, unless it learned
    /// that there are keepers.
    fn layouts(&self) -> Arc<Layouts> {
        Arc::default()
    }

    /// Every node this client knows.
    fn nodes(&self) -> BTreeSet<NodeId> {
        BTreeSet::new()
    }

    /// The node that this client is in, if it is in one.
    fn inside(&self) -> Option<NodeId> {
        None
    }

    /// What the replica of `shard` beside this client says that `query`, a
    /// [`Call::Query`], comes to, which no other member confirms: `None` when
    /// there is none beside it, or it has no reply to it.
    fn alone(&self, _shard: ShardId, _query: &Call) -> impl Future<Output = Option<Reply>> + Send {
        async { None }
    }

    /// The shard `shard` and the newest version of it that the replica beside
    /// this client applied, as it says: `None` when there is none beside it.
    fn applied(&self, _shard: ShardId) -> impl Future<Output = Option<(Shard, Version)>> + Send {
        async { None }
    }

    /// Hears how the write on the fast path `write` [`Shards::fast`] gave
    /// ended: the writes it carried as given up on are no longer needed
    /// once it applied, and the write itself is given up on if its writer
    /// did not learn whether it applies.
    fn finished(&self, _write: &Witnesses, _end: Ended) {}

    /// How `space` is searchable, as far as this client knows: `None`
    /// when it does not know.
    fn searchable(&self, _space: SpaceId) -> Option<Searchable> {
        None
    }

    /// The versions of `app` that `space`, which installed it, keeps, and
    /// what a call may use there, as far as this client knows: `None`
    /// when it knows of no such app.
    fn installed(&self, _space: SpaceId, _app: &AppName) -> Option<(Editions, Allowance)> {
        None
    }

    /// What nobody may ask `app` of `space` for a while, as far as this client
    /// knows.
    fn paused(&self, _space: SpaceId, _app: &AppName) -> Pauses {
        Pauses::NONE
    }

    /// The shards this client has yet to tell of the transactions it
    /// committed: `None` when it tells them before it goes on.
    fn untold(&self) -> Option<&Untold> {
        None
    }

    /// Where the vertices go that a run of a call adds: the first, or one
    /// after another was `refused`, by how that one's went and why it was. A
    /// client spreads them for a while once one was outrun.
    fn settling(&self, refused: Option<(Settling, &Abort)>) -> Settling {
        Settling::after(refused)
    }

    /// The shards as what runs apart from the caller, and may outlive it,
    /// reaches them: `None` unless they are shared (an [`Arc`]).
    fn shared(&self) -> Option<impl Shards + Send + 'static> {
        None::<Infallible>
    }

    /// Has a node that runs a judge order `judging`'s passages: as the
    /// first judge that answered placed them, best first, or `None` when
    /// no judge did.
    fn judge(&self, _judging: &Judging) -> impl Future<Output = Option<Vec<Placed>>> + Send {
        async { None }
    }
}

/// Shards shared, as when several spaces are reached through one
/// client.
impl<S: Shards + Send + 'static> Shards for Arc<S> {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        S::locate(self, space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        S::located(self, space, key)
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        S::assurance(self, space)
    }

    fn refresh(&self) -> impl Future<Output = Vec<Shard>> + Send {
        S::refresh(self)
    }

    fn refresh_of(&self, space: SpaceId) -> impl Future<Output = Option<Vec<Shard>>> + Send {
        S::refresh_of(self, space)
    }

    fn known_as(&self, shard: ShardId) -> ShardId {
        S::known_as(self, shard)
    }

    fn call(&self, shard: ShardId, call: Call) -> impl Future<Output = Option<Reply>> + Send {
        S::call(self, shard, call)
    }

    fn attend(
        &self,
        shard: ShardId,
        live: Live,
        trusting: Trusting<'_>,
    ) -> impl Future<Output = Option<Attended>> + Send {
        S::attend(self, shard, live, trusting)
    }

    fn now(&self) -> Deadline {
        S::now(self)
    }

    fn pause(&self, length: Duration) -> impl Future<Output = ()> + Send {
        S::pause(self, length)
    }

    fn next_txn(&self) -> TxnId {
        S::next_txn(self)
    }

    fn fast(&self, shard: ShardId) -> Option<Witnesses> {
        S::fast(self, shard)
    }

    fn holders(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        S::holders(self, shard)
    }

    fn ask_one(
        &self,
        node: NodeId,
        request: Request,
    ) -> impl Future<Output = Option<Reply>> + Send {
        S::ask_one(self, node, request)
    }

    fn layouts(&self) -> Arc<Layouts> {
        S::layouts(self)
    }

    fn nodes(&self) -> BTreeSet<NodeId> {
        S::nodes(self)
    }

    fn inside(&self) -> Option<NodeId> {
        S::inside(self)
    }

    fn alone(&self, shard: ShardId, query: &Call) -> impl Future<Output = Option<Reply>> + Send {
        S::alone(self, shard, query)
    }

    fn applied(&self, shard: ShardId) -> impl Future<Output = Option<(Shard, Version)>> + Send {
        S::applied(self, shard)
    }

    fn finished(&self, write: &Witnesses, end: Ended) {
        S::finished(self, write, end);
    }

    fn searchable(&self, space: SpaceId) -> Option<Searchable> {
        S::searchable(self, space)
    }

    fn installed(&self, space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        S::installed(self, space, app)
    }

    fn paused(&self, space: SpaceId, app: &AppName) -> Pauses {
        S::paused(self, space, app)
    }

    fn judge(&self, judging: &Judging) -> impl Future<Output = Option<Vec<Placed>>> + Send {
        S::judge(self, judging)
    }

    fn untold(&self) -> Option<&Untold> {
        S::untold(self)
    }

    fn settling(&self, refused: Option<(Settling, &Abort)>) -> Settling {
        S::settling(self, refused)
    }

    fn shared(&self) -> Option<impl Shards + Send + 'static> {
        Some(Self::clone(self))
    }
}

/// No shards at all: those of a client that shares none.
#[expect(
    clippy::uninhabited_references,
    reason = "there is no such client to call these on"
)]
impl Shards for Infallible {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        match *self {}
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        match *self {}
    }

    async fn refresh(&self) -> Vec<Shard> {
        match *self {}
    }

    async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
        match *self {}
    }

    fn now(&self) -> Deadline {
        match *self {}
    }

    fn next_txn(&self) -> TxnId {
        match *self {}
    }
}

/// How a write on the fast path ended, as its writer heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ended {
    /// It applied, or the leader appended it and it is done.
    Applied,
    /// Its writer gave up on it: it may or may not apply.
    GaveUp,
}

/// A write on the fast path, about to go: its id, the writes of its
/// gateway given up on before it, and the replicas it goes to as a
/// witness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Witnesses {
    id: FastId,
    given_up: GivenUp,
    replicas: BTreeSet<NodeId>,
}

impl Witnesses {
    /// The write `id`, to go to `replicas`, once its gateway had `given_up` on
    /// others.
    #[must_use]
    pub const fn new(id: FastId, replicas: BTreeSet<NodeId>, given_up: GivenUp) -> Self {
        Self {
            id,
            given_up,
            replicas,
        }
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> FastId {
        self.id
    }

    /// The writes of its gateway given up on before it.
    #[must_use]
    pub const fn given_up(&self) -> &GivenUp {
        &self.given_up
    }

    /// The replicas it goes to as a witness.
    #[must_use]
    pub const fn replicas(&self) -> &BTreeSet<NodeId> {
        &self.replicas
    }
}

/// Why a step of a transaction failed. The transaction should be dropped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// No leader of the shard answered in time.
    #[error("no leader answered")]
    Unanswered,
    /// A judged search found passages, and no node that runs a judge
    /// ordered them: none runs one, or none answered.
    #[error("no judge answered")]
    Unjudged,
    /// The client knows no shards of the space: there is no such
    /// space, or not yet.
    #[error("no shards of {0} are known")]
    Unmapped(SpaceId),
    /// The space is crash fault tolerant: its meta shard records what
    /// it installs, and its nodes install it.
    #[error("what {0} installs, its cluster's console tells")]
    Recorded(SpaceId),
    /// The transaction would span two spaces of different assurances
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
    /// The shard could not read as of a moment: not yet, or not any more.
    #[error(transparent)]
    Unsettled(Unsettled),
    /// A write may or may not have applied: no leader answered once it
    /// was sent, or a new leader dropped it from the log.
    #[error("the write may or may not have applied")]
    Uncertain,
    /// Other writes to what the command read came first, every time it
    /// tried.
    #[error("other writes came first")]
    Contended,
    /// A query that changes the graph read more than the shards check
    /// again as they commit it.
    #[error("the query reads more than a change may depend on")]
    Overread,
    /// The command, or the part of the transaction on one shard, is longer
    /// than one entry of the shard's log may be: 64 MiB. It wrote nothing.
    #[error("the transaction is too large")]
    TooLarge,
    /// The shard failed, or answered what the call does not expect.
    #[error("failed: {0}")]
    Failed(String),
    /// The keys of a script lie on several shards, and a script runs on
    /// one.
    #[error("the script's keys lie on several shards")]
    Scattered,
    /// Keys a script watched lie on another shard than they were watched
    /// on, so that nothing tells whether they changed since.
    #[error("the keys watched moved to another shard")]
    Outdated,
    /// Fewer replicas of the shard than it takes said they hold a chunk.
    #[error("{held} replicas hold the chunk, and it takes {needed}")]
    Unheld {
        /// How many said they hold it.
        held: usize,
        /// How many it takes.
        needed: usize,
    },
}

impl Error {
    /// Whether it says that what a script watched does not stand any more:
    /// a read of the keys again may.
    #[must_use]
    pub const fn is_outdated(&self) -> bool {
        matches!(self, Self::Outdated | Self::Refused(Abort::Watched(_)))
    }

    /// The error a reply stands for, when it is not the one expected.
    pub(crate) fn of(reply: Reply) -> Self {
        match reply {
            Reply::Misrouted(shard) => Self::Misrouted(Box::new(shard)),
            Reply::Refused(abort) | Reply::Applied(Outcome::Aborted(abort)) => Self::Refused(abort),
            Reply::Unsettled(unsettled) => Self::Unsettled(unsettled),
            Reply::TooLarge => Self::TooLarge,
            Reply::Failed(failed) => Self::Failed(failed),
            other @ (Reply::Map { .. }
            | Reply::Begun { .. }
            | Reply::Value(_)
            | Reply::Values(..)
            | Reply::Entries(_)
            | Reply::Ranked(_)
            | Reply::Indexed(_)
            | Reply::Slice(_)
            | Reply::Graph(_)
            | Reply::AsOf(_)
            | Reply::Moved(_)
            | Reply::History(_)
            | Reply::Beside(..)
            | Reply::Fate(_)
            | Reply::Locked(_)
            | Reply::Found(..)
            | Reply::Worded(_)
            | Reply::Judged(_)
            | Reply::Routed(_)
            | Reply::Procedures(_)
            | Reply::Face(..)
            | Reply::Editions(..)
            | Reply::Rollout(_)
            | Reply::Told(_)
            | Reply::Stopped(_)
            | Reply::Grasped(_)
            | Reply::Readiness(_)
            | Reply::Parted(_)
            | Reply::Noted(_)
            | Reply::Ran(_)
            | Reply::Rehearsed(_)
            | Reply::Held(_)
            | Reply::Shares(_)
            | Reply::Proof(_)
            | Reply::Parcel(_)
            | Reply::Digests(_)
            | Reply::Applied(_)
            | Reply::NotLeader(_)
            | Reply::Discarded(_)
            | Reply::NoReplica
            | Reply::Status(_)
            | Reply::Statuses(_)
            | Reply::Certified(_)
            | Reply::Uncertified
            | Reply::Listed(_)
            | Reply::Successions(_)
            | Reply::Reshaped(_)
            | Reply::Appended { .. }
            | Reply::Witnessed(_)) => Self::Failed(format!("unexpected reply {other:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::Duration;

    use futures_util::FutureExt as _;
    use oleaph_consensus::{FastId, GivenUp, NodeId};
    use oleaph_meta::Assurance;
    use oleaph_meta::keepers::Layouts;
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{Abort, Deadline, Quota, Settling, Stale, TxnId, Version};
    use parking_lot::Mutex;

    use super::untold::Untold;
    use super::{Ended, Error, Shards, Witnesses};
    use crate::remote::{Call, Reply, Request};

    #[test]
    fn only_what_a_watch_says_changed_is_outdated() {
        let (key, version) = (b"k".to_vec(), Version::ZERO);
        let watched = Abort::Watched(Stale::Written { key, version });
        for error in [Error::Outdated, Error::Refused(watched)] {
            assert!(error.is_outdated(), "{error}");
        }
        for error in [
            Error::Unanswered,
            Error::Refused(Abort::Fenced(TxnId::new(1))),
        ] {
            assert!(!error.is_outdated(), "{error}");
        }
    }

    /// Shards that note each method called on them, and answer with
    /// what no default would.
    #[derive(Debug)]
    struct Noted(Mutex<Vec<&'static str>>, Untold);

    impl Noted {
        fn note(&self, method: &'static str) {
            self.0.lock().push(method);
        }
    }

    fn witnesses() -> Witnesses {
        Witnesses::new(
            FastId::new(9, 1),
            BTreeSet::from([NodeId::new(2)]),
            GivenUp::default(),
        )
    }

    impl Shards for Noted {
        fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
            self.note("locate");
            Some(ShardId::new(3))
        }

        fn located(&self, space: SpaceId, _key: &[u8]) -> Option<Shard> {
            self.note("located");
            Some(Shard::whole(space, ShardId::new(3)))
        }

        fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
            self.note("assurance");
            Some(Assurance::Cft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            self.note("refresh");
            vec![Shard::whole(SpaceId::DEFAULT, ShardId::FIRST)]
        }

        async fn refresh_of(&self, space: SpaceId) -> Option<Vec<Shard>> {
            self.note("refresh_of");
            let halves = [1, 2].map(|id| Shard::whole(space, ShardId::new(id)));
            Some(halves.into())
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            self.note("call");
            Some(Reply::NoReplica)
        }

        fn now(&self) -> Deadline {
            self.note("now");
            Deadline::from_millis(100)
        }

        async fn pause(&self, _length: Duration) {
            self.note("pause");
        }

        fn next_txn(&self) -> TxnId {
            self.note("next_txn");
            TxnId::new(5)
        }

        fn fast(&self, _shard: ShardId) -> Option<Witnesses> {
            self.note("fast");
            Some(witnesses())
        }

        fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
            self.note("holders");
            Some(BTreeSet::from([NodeId::new(2)]))
        }

        async fn ask_one(&self, _node: NodeId, _request: Request) -> Option<Reply> {
            self.note("ask_one");
            Some(Reply::NoReplica)
        }

        fn layouts(&self) -> Arc<Layouts> {
            self.note("layouts");
            Arc::default()
        }

        fn nodes(&self) -> BTreeSet<NodeId> {
            self.note("nodes");
            BTreeSet::from([NodeId::new(4)])
        }

        fn inside(&self) -> Option<NodeId> {
            self.note("inside");
            Some(NodeId::new(4))
        }

        fn finished(&self, _write: &Witnesses, _end: Ended) {
            self.note("finished");
        }

        fn untold(&self) -> Option<&Untold> {
            self.note("untold");
            Some(&self.1)
        }

        fn settling(&self, _refused: Option<(Settling, &Abort)>) -> Settling {
            self.note("settling");
            Settling::Apart
        }
    }

    #[test]
    fn shared_shards_are_the_shards_they_share() {
        let noted = Arc::new(Noted(Mutex::default(), Untold::new(Err)));
        let (space, shard) = (SpaceId::DEFAULT, ShardId::FIRST);
        let call = || Call::Latest(Vec::new(), Quota::MOST);
        assert_eq!(noted.locate(space, b"k"), Some(ShardId::new(3)));
        let located = noted.located(space, b"k").map(|held| held.id());
        assert_eq!(located, Some(ShardId::new(3)));
        assert_eq!(noted.assurance(space), Some(Assurance::Cft));
        assert_eq!(noted.refresh().now_or_never().map(|all| all.len()), Some(1));
        let of = noted.refresh_of(space).now_or_never();
        assert_eq!(of.flatten().map(|all| all.len()), Some(2));
        assert_eq!(
            noted.call(shard, call()).now_or_never(),
            Some(Some(Reply::NoReplica))
        );
        assert_eq!(noted.now(), Deadline::from_millis(100));
        assert_eq!(noted.pause(Duration::ZERO).now_or_never(), Some(()));
        assert_eq!(noted.next_txn(), TxnId::new(5));
        assert_eq!(
            noted.fast(shard).map(|fast| fast.id()),
            Some(witnesses().id())
        );
        assert_eq!(noted.holders(shard).map(|nodes| nodes.len()), Some(1));
        assert_eq!(*noted.layouts(), Layouts::default());
        assert_eq!(noted.nodes(), BTreeSet::from([NodeId::new(4)]));
        assert_eq!(noted.inside(), Some(NodeId::new(4)));
        let on = Request::Shard(shard, call());
        let said = noted.ask_one(NodeId::new(2), on).now_or_never();
        assert_eq!(said, Some(Some(Reply::NoReplica)));
        noted.finished(&witnesses(), Ended::Applied);
        assert!(noted.untold().is_some());
        assert_eq!(noted.settling(None), Settling::Apart);
        let told = noted.shared().map(|shards| shards.now());
        assert_eq!(told, Some(Deadline::from_millis(100)));
        assert_eq!(
            *noted.0.lock(),
            [
                "locate",
                "located",
                "assurance",
                "refresh",
                "refresh_of",
                "call",
                "now",
                "pause",
                "next_txn",
                "fast",
                "holders",
                "layouts",
                "nodes",
                "inside",
                "ask_one",
                "finished",
                "untold",
                "settling",
                "now",
            ]
        );
    }
}
