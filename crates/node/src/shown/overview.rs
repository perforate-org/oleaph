//! What a node sees of itself and of its cluster, for its console in the
//! browser ([`oleaph_console`]).
//!
//! All of it is what the node holds: its replicas, and what its replica of
//! the meta shard applied. Nothing waits for another node, so that an
//! operator sees a cluster whose shards have no leader too, as it was last.
//! An id is a decimal string, as JavaScript's numbers do not hold them all;
//! a moment is in milliseconds since the Unix epoch.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::time::SystemTime;

use oleaph_bft::dag::Standing;
use oleaph_consensus::{Members, NodeId, Peer, Replicated as _, Role};
use oleaph_console::{Folder, Measure, Measures, Watched};
use oleaph_meta::Registry;
use oleaph_net::{BftReplica, Inbox, Replica, Replicas};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::Deadline;
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::task::JoinSet;

/// The console a node serves. It stops when dropped.
#[derive(Debug)]
pub struct Desk {
    /// The one that serves it.
    _task: JoinSet<()>,
    addr: SocketAddr,
}

impl Desk {
    /// Starts serving what `view` sees over the connections to `listener`,
    /// to the operators kept in the node's directory `dir`.
    ///
    /// # Errors
    ///
    /// When the listener has no address, or the directory cannot be written.
    pub fn start(listener: TcpListener, dir: &Path, view: View) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let folder = Folder::of(dir);
        folder.listens_at(addr)?;
        let mut task = JoinSet::new();
        let _started = task.spawn(oleaph_console::serve(listener, folder, view));
        Ok(Self { _task: task, addr })
    }

    /// Where it listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// What a node looks at to see itself and its cluster.
#[derive(Debug)]
pub struct View {
    id: NodeId,
    peer: String,
    doors: Doors,
    started: Deadline,
    inbox: Inbox,
    committees: Replicas,
}

impl View {
    /// That of node `id`, which starts now, is reached as `peer` and by
    /// `doors`, and holds the CFT replicas that `inbox` reaches and the BFT
    /// replicas `committees`.
    #[must_use]
    pub fn new(
        (id, peer): (NodeId, &Peer),
        doors: Doors,
        (inbox, committees): (Inbox, Replicas),
    ) -> Self {
        Self {
            id,
            peer: format!("{},{}", peer.addr(), peer.key()),
            doors,
            started: now(),
            inbox,
            committees,
        }
    }
}

/// The moment it is.
fn now() -> Deadline {
    Deadline::of(SystemTime::now())
}

impl Watched for View {
    type Overview = Overview;

    fn overview(&self) -> Overview {
        let held = self.inbox.replicas().into_iter();
        let held = held.filter(|replica| replica.is_initialized());
        let kept = self.committees.all().into_values();
        let shards = held
            .map(|replica| HeldShard::of_cft(&replica))
            .chain(kept.map(|replica| HeldShard::of_bft(&replica)));
        Overview {
            as_of: now().millis(),
            node: Me {
                id: self.id.get().to_string(),
                version: env!("CARGO_PKG_VERSION"),
                started: self.started.millis(),
                peer: self.peer.clone(),
                doors: self.doors.clone(),
            },
            shards: shards.collect(),
            cluster: Cluster::seen(&self.inbox),
        }
    }

    fn measures(&self) -> Measures {
        let mut measures = Measures::new();
        for replica in self.inbox.replicas() {
            if !serves(replica.shard().id(), replica.status().role()) {
                continue;
            }
            let rate = replica.busy().rate();
            let measure = Measure::new(rate.reads(), rate.writes(), bytes(&replica).unwrap_or(0));
            let space = replica.shard().space().get().into();
            let sum = measures.entry(space).or_default();
            *sum = sum.plus(measure);
        }
        measures
    }
}

/// What a node sees, as its console tells it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    /// When it looked.
    as_of: u64,
    node: Me,
    /// The shards it holds a replica of.
    shards: Vec<HeldShard>,
    /// What its replica of the meta shard knows: nothing if it holds none.
    cluster: Option<Cluster>,
}

/// The node itself.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Me {
    id: String,
    version: &'static str,
    started: u64,
    /// Where other nodes and clients reach it, and the key they know it by.
    peer: String,
    doors: Doors,
}

/// A protocol besides its own that a node takes requests of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Protocol {
    /// Calls of apps, GQL, SQL and searches.
    Http,
    /// The same, over TLS.
    Https,
    /// Those of Redis clients.
    Redis,
    /// Those of `PostgreSQL`'s.
    Postgres,
    /// Those to an object storage.
    S3,
}

/// Where a node takes the requests of each protocol that it does.
pub type Doors = BTreeMap<Protocol, SocketAddr>;

/// A shard the node holds a replica of.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HeldShard {
    id: String,
    space: String,
    members: Vec<Seat>,
    replica: Stand,
}

/// Where the node's replica of a shard stands.
#[derive(Debug, Serialize)]
#[serde(
    tag = "assurance",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
