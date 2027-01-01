//! How a node fares, as it says it to the nodes that ask and to its own
//! console: written in JSON, whose readers pass over what they do not know,
//! so that nodes of two builds understand each other.
//!
//! An id is a decimal string, as JavaScript's numbers do not hold them all;
//! a moment is in milliseconds since the Unix epoch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use oleaph_bft::dag::Standing;
use oleaph_consensus::{Members, NodeId, Peer, Replicated as _, Role};
use oleaph_console::{Measure, Measures};
use oleaph_meta::Registry;
use oleaph_net::{BftReplica, Inbox, Replica, Replicas, Telling};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::Deadline;
use serde::{Deserialize, Serialize};

use crate::args::upkeep::Reserve;

/// What sees how this node fares.
#[derive(Debug, Clone)]
pub struct Witness {
    me: NodeId,
    started: Deadline,
    dir: PathBuf,
    reserve: Reserve,
    inbox: Inbox,
    committees: Replicas,
}

impl Witness {
    /// That of the node `me`, which starts now, keeps its files in `dir`,
    /// on a disk of which `reserve` is to stay free, and holds the CFT replicas that `inbox` reaches and the BFT replicas
    /// `committees`.
    #[must_use]
    pub fn new(
        (me, dir, reserve): (NodeId, &Path, Reserve),
        inbox: Inbox,
        committees: Replicas,
    ) -> Self {
        Self {
            me,
            started: now(),
            dir: dir.to_owned(),
            reserve,
            inbox,
            committees,
        }
    }

    /// How the node fares now.
    pub(crate) fn look(&self) -> Fare {
        let held = self.inbox.replicas().into_iter();
        let held = held.filter(|replica| replica.is_initialized());
        let kept = self.committees.all().into_values();
        let shards = held
            .map(|replica| HeldShard::of_cft(&replica))
            .chain(kept.map(|replica| HeldShard::of_bft(&replica)));
        Fare {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            started: self.started.millis(),
            now: Some(now().millis()),
            room: room(&self.dir),
            reserve: self.reserve,
            shards: shards.collect(),
        }
    }

    /// The directory it keeps its files in.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Its replicas that hold a state.
    pub(crate) fn replicas(&self) -> (Vec<Arc<Replica>>, Vec<Arc<BftReplica>>) {
        let mut held = self.inbox.replicas();
        held.retain(|replica| replica.is_initialized());
        (held, self.committees.all().into_values().collect())
    }

    /// The other nodes of the shards it holds replicas of, and where it
    /// reaches them.
    pub(crate) fn others(&self) -> BTreeMap<NodeId, Peer> {
        let mut others = self.inbox.memberships().nodes();
        for replica in self.committees.all().into_values() {
            let members = replica.members();
            others.extend(members.peers().map(|(id, peer)| (id, peer.clone())));
        }
        let _me = others.remove(&self.me);
        others
    }

    /// The registry, as its replica of the meta shard knows it, if it holds one
    /// with a state.
    pub(crate) fn registry(&self) -> Option<Registry> {
        let meta = self.meta()?;
        meta.read_local(|state| Registry::read(state.kv())).ok()
    }

    /// The node's replicas of the shards of `space`, if it is Byzantine fault
    /// tolerant.
    pub(crate) fn of_space(&self, space: SpaceId) -> Vec<Arc<BftReplica>> {
        let held = self.committees.all().into_values();
        held.filter(|replica| replica.shard().space() == space)
            .collect()
    }

    /// The node's replica of the meta shard, if it holds one.
    pub(crate) fn meta(&self) -> Option<Arc<Replica>> {
        self.inbox.replica(ShardId::META)
    }

    /// What it serves of each space as a leader.
    pub(crate) fn measures(&self) -> Measures {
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

impl Telling for Witness {
    fn tell(&self) -> Vec<u8> {
        serde_json::to_vec(&self.look()).unwrap_or_default()
    }
}

/// The moment it is.
pub(crate) fn now() -> Deadline {
    Deadline::of(SystemTime::now())
}

/// How a node fares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fare {
    version: String,
    started: u64,
    /// The moment it is by its clock: nothing, if it is of a build that does
    /// not tell.
    now: Option<u64>,
    /// That of the disk it keeps its files on, if the system tells.
    room: Option<Room>,
    /// How much of that it keeps free.
    #[serde(default)]
    reserve: Reserve,
    /// The shards it holds a replica of.
    shards: Vec<HeldShard>,
}

/// A shard that a node leads, as it says itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Led {
    /// The shard.
    pub shard: ShardId,
    /// The nodes whose replicas vote.
    pub voters: BTreeSet<NodeId>,
    /// The nodes whose replicas do not.
    pub learners: BTreeSet<NodeId>,
    /// The bytes its data takes, or none if they were not read.
    pub bytes: u64,
}

