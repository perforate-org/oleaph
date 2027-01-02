//! The shards a client has yet to tell how transactions of its own ended,
//! and what those changed there.
//!
//! Until a shard is told, it holds the old values, with the locks of the
//! part it prepared. Before the client reads or writes what a transaction of
//! its own changed, it waits until the shard is told ([`Untold::told`]). So
//! it reads its own writes, and runs into none of its own locks
//! (`specs/glance`, the reader that waits).

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::Arc;

use futures_channel::oneshot;
use oleaph_graph::{GraphRead, Vgp};
use oleaph_shard::ShardId;
use oleaph_storage::group::{beside, partition};
use oleaph_storage::{Command, Part, Span};
use parking_lot::Mutex;

use crate::remote::{Call, bounds};

/// How many shards a client tells behind its answers at once, at most: past
/// that a transaction is answered once its shards are told, so that shards
/// that take long to be told hold the client back.
pub(crate) const MOST_UNTOLD: usize = 1 << 10;

/// The keys a transaction changes, and where those beside each partition of
/// the graph that it changes begin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Changed(BTreeSet<Vec<u8>>);

/// The keys written, partitions among them by where the keys beside them begin.
impl FromIterator<Vec<u8>> for Changed {
    fn from_iter<T: IntoIterator<Item = Vec<u8>>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl Changed {
    /// What `part` of a transaction changes, too.
    pub(crate) fn add(&mut self, part: &Part) {
        let writes = part.transaction().writes().ops().iter();
        self.0.extend(writes.map(|op| op.key().to_vec()));
        let partitions = part.edges().vgps().map(beside);
        self.0.extend(partitions.map(Vec::from));
    }

    /// Whether `key` is among them.
    pub(crate) fn has(&self, key: &[u8]) -> bool {
        self.0.contains(key)
    }

    /// Whether any lies in `span`.
    pub(crate) fn meets(&self, span: &Span) -> bool {
        self.0.range::<[u8], _>(bounds(span)).next().is_some()
    }

    /// Whether the partition `vgp` is among them.
    fn has_partition(&self, vgp: Vgp) -> bool {
        self.has(&beside(vgp))
    }

    /// Whether `call`, of an app or a script, may touch any: a partition of
    /// the graph, which a call does not declare, it always may.
    pub(crate) fn meets_call(&self, call: &oleaph_storage::Call) -> bool {
        let is_partition = |key: &[u8]| partition(key).is_some_and(|vgp| beside(vgp) == key);
        let mut keys = self.0.iter();
        keys.any(|key| call.declares(key) || is_partition(key))
    }

    /// Whether `call`, made on a shard, reads or writes any.
    ///
    /// A read at a version the client chose before is none that does: it
    /// waited as it chose. Nor is a step of a transaction, which was drafted
    /// from such reads, or tells what this waits for, nor a query sent to run
    /// elsewhere, which waited for all of it
    /// ([`Errand::send`](crate::Errand::send)).
    pub(crate) fn meets_any(&self, call: &Call) -> bool {
        match call {
            Call::Stored(key) => self.has(key),
            Call::Latest(keys, _) | Call::Await { keys, .. } => {
                keys.iter().any(|key| self.has(key))
            }
            Call::LatestRange(window) => self.meets(window.span()),
            Call::LatestSlice(span, _) => self.meets(span),
            Call::LatestRanking(ranking) => self.within(&ranking.span()),
            Call::LatestIndexing(indexing) => self.within(&indexing.span()),
            Call::LatestGraph(read) => self.has_partition(GraphRead::vgp(read)),
            // A part prepared holds back all a shard shows as of a moment
            // after it.
            Call::AsOf(_) | Call::Words(_) => true,
            Call::Accept { batch, .. } => batch.ops().iter().any(|op| self.has(op.key())),
            Call::Propose(command) => self.meets_command(command),
            Call::Begin
            | Call::Get { .. }
            | Call::Moving(_)
            | Call::History(_)
            | Call::Fate(_)
            | Call::Locked(_)
            | Call::Scan { .. }
            | Call::Submit(_)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Certified(_)
            | Call::Txn(..)
            | Call::Deliver(..)
            | Call::Grounded(..)
            | Call::Listed(..)
            | Call::Mails(_)
            | Call::Successions(_)
            | Call::Reshaped
            | Call::Parcel { .. }
            | Call::Search(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Query(_)
            | Call::Face(_)
            | Call::Editions(_)
            | Call::Rollout(_)
            | Call::Live(_)
            | Call::Readiness(_)
            | Call::Parting(_)
            | Call::Publish(_)
            | Call::Hearing(_)
            | Call::Within(..)
            | Call::Rehearse(_)
            | Call::Run(_)
            | Call::Share(_)
            | Call::Hold(_)
            | Call::Digests(_)
            | Call::Witness { .. } => false,
        }
    }

    /// Whether any lies from the first key of `span` to before the second.
    fn within(&self, (start, end): &(Vec<u8>, Vec<u8>)) -> bool {
        start <= end && self.0.range(start.clone()..end.clone()).next().is_some()
    }

    /// Whether `command` runs into any where a shard is to run it as it
    /// finds its keys.
    fn meets_command(&self, command: &Command) -> bool {
        match command {
            Command::Kv(batch) => batch.ops().iter().any(|op| self.has(op.key())),
            Command::Script(script) => script.keys().any(|key| self.has(key)),
            Command::Call(call) => self.meets_call(call),
            Command::Graph(change) => change.vgps().any(|vgp| self.has_partition(vgp)),
            Command::Txn(_)
            | Command::Whole(_)
            | Command::Prepare(_)
            | Command::Ahead(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Install(_)
            | Command::Outcalled(_)
            | Command::Mailed(_)
            | Command::Hand(_)
            | Command::Tick
            | _ => false,
        }
    }
}

/// A shard that is to be told, and what of.
#[derive(Debug)]
struct Debt {
    shard: ShardId,
    changed: Arc<Changed>,
    /// Those who wait until it is told: they hear as these are dropped.
    waiting: Vec<oneshot::Sender<()>>,
}

impl Debt {
    /// What ends once the shard is told.
    fn wait(&mut self) -> oneshot::Receiver<()> {
        let (told, wait) = oneshot::channel();
        self.waiting.push(told);
        wait
    }
}

/// The debts of a client, by number.
#[derive(Debug, Default)]
struct Debts {
    next: u64,
    open: BTreeMap<u64, Debt>,
}

/// What runs apart from whoever starts it, for as long as it takes.
pub type Task = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The shards a client has yet to tell of transactions it was answered of,
/// and what tells them behind it.
#[derive(Debug, Clone)]
pub struct Untold {
    debts: Arc<Mutex<Debts>>,
    apart: fn(Task) -> Result<(), Task>,
}

impl Untold {
    /// None yet, of a client on a runtime that runs a task apart from its
    /// caller by `apart`: it gives back one that it does not run.
    #[must_use]
    pub fn new(apart: fn(Task) -> Result<(), Task>) -> Self {
        Self {
            debts: Arc::default(),
            apart,
        }
    }

    /// Runs `task`, which tells shards, apart from the caller.
    ///
    /// # Errors
    ///
    /// The task, when the client's runtime does not run it: the caller is
    /// to.
    pub(crate) fn apart(&self, task: Task) -> Result<(), Task> {
        (self.apart)(task)
    }

    /// Notes that `shard` is to be told of a transaction that `changed` keys
    /// there, until what this returns is dropped: `None` when too many are.
    pub(crate) fn owe(&self, shard: ShardId, changed: &Arc<Changed>) -> Option<Owed> {
        let mut debts = self.debts.lock();
        if debts.open.len() >= MOST_UNTOLD {
            return None;
        }
        let number = debts.next;
        debts.next = number.wrapping_add(1);
        let debt = Debt {
            shard,
            changed: Arc::clone(changed),
            waiting: Vec::new(),
        };
        let _none: Option<Debt> = debts.open.insert(number, debt);
        drop(debts);
        Some(Owed {
            untold: self.clone(),
            number,
        })
    }

    /// What ends once each shard is told of all it is to be told of now that
    /// `matters`.
    fn waits(&self, matters: impl Fn(ShardId, &Changed) -> bool) -> Vec<oneshot::Receiver<()>> {
        let mut debts = self.debts.lock();
        let open = debts.open.values_mut();
        let mattering = open.filter(|debt| matters(debt.shard, &debt.changed));
        let waits = mattering.map(Debt::wait).collect();
        drop(debts);
        waits
    }

    /// Waits until each shard is told of all it is to be told of now that
    /// `matters`, by the shard and what changed there.
    pub(crate) async fn told(&self, matters: impl Fn(ShardId, &Changed) -> bool + Send) {
        for wait in self.waits(matters) {
            // It ends as the debt is dropped, whether the shard heard or
            // could not be told.
            let _told: Result<(), oneshot::Canceled> = wait.await;
        }
    }
}

/// A shard yet to be told: told, or given up on, once this is dropped.
#[derive(Debug)]
pub(crate) struct Owed {
    untold: Untold,
    number: u64,
}

impl Drop for Owed {
    fn drop(&mut self) {
        let debt = self.untold.debts.lock().open.remove(&self.number);
        drop(debt);
    }
}

#[cfg(test)]
mod tests;
