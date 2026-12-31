//! The shards, as one question reads them whose answer is to be kept.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{AsOf, Call, Findings, Look, Read, Reply, Request, Shards, Sight, What};
use oleaph_consensus::NodeId;
use oleaph_graph::GraphRead;
use oleaph_meta::Assurance;
use oleaph_meta::keepers::Layouts;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Allowance, AppName, Command, Deadline, Editions, Pauses, Quota, Searchable, Settling,
    TxnId, Version,
};
use oleaph_watches::Placed;
use parking_lot::Mutex;

use crate::ear::Bell;
use crate::ears::{Ears, Watch};

/// The shards that some ears hear from, all as of one moment: what is read is
/// watched from then on.
///
/// What cannot be read as of a moment is read as it is. Nobody watches that:
/// whoever asked is to ask again after a while.
#[derive(Debug)]
pub struct Listening<'ears, S> {
    shards: &'ears S,
    ears: &'ears Ears,
    moment: Deadline,
    bell: Arc<Bell>,
    noted: Mutex<Noted>,
}

/// What an answer rests on.
#[derive(Debug, Default)]
pub(crate) struct Noted {
    watches: Vec<Watch>,
    /// The first moment at which some of what was found is gone, though
    /// nothing changes.
    until: Option<Deadline>,
    /// Whether all of it is watched.
    watched: Watched,
}

impl Noted {
    /// What is watched, whether that is all, and the first moment at which
    /// some of what was found is gone though nothing changes.
    pub(crate) fn into_parts(self) -> (Vec<Watch>, Watched, Option<Deadline>) {
        (self.watches, self.watched, self.until)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Watched {
    #[default]
    All,
    /// Some of it may change unheard.
    Some,
}

impl<'ears, S: Shards> Listening<'ears, S> {
    /// `shards`, which `ears` hear from, as of `moment`. A change rings `bell`.
    pub(crate) fn new(
        (shards, ears): (&'ears S, &'ears Ears),
        moment: Deadline,
        bell: &Arc<Bell>,
    ) -> Self {
        Self {
            shards,
            ears,
            moment,
            bell: Arc::clone(bell),
            noted: Mutex::default(),
        }
    }

    /// What was read.
    pub(crate) fn into_noted(self) -> Noted {
        self.noted.into_inner()
    }

    /// Notes that something was read that nobody watches.
    fn unwatched(&self) {
        self.noted.lock().watched = Watched::Some;
    }

    /// What `read` comes to on `shard`, which is watched from then on.
    async fn read(&self, shard: ShardId, read: Read) -> Option<Reply> {
        let (watch, reply) = self.ears.read(self.shards, (shard, read), &self.bell).await;
        let reply = reply?;
        // One that found nothing out says why.
        let Reply::Told(told) = reply else {
            return Some(reply);
        };
        let (reign, what) = told.into_parts();
        let What::Kept(kept) = what else {
            return Some(Reply::Failed(
                "the leader told of something else".to_owned(),
            ));
        };
        self.until(kept.until);
        match kept.placed {
            Placed::Watching => {
                watch.placed(reign);
                self.noted.lock().watches.push(watch);
            }
            Placed::Changed => {
                watch.changed();
                self.noted.lock().watches.push(watch);
            }
            Placed::Full | _ => self.unwatched(),
        }
        Some(match kept.findings {
            Findings::Sights(sights) => Reply::AsOf(sights),
            Findings::Outcome(outcome) => Reply::Applied(outcome),
            _ => Reply::Failed("the leader found something else".to_owned()),
        })
    }

    /// What `looks` find on `shard`, or why they find nothing.
    async fn look(&self, shard: ShardId, looks: Vec<Look>) -> Option<Result<Vec<Sight>, Reply>> {
        let read = Read::Looks(AsOf::new(self.moment, looks));
        let reply = self.read(shard, read).await?;
        Some(if let Reply::AsOf(sights) = reply {
            Ok(sights)
        } else {
            Err(reply)
        })
    }

    fn until(&self, until: Option<Deadline>) {
        let mut noted = self.noted.lock();
        noted.until = [noted.until, until].into_iter().flatten().min();
    }

    /// The values of `keys` on `shard`, as [`Call::Latest`] asks for them.
    async fn latest(&self, shard: ShardId, keys: Vec<Vec<u8>>, quota: Quota) -> Option<Reply> {
        let looks = keys.into_iter().map(Look::Value).collect();
        let sights = match self.look(shard, looks).await? {
            Ok(sights) => sights,
            Err(reply) => return Some(reply),
        };
        let mut values = quota.gather();
        for sight in sights {
            let Sight::Value(value) = sight else {
                return Some(Reply::Failed("a value for each key".to_owned()));
            };
            values.add(value.as_ref().map_or(0, Vec::len), || value);
        }
        Some(match values.all() {
            Ok(values) => Reply::Values(Version::ZERO, values),
            Err(failure) => Reply::Refused(Abort::Failed(failure)),
        })
    }

    /// What `read` finds on `shard`, as [`Call::LatestGraph`] asks for it.
    async fn latest_graph(&self, shard: ShardId, read: GraphRead) -> Option<Reply> {
        let sights = match self.look(shard, vec![Look::Vertex(read)]).await? {
            Ok(sights) => sights,
            Err(reply) => return Some(reply),
        };
        Some(match sights.into_iter().next() {
            Some(Sight::Vertex(finding)) => Reply::Graph(finding),
            _ => Reply::Failed("what a read of a vertex finds".to_owned()),
        })
    }
}

/// Whether what `call` asks does not change unheard. What an app is changes
/// only as the shard says that all did, and the locks in the way change
/// nothing.
const fn tells_beside(call: &Call) -> bool {
    matches!(
        call,
        Call::Propose(_)
            | Call::Fate(_)
            | Call::Locked(_)
            | Call::Face(_)
            | Call::Editions(_)
            | Call::Rollout(_)
            | Call::Readiness(_)
    )
}

impl<S: Shards> Shards for Listening<'_, S> {
    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        if let Call::AsOf(asked) = call {
            self.read(shard, Read::Looks(asked)).await
        } else if let Call::Latest(keys, quota) = call {
            self.latest(shard, keys, quota).await
        } else if let Call::LatestGraph(read) = call {
            self.latest_graph(shard, read).await
        } else if let Call::Propose(Command::Call(call)) = call {
            let Some(read) = Read::app(self.moment, call) else {
                let why = "what is kept up to date only reads";
                return Some(Reply::Failed(why.to_owned()));
            };
            self.read(shard, read).await
        } else if tells_beside(&call) {
            self.shards.call(shard, call).await
        } else {
            self.unwatched();
            self.shards.call(shard, call).await
        }
    }