impl Fare {
    /// The moment it was by the clock of the node that told of it.
    pub(crate) const fn now(&self) -> Option<u64> {
        self.now
    }

    /// What another node `told`, if it reads.
    pub(crate) fn told(told: &[u8]) -> Option<Self> {
        serde_json::from_slice(told).ok()
    }

    /// The bytes free on the disk of its files, all it has, and how many it
    /// keeps free.
    pub(crate) fn disk(&self) -> Option<(u64, u64, u64)> {
        let kept = |room: Room| self.reserve.of(room.total);
        self.room.map(|room| (room.free, room.total, kept(room)))
    }

    /// The CFT shards it leads, the meta shard among them.
    pub(crate) fn led(&self) -> impl Iterator<Item = Led> {
        self.shards.iter().filter_map(HeldShard::led)
    }

    /// Who keeps each shard going that it holds a replica of, as the node `me`.
    pub(crate) fn kept(&self, me: NodeId) -> impl Iterator<Item = Kept> {
        let kept = move |shard: &HeldShard| shard.kept(me);
        self.shards.iter().filter_map(kept)
    }

    /// The CFT shards that it would do commands of a course before `turn` of
    /// again, if it started now.
    pub(crate) fn before(&self, turn: u64) -> BTreeSet<ShardId> {
        let before = self.shards.iter().filter(|shard| shard.is_before(turn));
        before.filter_map(HeldShard::shard).collect()
    }
}

/// Who keeps a shard going, as a node that holds a replica of it tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    /// The shard.
    pub shard: ShardId,
    /// The term of its leader, or the epoch of its committee: of two that
    /// differ, the later one is right.
    pub round: u64,
    /// The nodes whose replicas vote.
    pub voters: BTreeSet<NodeId>,
    /// How many of them it takes.
    pub needs: usize,
    /// Those of them that are known to keep up.
    pub abreast: BTreeSet<NodeId>,
}

/// How many entries a replica may lack and still keep up: under load there are
/// always some on their way.
const ON_THEIR_WAY: u64 = 1_000;

/// How many bytes a disk has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Room {
    /// Those the node may still fill.
    free: u64,
    /// Those, and the ones that are filled.
    total: u64,
}

impl Room {
    /// How many hundredths of the disk are free.
    fn percent(self) -> u64 {
        let free = self.free.saturating_mul(100);
        free.checked_div(self.total).unwrap_or(0)
    }

    /// How many bytes are missing until so many hundredths are free.
    const fn lacks(self, hundredths: u64) -> u64 {
        let least = self.total.div_ceil(100).saturating_mul(hundredths);
        least.saturating_sub(self.free)
    }
}

/// How many hundredths of a disk are free at least, unless it is about to be
/// full.
pub(crate) const SCARCE: u64 = 5;

/// How many bytes the disk that `dir` is on lacks until so many `hundredths` of
/// it are free.
pub(crate) fn lacks(dir: &Path, hundredths: u64) -> u64 {
    room(dir).map_or(0, |room| room.lacks(hundredths))
}

/// How many hundredths of the disk that `dir` is on are free, if the system
/// tells.
pub(crate) fn free(dir: &Path) -> Option<u64> {
    room(dir).map(Room::percent)
}

/// How many bytes the disk that `dir` is on has, if this is Unix.
pub(crate) fn size_of_disk(dir: &Path) -> Option<u64> {
    room(dir).map(|room| room.total)
}

/// The room of the disk that `dir` is on, if this is Unix.
#[cfg_attr(
    not(unix),
    expect(unused_variables, reason = "only Unix is asked for it")
)]
fn room(dir: &Path) -> Option<Room> {
    #[cfg(unix)]
    {
        let disk = rustix::fs::statvfs(dir).ok()?;
        // Not all that is free may be filled: root keeps some, and there
        // may be a quota. As `df` counts, that is no part of the whole.
        let filled = disk.f_blocks.saturating_sub(disk.f_bfree);
        Some(Room {
            free: disk.f_bavail.saturating_mul(disk.f_frsize),
            total: filled
                .saturating_add(disk.f_bavail)
                .saturating_mul(disk.f_frsize),
        })
    }
    #[cfg(not(unix))]
    None
}

