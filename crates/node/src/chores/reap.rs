//! Removing values whose lifetimes have ended.
//!
//! Reads hide a value once the shard's clock is past its deadline; reaping frees the room
//! it takes, which whoever it belongs to pays for. One node of each shard
//! looks at a stretch of the shard's keys now and then, from where it stopped,
//! and proposes [`Op::Reap`] for those it finds expired: the leader, or, of a
//! BFT shard, the member whose turn it is. A reap removes a key only if
//! its value has expired at the moment it applies, so one proposed on a
//! state read a little earlier removes nothing it should not. The more of a
//! stretch had expired, the sooner the next one is looked at; and a shard
//! that nobody wrote to since it was looked at from end to end is left alone
//! until something there expires. The clock of a BFT shard is that of its last
//! command, so there the round also tells the time to one that nobody writes to.
//!
//! The same round sweeps what is left of the spans of keys a shard gave to
//! another, or that never came: values nothing reads any more. It goes on
//! with the graphs that shards write afresh since they split or handed
//! partitions over, too.
//!
//! So do the tables and indexes that were dropped leave something. A table goes at
//! one moment, however many rows it has: from then on nobody sees them, and nobody
//! reads an index that goes. They and its entries take up room until each is
//! deleted, which whoever dropped the table does for a few alone. The node that
//! leads the shard with the catalog of a space, which says that some are left, has
//! the others go, however many shards they are on ([`Clearing`]). One that stops
//! meanwhile leaves the rest to whoever leads next.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::future::join_all;
use oleaph_bft::Reaps;
use oleaph_client::Client;
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_net::{BftReplica, Inbox, Near, Replica, Store, Wall};
use oleaph_query::{Catalog, Queries};
use oleaph_shard::{LookOn, ReapPass, ShardId, SpaceId};
use oleaph_storage::{Answer, Command, Deadline, Hand, Op, Outcome, Script, group};
use oleaph_turns::Whose;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::committees::errand::on_turn;
use crate::charter::Committees;

/// How often the node reaps.
pub const EVERY: Duration = Duration::from_secs(1);

/// How many looks one round takes at most.
const LOOKS: usize = 16;

/// How many steps one round takes at most with a graph written afresh.
const STEPS: usize = 256;

/// How many of them one takes in a BFT shard, whose member's turn is short.
const SIGNED: usize = 64;

/// How many times as long as a step took nothing more is written, so that the
/// shard's other work, and that of others on the machine, goes on meanwhile.
const REST: u32 = 2;

/// Where reaping goes on in each shard.
#[derive(Debug, Default)]
pub struct Reaping {
    /// Where, in those this node leads.
    led: BTreeMap<ShardId, ReapPass>,
    /// The writing afresh of the graph of each of those that has one to.
    /// It ends with this.
    writing: BTreeMap<ShardId, JoinSet<()>>,
    /// The round of each BFT shard that goes on or ended last, which comes to
    /// where the next begins. It ends with this.
    seated: BTreeMap<ShardId, JoinSet<ReapPass>>,
}

impl Reaping {
    /// Looks at the next keys of each shard this node leads,
    /// and reaps those expired by this node's clock: how many it removed.
    /// It sweeps a little of what is left of keys that went to other shards
    /// too.
    pub async fn next(&mut self, store: &Store) -> usize {
        let mut reaped = 0_usize;
        for replica in store.replicas() {
            if replica.duty() != Duty::Mine {
                continue;
            }
            swept(&replica).await;
            self.write_on(&replica);
            let pass = self.led.entry(replica.shard().id()).or_default();
            reaped = reaped.saturating_add(led(&replica, pass).await);
        }
        reaped
    }

    /// Has the shard that `replica` leads go on with a graph written afresh, if
    /// it has one, beside the node's other chores.
    fn write_on(&mut self, replica: &Arc<Replica>) {
        let shard = replica.shard().id();
        if let Some(steps) = self.writing.get_mut(&shard) {
            while steps.try_join_next().is_some() {}
            if !steps.is_empty() {
                return;
            }
            let _ended = self.writing.remove(&shard);
        }
        if replica.read_local(|state| state.graph().is_writing()) {
            let steps = self.writing.entry(shard).or_default();
            let _handle = steps.spawn(written(Arc::clone(replica)));
        }
    }

    /// Starts to do so in each shard of `committees` whose members' turn is
    /// this node's, beside the node's other chores: a committee may take long
    /// to decide.
    pub fn attend(&mut self, committees: &Committees) {
        let now = Deadline::of(SystemTime::now());
        for (shard, replica) in committees {
            let vouchers = replica.vouchers();
            if !on_turn(vouchers.committee().members(), replica.node(), now) {
                continue;
            }
            let round = self.seated.entry(*shard).or_default();
            let mut pass = ReapPass::default();
            while let Some(ended) = round.try_join_next() {
                pass = ended.unwrap_or_default();
            }
            if round.is_empty() {
                let _handle = round.spawn(attended(Arc::clone(replica), pass));
            }
        }
    }
}

