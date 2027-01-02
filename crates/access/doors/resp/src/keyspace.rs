//! The keys the commands act on: one space of a cluster, reached as a
//! client reaches it.

use std::any::Any;
use std::future::{Future, ready};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_client::{
    Direct, Error, Indexed, Indexing, Mind, Page, Ranked, Ranking, Shards, Watched,
};
use oleaph_live::{Hears, Tidings};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_statements::{Language, Statements, Times};
use oleaph_storage::{
    Answer, Call, End, Interpreted, KeyValue, Quota, Script, Span, WriteBatch, group,
};

use crate::part;

mod cluster;
#[cfg(test)]
pub(crate) mod memory;

pub use self::cluster::{Cluster, Endpoint, Topology};

/// How commands are told of in the logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Telling {
    /// By their names alone.
    Names,
    /// With all that came with them, passwords apart.
    Values,
}

/// What minds a key for as long as this is kept.
pub type Minding = Box<dyn Any + Send + Sync>;

/// The keys of one space, as the commands need them. Each method
/// touches one shard where it can.
///
/// Those that read take a [`Quota`]: what comes to more is not gathered, but
/// refused with its size ([`Failure::TooMuch`]).
///
/// [`Failure::TooMuch`]: oleaph_storage::Failure::TooMuch
pub trait Keyspace: Sync {
    /// Notes that the command `name` ran on them so many `times`.
    fn ran(&self, _name: &'static str, _times: &Times) {}

    /// How the commands that run are to be told now.
    fn telling(&self) -> Telling {
        Telling::Names
    }

    /// The values of `keys`, in their order, each as of the newest version
    /// its shard applied.
    fn get_all(
        &self,
        keys: &[Vec<u8>],
        quota: Quota,
    ) -> impl Future<Output = Result<Vec<Option<Vec<u8>>>, Error>> + Send;

    /// Applies `batch`, all of it or none.
    fn write(&self, batch: WriteBatch) -> impl Future<Output = Result<(), Error>> + Send;

    /// Runs `script` where its keys are, on the values they hold then,
    /// all of it or none: what each operation answered.
    ///
    /// [`Error::Scattered`] when its keys are not all on one shard.
    fn run(
        &self,
        script: Script,
        quota: Quota,
    ) -> impl Future<Output = Result<Vec<Answer>, Error>> + Send;

    /// Runs `script` as [`Keyspace::run`] does, but only while `watched`
    /// stands: an error that [`Error::is_outdated`] when it does not.
    fn run_watching(
        &self,
        script: Script,
        watched: Watched,
        quota: Quota,
    ) -> impl Future<Output = Result<Vec<Answer>, Error>> + Send;

    /// `keys`, watched: a script run with [`Keyspace::run_watching`] them
    /// runs only if none was written after.
    ///
    /// [`Error::Scattered`] when they are not all on one shard.
    fn watch(
        &self,
        keys: &[Vec<u8>],
        quota: Quota,
    ) -> impl Future<Output = Result<Watched, Error>> + Send;

    /// Returns once one of `keys` holds a value, or once about `within`
    /// passed: what a client blocked on empty lists waits for before it
    /// tries again.
    ///
    /// [`Error::Scattered`] when they are not all on one shard.
    fn blocked(
        &self,
        keys: &[Vec<u8>],
        within: Duration,
    ) -> impl Future<Output = Result<(), Error>> + Send;

    /// The entries from `start` on, a page of them, and where the next
    /// page starts.
    fn page(&self, start: &[u8]) -> impl Future<Output = Result<Page, Error>> + Send;

    /// The entries of `span`, in key order, at one version of the shard
    /// that holds them all.
    fn range(
        &self,
        span: &Span,
        quota: Quota,
    ) -> impl Future<Output = Result<Vec<KeyValue>, Error>> + Send;

    /// What `ranking` finds in its sorted set, as of one version of the
    /// shard that holds it.
    fn rank(
        &self,
        ranking: &Ranking,
        quota: Quota,
    ) -> impl Future<Output = Result<Ranked, Error>> + Send;

    /// What `indexing` finds in its list, as of one version of the shard
    /// that holds it.
    fn index(
        &self,
        indexing: &Indexing,
        quota: Quota,
    ) -> impl Future<Output = Result<Indexed, Error>> + Send;

    /// Runs `call`, a script, where its slot is, as that shard applies
    /// it: what it replied, as its interpreter writes it.
    ///
    /// [`Error::Refused`] with [`Abort::Unscripted`] when the shard
    /// holds no body of its digest and the call carries none.
    ///
    /// [`Abort::Unscripted`]: oleaph_storage::Abort::Unscripted
    fn call(&self, call: Call) -> impl Future<Output = Result<Vec<u8>, Error>> + Send;

    /// Has `hears` told once when what the Redis key `name` holds may be
    /// another than it is to whoever reads it once this is done, for as long
    /// as what this gives is kept. `None` when nobody would tell.
    fn mind(
        &self,
        _name: &[u8],
        _hears: Weak<dyn Hears>,
    ) -> impl Future<Output = Option<Minding>> + Send {
        ready(None)
    }

    /// The shard that holds `key`, as far as the keyspace knows, or
    /// `None` when it cannot tell: commands of a pipeline that lie on
    /// different shards may go to them at once.
    fn shard(&self, key: &[u8]) -> Option<ShardId>;

    /// The cluster its gateway is a node of, as Redis Cluster clients see
    /// it: `None` when the gateway serves the keys as one Redis server.
    fn cluster(&self) -> Option<Arc<Cluster>> {
        None
    }

    /// The time since the Unix epoch that `TIME` replies: the clock of
    /// the machine, unless the keyspace runs where its shard applies.
    fn time(&self) -> Duration;
}

/// A space of the shards `S` reaches.
#[derive(Debug)]
pub struct OneSpace<S> {
    shards: S,
    space: SpaceId,
    topology: Option<Arc<Topology>>,
    /// Where the commands on it are counted, if anywhere.
    statements: Option<Arc<Statements>>,
    /// What tells of changes of them, if anything does.
    tidings: Option<Arc<Tidings<S>>>,
}

impl<S: Shards> OneSpace<S> {
    /// The keys of `space` of `shards`.
    #[must_use]
    pub const fn new(shards: S, space: SpaceId) -> Self {
        Self {
            shards,
            space,
            topology: None,
            statements: None,
            tidings: None,
        }
    }