/// A shard the node holds a replica of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldShard {
    id: String,
    /// The space it is a shard of.
    space: String,
    members: Vec<Seat>,
    replica: Stand,
}

/// Where the node's replica of a shard stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "assurance",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
enum Stand {
    /// One of a shard that tolerates nodes that stop.
    Cft {
        role: Part,
        term: u64,
        /// Whom it knows to lead: nobody, while no majority elected one.
        leader: Option<String>,
        /// The last entry of its log, and the last it applied.
        last: Option<u64>,
        applied: Option<u64>,
        /// The bytes that the shard's keys and graph take, if they were read.
        bytes: Option<u64>,
        /// Which course of the cluster's the shard was on in the state that the
        /// node's disk holds, if it tells.
        turn: Option<u64>,
        load: Load,
    },
    /// One of a shard that tolerates nodes that lie.
    Bft {
        epoch: u64,
        height: u64,
        /// Whether it keeps up with the others.
        standing: Pace,
        /// How many members may fail while the others go on.
        tolerates: usize,
        /// When the epoch began.
        since: Option<u64>,
    },
}

/// The requests a second a replica served as the leader, over the ten
/// seconds before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Load {
    reads: u64,
    writes: u64,
    bytes: u64,
}

/// A member of a shard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seat {
    id: String,
    addr: String,
    votes: Votes,
    /// How many of the entries that the node committed as the leader the
    /// member lacks yet, as far as the node heard.
    behind: Option<u64>,
    /// The votes it gave in the committee's epoch so far.
    given: Option<u64>,
}

/// What the node's replica is to a shard that elects a leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Part {
    Learner,
    Follower,
    Candidate,
    Leader,
    Stopped,
}

/// Whether the node's replica of a BFT shard keeps up with the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Pace {
    Abreast,
    Behind,
}

/// What a member does as the shard decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Votes {
    /// It votes.
    Voter,
    /// It only learns what was decided.
    Learner,
}

impl HeldShard {
    /// `shard` of `members`, for each of which `tells` what it lacks and the
    /// votes it gave.
    fn of(
        shard: &Shard,
        members: &Members,
        replica: Stand,
        tells: impl Fn(NodeId) -> (Option<u64>, Option<u64>),
    ) -> Self {
        let seat = |(id, peer): (NodeId, &Peer)| {
            let (behind, given) = tells(id);
            Seat {
                id: id.get().to_string(),
                addr: peer.addr().to_string(),
                votes: if members.votes(id) {
                    Votes::Voter
                } else {
                    Votes::Learner
                },
                behind,
                given,
            }
        };
        Self {
            id: shard.id().get().to_string(),
            space: shard.space().get().to_string(),
            members: members.peers().map(seat).collect(),
            replica,
        }
    }

    /// The shard, if this is the replica that leads it. An id that does not
    /// read names nobody.
    fn led(&self) -> Option<Led> {
        let Stand::Cft {
            role: Part::Leader,
            bytes,
            ..
        } = &self.replica
        else {
            return None;
        };
        Some(Led {
            shard: self.shard()?,
            voters: self.those(|seat| seat.votes == Votes::Voter),
            learners: self.those(|seat| seat.votes == Votes::Learner),
            bytes: bytes.unwrap_or_default(),
        })
    }

    /// Which shard it is, if its id reads.
    fn shard(&self) -> Option<ShardId> {
        self.id.parse().ok().map(ShardId::new)
    }

    /// The members that `are` so.
    fn those(&self, are: impl Fn(&Seat) -> bool) -> BTreeSet<NodeId> {
        let seats = self.members.iter().filter(|seat| are(seat));
        seats.filter_map(|seat| seat.id.parse().ok()).collect()
    }

