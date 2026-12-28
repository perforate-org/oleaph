//! Bringing the spaces that a directory moves to where they go, at once.
//!
//! The owner of a space cannot write to it from when its shard let it go
//! until the shard it goes to holds it, so that is not to wait for the
//! [rounds](super::carry) of the committees. The member of the directory whose
//! turn it is, which looks [often](EVERY), brings one it finds all the way, as
//! a client that moves one does
//! ([`Lodging::convey`](oleaph_client::Lodging::convey)), beside the node's other
//! chores. One that did not get there it brings on when it looks next.
//!
//! Nor can the owner of a space whose shard is gone, until the directory leads
//! the space on to the shard that goes on in place of that. So the same member has
//! it do so first ([`Lodging::lead_on`](oleaph_client::Lodging::lead_on)). Once it
//! led all of them, it has the new shard erase what the archive held of those that
//! had left or were erased since
//! ([`Lodging::clear`](oleaph_client::Lodging::clear)).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::{StreamExt as _, stream};
use oleaph_bft::Tenant;
use oleaph_client::Client;
use oleaph_consensus::Replicated as _;
use oleaph_meta::tenants::{Phase, Tenants, heirs};
use oleaph_net::{BftReplica, Near, Wall};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;
use tokio::task::JoinSet;

use super::{MOST, on_turn};
use crate::charter::Committees;

/// How often a member whose turn it is looks for spaces that its
/// directory moves: its owner cannot write to one that its shard let go until
/// the last of it came.
pub const EVERY: Duration = Duration::from_secs(1);

/// How many spaces a member has the directory lead on at once.
const AT_ONCE: usize = 16;

/// What this node brings to where it goes for each directory it keeps, one
/// space at a time.
#[derive(Debug)]
pub struct Movers {
    /// What brings them.
    client: Arc<Client<Near, Wall>>,
    /// The task for each directory, which ends with this.
    going: BTreeMap<ShardId, Going>,
}

/// What a node does for one directory.
#[derive(Debug, Default)]
struct Going {
    /// The task, which tells which shards that go on in place of others hold
    /// nothing any more that they are not to.
    task: JoinSet<BTreeSet<ShardId>>,
    /// Those that hold nothing of the kind: they never will again.
    clear: BTreeSet<ShardId>,
}

impl Movers {
    /// Those that bring spaces with `client`, which signs, and believes
    /// the shards that the charters this node was given are of, and those that
    /// a directory among them tells of.
    #[must_use]
    pub fn new(client: Client<Near, Wall>) -> Self {
        Self {
            client: Arc::new(client),
            going: BTreeMap::new(),
        }
    }

    /// Starts to bring what each of `shards` moves whose replica is among
    /// `committees` and whose members' turn is this node's: one that is no
    /// directory moves nothing.
    pub fn look<'shards>(
        &mut self,
        committees: &Committees,
        shards: impl Iterator<Item = &'shards ShardId>,
    ) {
        let now = Deadline::of(SystemTime::now());
        for replica in shards.filter_map(|shard| committees.get(shard)) {
            let vouchers = replica.vouchers();
            if on_turn(vouchers.committee().members(), replica.node(), now) {
                self.start(replica);
            }
        }
    }

    /// Starts to [tend] to the directory that `replica` keeps, unless it does
    /// already: then what was asked for since is seen to after.
    fn start(&mut self, replica: &Arc<BftReplica>) {
        let going = self.going.entry(replica.shard().id()).or_default();
        while let Some(ended) = going.task.try_join_next() {
            going.clear.extend(ended.unwrap_or_default());
        }
        if going.task.is_empty() {
            let clear = going.clear.clone();
            let task = tend(Arc::clone(&self.client), Arc::clone(replica), clear);
            let _handle = going.task.spawn(task);
        }
    }
}

/// Leads the spaces of the directory of `replica` on with `client`, brings those
/// that it moves to where they go, and has the shards that go on in place of
/// others, but for those that are `clear`, erase what they are not to hold:
/// which of those do not any more.
async fn tend(
    client: Arc<Client<Near, Wall>>,
    replica: Arc<BftReplica>,
    clear: BTreeSet<ShardId>,
) -> BTreeSet<ShardId> {
    lead(&client, &replica).await;
    bring(&client, &replica).await;
    let settling = replica.read(|state| heirs::settling(state.kv())).await;
    let mut settling = settling.ok().and_then(Result::ok).unwrap_or_default();
    settling.retain(|heir| !clear.contains(heir));
    let mut cleared = BTreeSet::new();
    for heir in settling {
        if sweep(&client, &replica, heir).await.is_some() {
            let _new = cleared.insert(heir);
        }
    }
    cleared
}

/// Has the directory of `replica` lead its spaces on to the shards that go on in
/// place of theirs, with `client`, until there is none that was not tried.
async fn lead(client: &Client<Near, Wall>, replica: &BftReplica) {
    let directory = replica.shard().id();
    let mut tried = BTreeSet::new();
    loop {
        // Those that were tried in vain come first again.
        let most = MOST.saturating_add(tried.len());
        let read = replica.read(move |state| heirs::behind(state.kv(), most));
        let behind = read.await.ok().and_then(Result::ok).unwrap_or_default();
        let next: Vec<_> = behind
            .into_iter()
            .filter(|led| tried.insert(*led))
            .collect();
        if next.is_empty() {
            return;
        }
        let led = stream::iter(next).for_each_concurrent(AT_ONCE, |led| async move {
            // One that was not led on is tried when this node looks next.
            let _led = client.lodging().lead_on(directory, led).await;
        });
        led.await;
    }
}

/// Has the shard `heir`, which goes on in place of another, erase with `client`
/// what it has of the spaces that the directory of `replica` knows to have
/// nothing there: `None` when some may be left.
async fn sweep(client: &Client<Near, Wall>, replica: &BftReplica, heir: ShardId) -> Option<()> {
    let directory = replica.shard().id();
    let mut last = Tenant::new(0);
    loop {
        let read = replica.read(move |state| heirs::absent(state.kv(), heir, (last, MOST)));
        let absent = read.await.ok()?.ok()?;
        let Some(end) = absent.last() else {
            return Some(());
        };
        last = *end;
        client
            .lodging()
            .clear(directory, (heir, &absent))
            .await
            .ok()?;
    }
}

/// Brings each space that the directory of `replica` moves with `client`,
/// until it moves none that was not tried.
async fn bring(client: &Client<Near, Wall>, replica: &BftReplica) {
    let directory = replica.shard().id();
    let mut tried = BTreeSet::new();
    while let Some(tenant) = next(replica, &mut tried).await {
        // One that did not get there goes on when this node looks next.
        let _brought = client.lodging().convey(directory, tenant).await;
    }
}

/// The first space that the directory of `replica` moves, but for those
/// `tried`, of which it is one then.
async fn next(replica: &BftReplica, tried: &mut BTreeSet<Tenant>) -> Option<Tenant> {
    let read = replica.read(|state| Tenants::pending(state.kv(), MOST));
    let mut pending = read.await.ok()?.ok()?.into_iter();
    pending.find_map(|(tenant, listed)| match listed.phase() {
        Phase::Moving(_) | Phase::Asking(_) => tried.insert(tenant).then_some(tenant),
        Phase::Open | Phase::Erasing(_) | Phase::Lost | _ => None,
    })
}