/// Has the shard that `replica` leads clear a little of what is left there of
/// keys that went to other shards.
async fn swept(replica: &Replica) {
    if replica.read_local(|state| state.kv().moving().is_littered()) {
        // A sweep that did not apply is made again on the next round.
        drop(replica.propose(Command::Hand(Hand::Sweep)).await);
    }
}

/// Has the shard that `replica` leads go on with a graph written afresh until
/// it is whole, some steps at most.
async fn written(replica: Arc<Replica>) {
    for _ in 0..STEPS {
        let began = Instant::now();
        // A step that did not apply is made again on the next round.
        if !replica.read_local(|state| state.graph().is_writing())
            || replica.propose(Command::Hand(Hand::Sweep)).await.is_err()
        {
            break;
        }
        rested(began).await;
    }
}

/// Waits [`REST`] times as long as it is since `began`.
async fn rested(began: Instant) {
    tokio::time::sleep(began.elapsed().saturating_mul(REST)).await;
}

/// Has the shard that `replica` leads remove what expired of the next keys, as
/// `pass` goes on: how many values.
async fn led(replica: &Replica, pass: &mut ReapPass) -> usize {
    let mut reaped = 0_usize;
    for _ in 0..LOOKS {
        let now = Deadline::of(SystemTime::now());
        let was = std::mem::take(pass);
        // A shard whose keys could not be read is looked at again on the next
        // round, from the start.
        let looked = replica.read_local(|state| was.look((state.shard(), state.kv()), now));
        let Ok(found) = looked else {
            break;
        };
        *pass = found.pass;
        if !found.keys.is_empty() {
            let script = found
                .keys
                .into_iter()
                .fold(Script::new(), |script, key| script.then(Op::Reap { key }));
            // A reap that did not apply is found again on the next pass.
            let outcome = replica.propose(Command::Script(script)).await;
            reaped = reaped.saturating_add(outcome.map_or(0, |outcome| removed(&outcome)));
        }
        if found.next == LookOn::Later {
            break;
        }
    }
    reaped
}

/// Has the shard that `replica` keeps go on with a graph written afresh, and
/// remove what expired of the next keys, as `pass` goes on: where the next
/// round does.
async fn attended(replica: Arc<BftReplica>, mut pass: ReapPass) -> ReapPass {
    for _ in 0..SIGNED {
        let writing = replica.read(|state| state.graph().is_writing()).await;
        if !writing.is_ok_and(|on| on) {
            break;
        }
        sweep(&replica).await;
    }
    for _ in 0..LOOKS {
        let now = Deadline::of(SystemTime::now());
        if let Ok(version) = replica.read(|state| state.kv().version()).await {
            if pass.rests(version, now) {
                break;
            }
            if pass.is_due(version, now) {
                // Reads go by the shard's own clock, which stands while nobody
                // writes: any command moves it on, and hides all that expired
                // before the first of it is found.
                sweep(&replica).await;
            }
        }
        let looked = replica.read_apart(Whose::of("what expired"), move |state| {
            pass.look((state.shard(), state.kv()), now)
        });
        let Ok(Ok(found)) = looked.await else {
            return ReapPass::default();
        };
        pass = found.pass;
        // They go under one signature.
        let commands = Reaps::of(found.keys).into_iter();
        let bytes = commands.filter_map(|command| command.encode().ok());
        let issued = bytes.map(|bytes| replica.issue(bytes.payload().to_vec()));
        // What did not apply is found again on the next pass.
        drop(join_all(issued).await);
        if found.next == LookOn::Later {
            break;
        }
    }
    pass
}

/// Has the shard that `replica` keeps clear a little of what is left there, if
/// anything is, and learn what time it is.
async fn sweep(replica: &BftReplica) {
    if let Ok(sweep) = Command::Hand(Hand::Sweep).encode() {
        // One that did not apply is made again on the next round.
        drop(replica.issue(sweep.payload().to_vec()).await);
    }
}

/// How many values the reap that came to `outcome` removed.
fn removed(outcome: &Outcome) -> usize {
    let Outcome::Ran { answers, .. } = outcome else {
        return 0;
    };
    let removed = answers.iter();
    removed
        .filter(|answer| **answer == Answer::Integer(1))
        .count()
}

/// How often a node looks whether some are left.
const CLEARED_EVERY: Duration = Duration::from_secs(1);

/// The looks, and what comes of them, which stop when this is dropped.
#[derive(Debug)]
pub struct Clearing {
    _task: JoinSet<()>,
}