    /// Who keeps the shard going, as its replica on `me` tells. An id that does
    /// not read names nobody.
    fn kept(&self, me: NodeId) -> Option<Kept> {
        let voters = self.those(|seat| seat.votes == Votes::Voter);
        let (round, needs, abreast) = match &self.replica {
            Stand::Cft { role, term, .. } => {
                let majority = (voters.len() >> 1_u32).saturating_add(1);
                let keeps_up = |seat: &Seat| {
                    let behind = seat.behind.filter(|_| seat.votes == Votes::Voter);
                    behind.is_some_and(|behind| behind <= ON_THEIR_WAY)
                };
                // Only the leader knows how the others do.
                let abreast = match role {
                    Part::Leader => self.those(keeps_up),
                    Part::Learner | Part::Follower | Part::Candidate | Part::Stopped => {
                        BTreeSet::new()
                    }
                };
                (*term, majority, abreast)
            }
            Stand::Bft {
                epoch,
                standing,
                tolerates,
                ..
            } => {
                let abreast = (*standing == Pace::Abreast).then_some(me);
                let needs = voters.len().saturating_sub(*tolerates);
                (*epoch, needs, abreast.into_iter().collect())
            }
        };
        Some(Kept {
            shard: self.shard()?,
            round,
            voters,
            needs,
            abreast,
        })
    }

    /// Whether the node's disk holds the shard, a CFT one, from before the
    /// course `turn`, as far as it tells.
    fn is_before(&self, turn: u64) -> bool {
        match &self.replica {
            Stand::Cft { turn: held, .. } => held.is_none_or(|held| held < turn),
            Stand::Bft { .. } => false,
        }
    }

    /// The shard of `replica`.
    fn of_cft(replica: &Replica) -> Self {
        let status = replica.status();
        let rate = replica.busy().rate();
        let stand = Stand::Cft {
            role: status.role().into(),
            term: status.term(),
            leader: status.leader().map(|leader| leader.get().to_string()),
            last: status.last_log(),
            applied: status.applied(),
            bytes: bytes(replica),
            turn: replica.footing().map(|footing| footing.course().turn()),
            load: Load {
                reads: rate.reads(),
                writes: rate.writes(),
                bytes: rate.bytes(),
            },
        };
        Self::of(&replica.shard(), &replica.members(), stand, |member| {
            (replica.behind(member), None)
        })
    }