    /// The keys, served by a gateway that is a node of the cluster
    /// `topology` shows, as a node of a Redis Cluster serves them.
    #[must_use]
    pub fn clustered(self, topology: Arc<Topology>) -> Self {
        Self {
            topology: Some(topology),
            ..self
        }
    }

    /// The keys, whose commands are counted in `statements`.
    #[must_use]
    pub fn counted(self, statements: Arc<Statements>) -> Self {
        Self {
            statements: Some(statements),
            ..self
        }
    }

    /// The keys, of whose changes clients that keep copies hear through
    /// `tidings`, as `CLIENT TRACKING` asks for it.
    #[must_use]
    pub fn told_by(self, tidings: Arc<Tidings<S>>) -> Self {
        Self {
            tidings: Some(tidings),
            ..self
        }
    }

    /// The shards.
    #[must_use]
    pub const fn shards(&self) -> &S {
        &self.shards
    }

    /// The shards, given back.
    #[must_use]
    pub fn into_shards(self) -> S {
        self.shards
    }

    const fn direct(&self) -> Direct<'_, S> {
        Direct::new(&self.shards)
    }
}

impl<S: Shards + Send> Keyspace for OneSpace<S> {
    fn ran(&self, name: &'static str, times: &Times) {
        if let Some(statements) = &self.statements {
            statements.count(self.space.get().into(), (Language::Redis, name), times);
        }
    }

    fn telling(&self) -> Telling {
        match &self.statements {
            Some(statements) if statements.reveals(self.space.get().into()) => Telling::Values,
            _ => Telling::Names,
        }
    }