enum Stand {
    /// One of a shard that tolerates nodes that stop.
    Cft {
        role: &'static str,
        term: u64,
        /// Whom it knows to lead: nobody, while no majority elected one.
        leader: Option<String>,
        /// The last entry of its log, and the last it applied.
        last: Option<u64>,
        applied: Option<u64>,
        /// The bytes that the shard's keys and graph take, if they were read.
        bytes: Option<u64>,
        load: Load,
    },
    /// One of a shard that tolerates nodes that lie.
    Bft {
        epoch: u64,
        height: u64,
        /// Whether it keeps up with the others.
        standing: &'static str,
    },
}

/// The requests a second a replica served as the leader, over the ten
/// seconds before.
#[derive(Debug, Serialize)]
struct Load {
    reads: u64,
    writes: u64,
    bytes: u64,
}

/// A member of a shard.
#[derive(Debug, Serialize)]
struct Seat {
    id: String,
    addr: String,
    votes: Votes,
}

/// What a member does as the shard decides.
#[derive(Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum Votes {
    /// It votes.
    Voter,
    /// It only learns what was decided.
    Learner,
}

impl HeldShard {
    fn of(shard: &Shard, members: &Members, replica: Stand) -> Self {
        let seat = |(id, peer): (NodeId, &Peer)| Seat {
            id: id.get().to_string(),
            addr: peer.addr().to_string(),
            votes: if members.votes(id) {
                Votes::Voter
            } else {
                Votes::Learner
            },
        };
        Self {
            id: shard.id().get().to_string(),
            space: shard.space().get().to_string(),
            members: members.peers().map(seat).collect(),
            replica,
        }
    }

    /// The shard of `replica`.
    fn of_cft(replica: &Replica) -> Self {
        let status = replica.status();
        let rate = replica.busy().rate();
        let stand = Stand::Cft {
            role: role(status.role()),
            term: status.term(),
            leader: status.leader().map(|leader| leader.get().to_string()),
            last: status.last_log(),
            applied: status.applied(),
            bytes: bytes(replica),
            load: Load {
                reads: rate.reads(),
                writes: rate.writes(),
                bytes: rate.bytes(),
            },
        };
        Self::of(&replica.shard(), &replica.members(), stand)
    }

    /// The shard of `replica`.
    fn of_bft(replica: &BftReplica) -> Self {
        let stand = Stand::Bft {
            epoch: replica.epoch().get(),
            height: replica.height().get(),
            standing: match replica.standing() {
                Standing::Abreast => "abreast",
                Standing::Behind | _ => "behind",
            },
        };
        Self::of(&replica.shard(), &replica.members(), stand)
    }
}

/// Whether a replica of `shard` whose part is `role` serves the data of a
/// space: the meta shard counts as `default`'s, but serves the cluster.
fn serves(shard: ShardId, role: Role) -> bool {
    shard != ShardId::META && role == Role::Leader
}

/// The bytes that the keys and the graph of the shard of `replica` take, if
/// they can be read.
fn bytes(replica: &Replica) -> Option<u64> {
    replica.read_local(|state| {
        let reading: oleaph_shard::Reading<'_, _> = state.into();
        let footprint = reading.footprint().ok();
        footprint.map(oleaph_storage::Footprint::bytes)
    })
}

/// How the web app calls `role`.
const fn role(role: Role) -> &'static str {
    match role {
        Role::Learner => "learner",
        Role::Follower => "follower",
        Role::Candidate => "candidate",
        Role::Leader => "leader",
        Role::Stopped | _ => "stopped",
    }
}

/// The cluster, as the node's replica of the meta shard applied it.
#[derive(Debug, Serialize)]
struct Cluster {
    spaces: Vec<Named>,
    shards: Vec<Placed>,
}

/// A space of the cluster.
#[derive(Debug, Serialize)]
struct Named {
    id: String,
    name: String,
    assurance: String,
}

/// Where a shard is.
#[derive(Debug, Serialize)]
struct Placed {
    id: String,
    space: String,
    nodes: Vec<String>,
}

impl Cluster {
    /// What the replica of the meta shard that `inbox` reaches knows, if
    /// there is one that holds a state.
    fn seen(inbox: &Inbox) -> Option<Self> {
        let meta = inbox.replica(ShardId::META)?;
        let registry = meta.read_local(|state| Registry::read(state.kv())).ok()?;
        let named = registry.spaces().map(|(name, space)| Named {
            id: space.id().get().to_string(),
            name: name.to_string(),
            assurance: space.assurance().to_string(),
        });
        let placed = registry.placements().map(|placement| Placed {
            id: placement.id().get().to_string(),
            space: placement.shard().space().get().to_string(),
            nodes: placement
                .replicas()
                .iter()
                .map(|node| node.get().to_string())
                .collect(),
        });
        Some(Self {
            spaces: named.collect(),
            shards: placed.collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::Role;
    use oleaph_shard::ShardId;

    use super::serves;

    #[test]
    fn only_the_leader_of_a_shard_of_data_serves_it() {
        let data = ShardId::new(1);
        assert!(serves(data, Role::Leader));
        assert!(!serves(data, Role::Follower));
        assert!(!serves(ShardId::META, Role::Leader));
        assert!(!serves(ShardId::META, Role::Follower));
    }
}
