//! The shards, as one question reads them whose answer is to be kept.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{AsOf, Call, Findings, Look, Read, Reply, Request, Shards, Sight};
use oleaph_consensus::NodeId;
use oleaph_graph::GraphRead;
use oleaph_meta::Assurance;
use oleaph_meta::keepers::Layouts;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Allowance, AppName, Command, Deadline, Editions, Pauses, Quota, Reads, Searchable,
    Settling, TxnId, Version, Window,
};
use parking_lot::Mutex;

use crate::ear::Bell;
use crate::ears::{Came, Ears, Watch};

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
    /// About how many bytes those who watch need for that.
    size: usize,
}

/// About how many bytes one thing that is looked at takes where it is watched,
/// but for its keys.
const LOOK: usize = 512;

impl Noted {
    /// What is watched, whether that is all, and the first moment at which
    /// some of what was found is gone though nothing changes.
    pub(crate) fn into_parts(self) -> (Vec<Watch>, Watched, Option<Deadline>) {
        (self.watches, self.watched, self.until)
    }

    /// About how many bytes those who watch need for that.
    pub(crate) const fn size(&self) -> usize {
        self.size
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

    /// What `read` comes to on `shard`, by the word of those that `reads` says,
    /// who watch it from then on.
    async fn read(&self, shard: ShardId, read: Read, reads: Reads) -> Option<Reply> {
        let size = sized(&read);
        let asked = (shard, read, reads);
        let (findings, until, watch) = match self.ears.read(self.shards, asked, &self.bell).await? {
            Came::Found {
                findings,
                until,
                watch,
            } => (findings, until, watch),
            Came::Nothing(why) => return Some(why),
        };
        self.until(until);
        match watch {
            Some(watch) => {
                let mut noted = self.noted.lock();
                noted.watches.push(watch);
                noted.size = noted.size.saturating_add(size);
            }
            None => self.unwatched(),
        }
        Some(match findings {
            Findings::Sights(sights) => Reply::AsOf(sights),
            Findings::Outcome(outcome) => Reply::Applied(outcome),
            _ => Reply::Failed("the shard found something else".to_owned()),
        })
    }

    /// What `call` of an app, which only reads, comes to on `shard`, by the
    /// word of those that `reads` says.
    async fn called(
        &self,
        shard: ShardId,
        call: oleaph_storage::Call,
        reads: Reads,
    ) -> Option<Reply> {
        let chance = match Chance::fresh_for(&call) {
            Ok(chance) => chance,
            Err(error) => return Some(Reply::Failed(error.to_string())),
        };
        let Some(read) = Read::app((self.moment, chance), call) else {
            let why = "what is kept up to date only reads";
            return Some(Reply::Failed(why.to_owned()));
        };
        self.read(shard, read, reads).await
    }

    /// What `looks` find on `shard`, or why they find nothing.
    async fn look(&self, shard: ShardId, looks: Vec<Look>) -> Option<Result<Vec<Sight>, Reply>> {
        let read = Read::Looks(AsOf::new(self.moment, looks));
        let reply = self.read(shard, read, Reads::Agreed).await?;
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

    /// The value of `key` on `shard`, as [`Call::Get`] asks for it.
    async fn value(&self, shard: ShardId, key: Vec<u8>) -> Option<Reply> {
        let reply = self.latest(shard, vec![key], Quota::MOST).await?;
        let Reply::Values(_, values) = reply else {
            return Some(reply);
        };
        Some(Reply::Value(values.into_iter().next().flatten()))
    }

    /// The entries that `window` asks for on `shard`, as [`Call::Scan`] asks
    /// for them.
    async fn entries(&self, shard: ShardId, window: Window) -> Option<Reply> {
        let nothing = || Some(Reply::Failed("the entries of a window".to_owned()));
        let (mut entries, mut rest) = (Vec::new(), Some(window.span().clone()));
        while let Some(span) = rest.take()
            && window.full(&entries).is_none()
        {
            let part = Window::new(span.clone(), window.order(), window.limit());
            let sights = match self.look(shard, vec![Look::Sweep(part)]).await? {
                Ok(sights) => sights,
                Err(reply) => return Some(reply),
            };
            let Some(Sight::Swept(swept)) = sights.into_iter().next() else {
                return nothing();
            };
            let Some((_, held, more)) = swept.of(span, window.order()) else {
                return nothing();
            };
            entries.extend(held);
            rest = more;
        }
        if let Some(full) = window.full(&entries) {
            entries.truncate(full);
        }
        Some(Reply::Entries(entries))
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

/// About how many bytes whoever watches what `read` looks at needs for that.
fn sized(read: &Read) -> usize {
    let Read::Looks(asked) = read else {
        return LOOK;
    };
    let keys = asked.looks().iter().map(|look| {
        if let Look::Value(key) = look {
            key.len()
        } else if let Look::Sweep(window) = look {
            window.span().start().len()
        } else {
            0
        }
    });
    keys.fold(0, |size, key| size.saturating_add(key).saturating_add(LOOK))
}

/// Whether what `call` asks does not change unheard. What an app is changes
/// only as the shard says that all did, and the locks in the way change
/// nothing. Nor does the version that a shard is at: what is read is read as of
/// the moment.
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
            | Call::Begin
    )
}

impl<S: Shards> Shards for Listening<'_, S> {
    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        if let Call::AsOf(asked) = call {
            self.read(shard, Read::Looks(asked), Reads::Agreed).await
        } else if let Call::Latest(keys, quota) = call {
            self.latest(shard, keys, quota).await
        } else if let Call::Get { key, .. } = call {
            // As of the moment too, whatever version it names.
            self.value(shard, key).await
        } else if let Call::Scan { window, .. } = call {
            self.entries(shard, window).await
        } else if let Call::LatestGraph(read) = call {
            self.latest_graph(shard, read).await
        } else if let Call::Propose(Command::Call(call)) = call {
            self.called(shard, call, Reads::Agreed).await
        } else if let Call::Query(query) = call {
            // It is read as of the moment, whatever version it names.
            self.called(shard, query.asked().clone(), Reads::Agreed)
                .await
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

    async fn alone(&self, shard: ShardId, query: &Call) -> Option<Reply> {
        let Call::Query(query) = query else {
            return None;
        };
        self.called(shard, query.asked().clone(), Reads::OneNode)
            .await
    }

    async fn applied(&self, shard: ShardId) -> Option<(Shard, Version)> {
        self.shards.applied(shard).await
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