    /// The shard of `replica`.
    fn of_bft(replica: &BftReplica) -> Self {
        let stand = Stand::Bft {
            epoch: replica.epoch().get(),
            height: replica.height().get(),
            standing: match replica.standing() {
                Standing::Abreast => Pace::Abreast,
                Standing::Behind | _ => Pace::Behind,
            },
            tolerates: replica.vouchers().committee().faults(),
            since: replica.opened().map(|since| since.moment().millis()),
        };
        Self::of(&replica.shard(), &replica.members(), stand, |member| {
            (None, Some(replica.votes(member)))
        })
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

impl From<Role> for Part {
    fn from(role: Role) -> Self {
        match role {
            Role::Learner => Self::Learner,
            Role::Follower => Self::Follower,
            Role::Candidate => Self::Candidate,
            Role::Leader => Self::Leader,
            Role::Stopped | _ => Self::Stopped,
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::{NodeId, Role};
    use oleaph_shard::ShardId;

    use super::{Fare, Kept, Led, Room, SCARCE, free, lacks, serves, size_of_disk};

    #[test]
    fn a_unix_tells_how_large_the_disk_of_a_directory_is() {
        let size = size_of_disk(&std::env::temp_dir());
        assert_eq!(size.is_some(), cfg!(unix));
        assert!(size.is_none_or(|bytes| bytes > 1 << 20), "{size:?}");
    }

    #[test]
    fn a_disk_tells_how_many_hundredths_of_it_are_free() {
        let of = |free, total| Room { free, total }.percent();
        assert_eq!([of(300, 900), of(9, 1_000), of(7, 7)], [33, 0, 100]);
        assert_eq!(of(0, 0), 0);
        assert_eq!(free(&std::env::temp_dir()).is_some(), cfg!(unix));
        assert_eq!(free(std::path::Path::new("/no/such/directory")), None);
    }

    //= docs/apps.md#read-its-logs
    //# When less than 5% of the disk is free, the oldest go first.
    #[test]
    fn a_disk_lacks_what_is_missing_until_a_twentieth_is_free() {
        let of = |free| Room { free, total: 1_000 };
        assert_eq!(of(50).lacks(SCARCE), 0);
        assert_eq!(of(49).lacks(SCARCE), 1);
        assert_eq!(of(0).lacks(SCARCE), 50);
        let gone = std::path::Path::new("/no/such/directory");
        assert_eq!(lacks(gone, SCARCE), 0);
        // More than all of it is never free.
        assert_eq!(lacks(&std::env::temp_dir(), 101) > 0, cfg!(unix));
    }

    #[test]
    fn only_the_leader_of_a_shard_of_data_serves_it() {
        let data = ShardId::new(1);
        assert!(serves(data, Role::Leader));
        assert!(!serves(data, Role::Follower));
        assert!(!serves(ShardId::META, Role::Leader));
        assert!(!serves(ShardId::META, Role::Follower));
    }

    #[test]
    fn a_node_tells_the_room_of_its_disk_and_the_shards_it_leads() {
        let shard = |id: u64, role: &str| {
            serde_json::json!({
                "id": id.to_string(),
                "space": "0",
                "members": [
                    {"id": "1", "addr": "a", "votes": "voter"},
                    {"id": "2", "addr": "b", "votes": "voter"},
                    {"id": "3", "addr": "c", "votes": "learner"},
                ],
                "replica": {
                    "assurance": "cft",
                    "role": role,
                    "term": 1,
                    "bytes": 7,
                    "load": {"reads": 0, "writes": 0, "bytes": 0},
                },
            })
        };
        let told = serde_json::json!({
            "version": "1",
            "started": 0,
            "room": {"free": 300, "total": 900},
            "reserve": 10,
            "shards": [shard(4, "leader"), shard(5, "follower")],
        });
        let fare = Fare::told(told.to_string().as_bytes()).unwrap();
        assert_eq!(fare.disk(), Some((300, 900, 90)));
        let led = Led {
            shard: ShardId::new(4),
            voters: [1, 2].map(NodeId::new).into(),
            learners: [NodeId::new(3)].into(),
            bytes: 7,
        };
        assert_eq!(fare.led().collect::<Vec<_>>(), [led]);
        assert_eq!(Fare::told(b"{}"), None);
    }
    #[test]
    fn a_node_tells_who_keeps_its_shards_going_and_which_its_disk_holds_from_before() {
        let shard = |id: u64, replica: serde_json::Value| {
            let seat = |(id, votes, behind): (u64, &str, Option<u64>)| {
                serde_json::json!({
                    "id": id.to_string(), "addr": "a", "votes": votes, "behind": behind,
                })
            };
            let seats = [
                (1, "voter", Some(0)),
                (2, "voter", Some(1_000)),
                (3, "voter", Some(1_001)),
                (4, "voter", None),
                (5, "learner", Some(0)),
            ];
            serde_json::json!({
                "id": id.to_string(),
                "space": "0",
                "members": seats.map(seat),
                "replica": replica,
            })
        };
        let cft = |role: &str, turn: Option<u64>| {
            serde_json::json!({
                "assurance": "cft", "role": role, "term": 6, "turn": turn,
                "load": {"reads": 0, "writes": 0, "bytes": 0},
            })
        };
        let bft = |standing: &str| {
            serde_json::json!({
                "assurance": "bft", "epoch": 8, "height": 9, "standing": standing,
                "tolerates": 1,
            })
        };
        let told = serde_json::json!({
            "version": "1",
            "started": 0,
            "reserve": 10,
            "shards": [
                shard(1, cft("leader", Some(1))),
                shard(2, cft("follower", Some(2))),
                shard(3, cft("leader", None)),
                shard(4, cft("leader", Some(3))),
                shard(5, bft("abreast")),
                shard(6, bft("behind")),
            ],
        });
        let fare = Fare::told(told.to_string().as_bytes()).unwrap();
        assert_eq!(fare.before(2), [1, 3].map(ShardId::new).into());

        let nodes = |ids: &[u64]| ids.iter().copied().map(NodeId::new).collect();
        let kept = |shard, round, abreast: &[u64]| Kept {
            shard: ShardId::new(shard),
            round,
            voters: nodes(&[1, 2, 3, 4]),
            needs: 3,
            abreast: nodes(abreast),
        };
        let all: Vec<_> = fare.kept(NodeId::new(2)).collect();
        let led: &[u64] = &[1, 2];
        assert_eq!(
            all,
            [
                kept(1, 6, led),
                kept(2, 6, &[]),
                kept(3, 6, led),
                kept(4, 6, led),
                kept(5, 8, &[2]),
                kept(6, 8, &[]),
            ]
        );
    }
}