impl Clearing {
    /// Starts to look at the spaces whose catalogs are on shards that the node of
    /// `inbox` leads, where `client` deletes what is left.
    #[must_use]
    pub fn start(client: Client<Near, Wall>, inbox: Inbox) -> Self {
        let client = Arc::new(client);
        let mut task = JoinSet::new();
        let _abort = task.spawn(async move {
            let mut spaces = Spaces::default();
            loop {
                spaces.look(&client, &inbox);
                tokio::time::sleep(CLEARED_EVERY).await;
            }
        });
        Self { _task: task }
    }
}

/// The spaces whose catalogs a node keeps, and what it knows of them.
#[derive(Debug, Default)]
struct Spaces {
    /// Those that are being cleared.
    cleared: BTreeMap<SpaceId, JoinSet<()>>,
    /// The catalogs, as they are kept, by which nothing is left: one is read
    /// through again only once it is another.
    tidy: BTreeMap<SpaceId, Vec<u8>>,
}

impl Spaces {
    /// Has each where some are left be cleared, unless it is being that already.
    fn look(&mut self, client: &Arc<Client<Near, Wall>>, inbox: &Inbox) {
        for clearing in self.cleared.values_mut() {
            while clearing.try_join_next().is_some() {}
        }
        self.cleared.retain(|_, clearing| !clearing.is_empty());
        let replicas = inbox.replicas().into_iter();
        for replica in replicas.filter(|replica| replica.duty() == Duty::Mine) {
            let space = replica.shard().space();
            if self.cleared.contains_key(&space) || !self.has_left(space, &replica) {
                continue;
            }
            let client = Arc::clone(client);
            let clearing = self.cleared.entry(space).or_default();
            let _abort = clearing.spawn(async move {
                // What this does not come to is found again on a later look.
                let _cleared = Queries::new(&*client).clear_away(space).await;
            });
        }
    }

    /// Whether `replica` has the catalog of its `space`, and that says that some
    /// are left.
    fn has_left(&mut self, space: SpaceId, replica: &Replica) -> bool {
        replica.read_local(|state| {
            let Ok(Some(held)) = state.kv().get(&group::catalog()) else {
                return false;
            };
            if self.tidy.get(&space).is_some_and(|tidy| *tidy == *held) {
                return false;
            }
            let catalog = Catalog::decode(&held).ok();
            let has_left = catalog.is_some_and(|catalog| catalog.has_left());
            if !has_left {
                let _before = self.tidy.insert(space, held.into_owned());
            }
            has_left
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use oleaph_client::Client;
    use oleaph_crypto::NodeSecret;
    use oleaph_net::{Endpoint, Replica, Store, Wall};
    use oleaph_query::{Catalog, Queries, Text};
    use oleaph_raft::{Member, NodeId, Settings};
    use oleaph_shard::{ShardId, SpaceId};
    use oleaph_storage::group;

    use super::{Clearing, Spaces};

    /// The catalog that `replica` has.
    fn catalog(replica: &Replica) -> Catalog {
        let held = replica.read_local(|state| {
            let held = state.kv().get(&group::catalog());
            held.unwrap().unwrap().into_owned()
        });
        Catalog::decode(&held).unwrap()
    }

    #[tokio::test]
    async fn a_node_goes_on_with_what_is_left_of_a_table() {
        let me = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let any = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(any, me.secret(), BTreeMap::new()).unwrap();
        let peer = me.peer(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let (located, settings) = (me.at(peer.addr()), Settings::default());
        let store = Store::open(located, dir.path(), settings, endpoint.transport()).unwrap();
        let server = endpoint.serve(store.inbox()).unwrap();
        let members = BTreeMap::from([(NodeId::new(1), peer)]);
        store.found(members.clone()).unwrap();
        let near = server.near(NodeId::new(1));
        let client = || Client::new(near.clone(), Wall::default(), members.clone(), 1);
        let asked = client();
        let does = async |text: &str| {
            let (queries, none) = (Queries::new(&asked), BTreeMap::new());
            let done = queries.ask(SpaceId::DEFAULT, Text::sql(text), &none);
            let _done = Box::pin(done).await.unwrap();
        };
        does("CREATE TABLE part (no INT PRIMARY KEY)").await;
        does("INSERT INTO part SELECT n FROM generate_series(1, 4500) AS s (n)").await;
        let replica = store.inbox().replica(ShardId::FIRST).unwrap();
        let mut spaces = Spaces::default();
        let shared = Arc::new(client());
        spaces.look(&shared, &store.inbox());
        assert!(spaces.cleared.is_empty(), "nothing went");
        assert_eq!(spaces.tidy.len(), 1);

        does("DROP TABLE part").await;
        let left = catalog(&replica);
        assert!(left.has_left() && left.indexes().iter().count() == 1);

        let _clearing = Clearing::start(client(), store.inbox());
        let mut change = replica.changes();
        while catalog(&replica).has_left() {
            change.await.unwrap();
            change = replica.changes();
        }
        assert_eq!(catalog(&replica).indexes().iter().count(), 0);
    }
}