    async fn get_all(&self, keys: &[Vec<u8>], quota: Quota) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.direct().within(quota).get_all(self.space, keys).await
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        self.direct().store(self.space, batch).await
    }

    async fn run(&self, script: Script, quota: Quota) -> Result<Vec<Answer>, Error> {
        self.direct().within(quota).run(self.space, script).await
    }

    async fn run_watching(
        &self,
        script: Script,
        watched: Watched,
        quota: Quota,
    ) -> Result<Vec<Answer>, Error> {
        self.direct()
            .within(quota)
            .run_watching(self.space, script, watched)
            .await
    }

    async fn watch(&self, keys: &[Vec<u8>], quota: Quota) -> Result<Watched, Error> {
        self.direct().within(quota).watch(self.space, keys).await
    }

    async fn blocked(&self, keys: &[Vec<u8>], within: Duration) -> Result<(), Error> {
        self.direct().wait(self.space, keys, within).await
    }

    async fn page(&self, start: &[u8]) -> Result<Page, Error> {
        self.direct().page(self.space, start).await
    }

    async fn range(&self, span: &Span, quota: Quota) -> Result<Vec<KeyValue>, Error> {
        self.direct().within(quota).range(self.space, span).await
    }

    async fn rank(&self, ranking: &Ranking, quota: Quota) -> Result<Ranked, Error> {
        self.direct().within(quota).rank(self.space, ranking).await
    }

    async fn index(&self, indexing: &Indexing, quota: Quota) -> Result<Indexed, Error> {
        self.direct()
            .within(quota)
            .index(self.space, indexing)
            .await
    }

    async fn call(&self, call: Call) -> Result<Vec<u8>, Error> {
        self.direct()
            .run_call(self.space, &call)
            .await
            .map(Interpreted::into_bytes)
    }

    async fn mind(&self, name: &[u8], hears: Weak<dyn Hears>) -> Option<Minding> {
        let tidings = self.tidings.as_ref()?;
        let begins = group::prefix(name);
        let span = Span::new(begins.clone(), End::Before(group::past(&begins)))?;
        // Whatever else it holds lives as long as one of these.
        let mind = Mind::new(span, part::kinds(name).to_vec());
        let minded = tidings.mind(self.space, mind, hears).await?;
        Some(Box::new(minded))
    }

    fn time(&self) -> Duration {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
    }

    fn shard(&self, key: &[u8]) -> Option<ShardId> {
        self.shards.locate(self.space, key)
    }

    fn cluster(&self) -> Option<Arc<Cluster>> {
        self.topology.as_ref().map(|topology| topology.get())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use oleaph_client::{Call, Reply, Shards};
    use oleaph_logs::{Limits, Logs};
    use oleaph_meta::Assurance;
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_statements::{Ended, Statements, Times};
    use oleaph_storage::{Deadline, Quota, TxnId};

    use super::{Keyspace as _, OneSpace, Telling};

    /// No shards.
    struct Nowhere;

    impl Shards for Nowhere {
        fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
            None
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            None
        }

        fn now(&self) -> Deadline {
            Deadline::ZERO
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn a_space_tells_the_time_of_the_machine() {
        // In November 2023, which every machine's clock is past.
        let past = Duration::from_secs(1_700_000_000);
        let time = OneSpace::new(Nowhere, SpaceId::DEFAULT).time();
        assert!(time > past, "{time:?}");
    }

    #[test]
    fn commands_are_told_with_their_values_only_while_the_space_is_to() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
        let statements = Arc::new(Statements::open(&dir.path().join("asked"), &logs).unwrap());
        let keys = OneSpace::new(Nowhere, SpaceId::DEFAULT);
        assert_eq!(keys.telling(), Telling::Names, "nothing is told of them");
        let keys = keys.counted(Arc::clone(&statements));
        assert_eq!(keys.telling(), Telling::Names);
        let space = SpaceId::DEFAULT.get().into();
        statements.reveal(space, Duration::from_secs(60), "ada");
        assert_eq!(keys.telling(), Telling::Values);
        let mut times = Times::none(Duration::from_millis(1));
        times.add(Ended::Answered(0));
        keys.ran("get", &times);
        let now = SystemTime::now();
        assert_eq!(statements.asked(space, now..=now).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_key_no_shard_holds_is_no_missing_one() {
        let keys = OneSpace::new(Nowhere, SpaceId::DEFAULT);
        let found = tokio::time::timeout(
            Duration::from_secs(60),
            keys.get_all(&[b"k".to_vec()], Quota::MOST),
        )
        .await;
        assert!(!matches!(found, Ok(Ok(_))), "{found:?}");
    }
}