    fn now(&self) -> Deadline {
        self.moment
    }

    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        self.shards.locate(space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.shards.located(space, key)
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        self.shards.assurance(space)
    }

    fn refresh(&self) -> impl Future<Output = Vec<Shard>> + Send {
        self.shards.refresh()
    }

    fn refresh_of(&self, space: SpaceId) -> impl Future<Output = Option<Vec<Shard>>> + Send {
        self.shards.refresh_of(space)
    }

    fn pause(&self, length: Duration) -> impl Future<Output = ()> + Send {
        self.shards.pause(length)
    }

    fn next_txn(&self) -> TxnId {
        self.shards.next_txn()
    }

    fn holders(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        self.shards.holders(shard)
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        self.unwatched();
        self.shards.ask_one(node, request).await
    }

    fn layouts(&self) -> Arc<Layouts> {
        self.shards.layouts()
    }

    fn nodes(&self) -> BTreeSet<NodeId> {
        self.shards.nodes()
    }

    fn searchable(&self, space: SpaceId) -> Option<Searchable> {
        self.shards.searchable(space)
    }

    fn installed(&self, space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        self.shards.installed(space, app)
    }

    fn paused(&self, space: SpaceId, app: &AppName) -> Pauses {
        self.shards.paused(space, app)
    }

    fn settling(&self, refused: Option<(Settling, &Abort)>) -> Settling {
        self.shards.settling(refused)
    }
}
