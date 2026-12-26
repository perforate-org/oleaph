//! Bringing the namespaces that a directory moves to where they go, at once.
//!
//! Nobody writes to a namespace from when its shard gave it until the shard
//! it goes to holds it. By the [rounds](super::carry) of the two shards' own
//! members, that takes a round or more, which is far longer than to copy what
//! it holds. So the member that has the directory move one, or that finds one
//! on its way in its turn, brings it all the way itself, as a client that
//! moves one does ([`Client::convey`]), beside the node's other chores. One
//! that did not get there it brings on when it looks next, [soon](EVERY).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_bft::Tenant;
use oleaph_client::Client;
use oleaph_consensus::Replicated as _;
use oleaph_meta::tenants::{Phase, Tenants};
use oleaph_net::{BftReplica, Near, Wall};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;
use tokio::task::JoinSet;

use super::{MOST, on_turn};
use crate::charter::Committees;

/// How often a member whose turn it is looks for namespaces that its
/// directory moves: each second one is on its way, nobody writes to it.
pub const EVERY: Duration = Duration::from_secs(1);

/// What this node brings to where it goes for each directory it keeps, one
/// namespace at a time.
#[derive(Debug)]
pub struct Movers {
    /// What brings them.
    client: Arc<Client<Near, Wall>>,
    /// The task for each directory, which ends with this.
    going: BTreeMap<ShardId, JoinSet<()>>,
}

impl Movers {
    /// Those that bring namespaces with `client`, which signs, and believes
    /// the shards that the charters this node was given are of. It brings
    /// nothing between others.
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

    /// Starts to bring what the directory that `replica` keeps moves, unless
    /// it does already: then what was asked for since is brought after.
    pub fn start(&mut self, replica: &Arc<BftReplica>) {
        let going = self.going.entry(replica.shard().id()).or_default();
        while going.try_join_next().is_some() {}
        if going.is_empty() {
            let task = bring(Arc::clone(&self.client), Arc::clone(replica));
            let _handle = going.spawn(task);
        }
    }
}

/// Brings each namespace that the directory of `replica` moves with `client`,
/// until it moves none that was not tried.
async fn bring(client: Arc<Client<Near, Wall>>, replica: Arc<BftReplica>) {
    let directory = replica.shard().id();
    let mut tried = BTreeSet::new();
    while let Some(tenant) = next(&replica, &mut tried).await {
        // One that did not get there goes on when this node looks next.
        let _brought = client.convey(directory, tenant).await;
    }
}

/// The first namespace that the directory of `replica` moves, but for those
/// `tried`, of which it is one then.
async fn next(replica: &BftReplica, tried: &mut BTreeSet<Tenant>) -> Option<Tenant> {
    let read = replica.read(|state| Tenants::pending(state.kv(), MOST));
    let mut pending = read.await.ok()?.ok()?.into_iter();
    pending.find_map(|(tenant, listed)| match listed.phase() {
        Phase::Moving(_) => tried.insert(tenant).then_some(tenant),
        Phase::Open | Phase::Erasing(_) | _ => None,
    })
}
