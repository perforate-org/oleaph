//! A graph over two shards, under faults: clients add and remove edges at
//! once, most of them between the shards, while others follow edges three
//! hops as of one moment, and replicas crash, restart and get cut off.
//! As of the moment a traversal reads at, both ends of every edge agree
//! on it, and the traversal reaches what the edges at that moment lead
//! to. In the end every edge is there as often as its clients were told.
//! Vertices go too, with all of their edges, at both ends at once.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use futures_util::future::{join, join_all, join3};
use lara_graph::{Direction, EdgeLabel};
use oleaph_client::{Coordinator, Direct, Error, Shards as _, Snapshot, Step};
use oleaph_graph::{
    Answer, Applied, Change, Ends, Failure, GlobalVertexId, Neighbors, Refusal, Removed, Vgp,
};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_sim::{Cluster, Faults, Outcome, Rng, each_seed};
use oleaph_storage::group::Slot;
use oleaph_storage::{End, Span};
use openraft_rt_sim::SimRuntime;

const DEFAULT_SEEDS: u64 = 8;
const STEPS: u64 = 50;
/// How many rounds of work go on as a partition changes hands.
const MEANWHILE: usize = 4;
const FOLLOWS: EdgeLabel = EdgeLabel::new(1);
/// The slot the second shard starts at.
const MIDDLE: u16 = 8;
/// The partition of each vertex: half on each shard.
const PARTITIONS: [u16; 6] = [1, 2, 2, 9, 10, 10];
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;

/// The ends of an edge.
type Edge = (GlobalVertexId, GlobalVertexId);

/// How often an edge may be there, as its clients were told.
#[derive(Debug, Default, Clone, Copy)]
struct Told {
    least: i64,
    most: i64,
}

impl Told {
    /// A change to it that came out as `answer`; `by` is how many edges it
    /// makes when it applies.
    fn hear(&mut self, by: i64, answer: &Result<Answer, Error>) {
        match answer {
            Ok(Answer::Applied(Applied::Unlinked(Removed::Absent))) => {}
            Ok(Answer::Applied(_)) => {
                self.least += by;
                self.most += by;
            }
            Ok(refused) => panic!("the vertices are there: {refused:?}"),
            Err(Error::Uncertain) => {
                self.least += by.min(0);
                self.most += by.max(0);
            }
            Err(_) => {}
        }
    }
}

/// What came of work done at once.
struct Worked {
    changes: Vec<((Edge, i64), Result<Answer, Error>)>,
    checked: u64,
}

/// The run of one seed.
struct Run {
    cluster: Cluster,
    vertices: Vec<GlobalVertexId>,
    /// Every vertex there ever was, as far as was told.
    known: BTreeSet<GlobalVertexId>,
    /// The vertices a client asked to remove, and whether it was told one
    /// went.
    removed: BTreeMap<GlobalVertexId, Went>,
    told: BTreeMap<Edge, Told>,
    seen: Seen,
}

/// What a client was told of a vertex it asked to remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Went {
    Perhaps,
    Surely,
}

/// What a run saw, over all its steps.
#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    /// How many traversals of some edges were checked.
    checked: u64,
    /// How many partitions went from one shard to the other.
    moved: u64,
    /// How many changes and checked traversals came out while one was
    /// handed over.
    meanwhile: u64,
    /// How many vertices went with edges at them.
    vanished: u64,
}

/// What goes on while clients change edges and follow them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Besides {
    Nothing,
    /// Partitions go from shard to shard.
    Moves,
    /// Vertices are removed, and others added in their place.
    Removals,
}

impl Run {
    async fn start(seed: u64) -> Self {
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let middle = Slot::new(MIDDLE).unwrap().start();
        assert_eq!(cluster.split(&middle).await, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let mut vertices = Vec::new();
        for vgp in PARTITIONS {
            let change = Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: Vec::new(),
            };
            let added = Direct::new(&cluster).change_graph(NamespaceId::DEFAULT, change);
            let Ok(Answer::Applied(Applied::Added(vertex))) = added.await else {
                panic!("a vertex");
            };
            vertices.push(vertex);
        }
        Self {
            cluster,
            known: vertices.iter().copied().collect(),
            vertices,
            removed: BTreeMap::new(),
            told: BTreeMap::new(),
            seen: Seen::default(),
        }
    }

    /// Hands a partition over from the shard that holds it to the other:
    /// whether it went, as far as the carrier was told.
    async fn hand_over(&self, vgp: u16) -> bool {
        let slot = |at| Slot::new(at).unwrap().start().to_vec();
        let span = Span::new(slot(vgp), End::Before(slot(vgp + 1))).unwrap();
        // The client knows a shard that changed from the registry.
        let shards = self.cluster.refresh().await;
        let to = shards
            .iter()
            .find(|shard| shard.id() != ShardId::META && !shard.keys().contains(span.start()));
        let Some(to) = to.map(Shard::id) else {
            return false;
        };
        let coordinator = Coordinator::new(&self.cluster);
        let handed = coordinator.hand_over(NamespaceId::DEFAULT, &span, to).await;
        let _learnt: Vec<Shard> = self.cluster.refresh().await;
        handed.is_ok()
    }

    /// Two changes to edges.
    fn changes(&self, rng: &mut Rng) -> Vec<(Edge, i64)> {
        let mut change = || {
            let from = *rng.pick(&self.vertices[..3]).unwrap();
            let to = *rng.pick(&self.vertices).unwrap();
            ((from, to), if rng.chance(500) { 1 } else { -1 })
        };
        vec![change(), change()]
    }

    /// Makes `changes` and two traversals, all at once: how each change
    /// came out, and how many traversals were checked.
    async fn at_once(&self, changes: Vec<(Edge, i64)>) -> Worked {
        let changing = join_all(changes.iter().map(|&((from, to), by)| {
            let ends = Ends::new(from, FOLLOWS, to);
            let change = if by > 0 {
                Change::AddEdge(ends)
            } else {
                Change::RemoveEdge(ends)
            };
            Direct::new(&self.cluster).change_graph(NamespaceId::DEFAULT, change)
        }));
        let reading = join_all([self.traverse(), self.traverse()]);
        let (answers, read) = join(changing, reading).await;
        Worked {
            changes: changes.into_iter().zip(answers).collect(),
            checked: read.into_iter().sum(),
        }
    }

    /// Hears what came of `worked`: how much of it came out.
    fn hear(&mut self, worked: &Worked) -> u64 {
        for ((edge, by), answer) in &worked.changes {
            if let Ok(Answer::Refused(refusal)) = answer {
                assert!(self.explains(*edge, *refusal), "{edge:?}: {refusal:?}");
                continue;
            }
            self.told.entry(*edge).or_default().hear(*by, answer);
        }
        self.seen.checked += worked.checked;
        let made = worked.changes.iter().filter(|(_, answer)| answer.is_ok());
        worked.checked + u64::try_from(made.count()).unwrap()
    }

    /// Two changes to edges and two traversals, all at once.
    async fn work(&mut self, rng: &mut Rng) {
        let changes = self.changes(rng);
        let worked = self.at_once(changes).await;
        let _much = self.hear(&worked);
    }

    /// Whether `refusal` of a change to `edge` is for an end of it that a
    /// client asked to remove.
    fn explains(&self, edge: Edge, refusal: Refusal) -> bool {
        let ends = <[GlobalVertexId; 2]>::from(edge);
        ends.into_iter().any(|end| self.is_gone(end, refusal))
    }

    /// Whether `refusal` says that `vertex` is not there, and a client asked
    /// to remove it.
    fn is_gone(&self, vertex: GlobalVertexId, refusal: Refusal) -> bool {
        let missing = Refusal::Failed {
            vgp: vertex.vgp(),
            failure: Failure::Missing,
        };
        refusal == missing && self.removed.contains_key(&vertex)
    }

    /// Removes a vertex while two changes and two traversals go on, and adds
    /// another to its partition.
    async fn replace_vertex(&mut self, rng: &mut Rng) {
        let vertex = *rng.pick(&self.vertices).unwrap();
        let at = self.vertices.iter().position(|each| *each == vertex);
        let (at, vgp) = (at.unwrap(), vertex.vgp());
        let had = self.told.iter().any(|(edge, told)| {
            told.least > 0 && (edge.0 == vertex || edge.1 == vertex) && edge.0.vgp() != edge.1.vgp()
        });
        let changes = self.changes(rng);
        let change = |change| Direct::new(&self.cluster).change_graph(NamespaceId::DEFAULT, change);
        let removing = change(Change::RemoveNode(vertex));
        let (worked, answer) = join(self.at_once(changes), removing).await;
        let labels = Vec::new();
        let added = change(Change::AddNode { vgp, labels }).await;
        let went = match answer {
            Ok(Answer::Applied(Applied::Removed)) => Some(Went::Surely),
            // Picked again, as no other took its place: it went before.
            Ok(Answer::Refused(refusal)) if self.is_gone(vertex, refusal) => Some(Went::Surely),
            Ok(other) => panic!("the vertex was there: {other:?}"),
            Err(Error::Uncertain) => Some(Went::Perhaps),
            Err(_) => None,
        };
        if let Some(went) = went {
            let known = self.removed.entry(vertex).or_insert(went);
            *known = went.max(*known);
            self.seen.vanished += u64::from(had && went == Went::Surely);
        }
        if let Ok(Answer::Applied(Applied::Added(another))) = added {
            // The one it stands for may be there still, with its edges.
            self.vertices[at] = another;
            let _new = self.known.insert(another);
        }
        let _much = self.hear(&worked);
    }

    /// Works on, one thing after another, while a partition changes hands;
    /// every other time, the leader of one of the shards is cut off
    /// midway, for a while. The nodes are all up before.
    async fn work_past(&mut self, rng: &mut Rng) {
        self.cluster.heal();
        for id in self.cluster.down() {
            self.cluster.restart(id).unwrap();
        }
        let vgp = *rng.pick(&PARTITIONS).unwrap();
        let rounds: Vec<_> = (0..MEANWHILE).map(|_| self.changes(rng)).collect();
        let working = async {
            let mut worked = Vec::new();
            for changes in rounds {
                worked.push(self.at_once(changes).await);
            }
            worked
        };
        let (cut, shard) = (rng.chance(500), ShardId::new(1 + rng.below(2)));
        let [before, length] = [100, 2_000].map(|most| Duration::from_millis(rng.below(most)));
        let faults = async {
            SimRuntime::sleep(before).await;
            if let Some(leader) = self.cluster.leader_of(shard).filter(|_| cut) {
                self.cluster.isolate(leader);
                SimRuntime::sleep(length).await;
                self.cluster.heal();
            }
        };
        let (went, all, ()) = join3(self.hand_over(vgp), working, faults).await;
        for worked in &all {
            let much = self.hear(worked);
            self.seen.meanwhile += if went { much } else { 0 };
        }
        self.seen.moved += u64::from(went);
    }

    /// Every edge as of the moment of `snapshot`, with how often it is
    /// there, once both its ends agree on that; or why it cannot be read.
    async fn edges(&self, snapshot: &Snapshot<'_, Cluster>) -> Result<BTreeMap<Edge, i64>, Error> {
        let read = |way| {
            let reads = self
                .known
                .iter()
                .map(move |vertex| Neighbors::new(*vertex, FOLLOWS, way));
            reads.collect::<Vec<_>>()
        };
        let (leaves, enters) = (read(Direction::Outgoing), read(Direction::Incoming));
        let reads = join3(
            snapshot.read(&leaves),
            snapshot.read(&enters),
            snapshot.vertices(None),
        );
        let (out, into, listed) = reads.await;
        let listed: BTreeSet<_> = listed?.into_iter().collect();
        let mut leaving = BTreeMap::new();
        let mut entering = BTreeMap::new();
        for (at, found) in self.known.iter().zip(out?.into_iter().zip(into?)) {
            let (next, before) = match found {
                (Ok(next), Ok(before)) => (next, before),
                // Gone, or not there yet: no other vertex has an edge to it.
                (
                    Err(Refusal::Failed {
                        failure: Failure::Missing,
                        ..
                    }),
                    Err(_),
                ) => {
                    assert!(!listed.contains(at), "{at:?} is listed, and gone");
                    continue;
                }
                torn => panic!("{at:?} as of {:?}: {torn:?}", snapshot.moment()),
            };
            assert!(listed.contains(at), "{at:?} is there, and not listed");
            for to in next {
                *leaving.entry((*at, to)).or_default() += 1;
            }
            for from in before {
                *entering.entry((from, *at)).or_default() += 1;
            }
        }
        assert_eq!(leaving, entering, "both ends as of {:?}", snapshot.moment());
        Ok(leaving)
    }

    /// Follows edges three hops from every vertex as of now, and checks
    /// where that leads: 1 when there were edges to follow.
    async fn traverse(&self) -> u64 {
        let snapshot = Snapshot::now(&self.cluster, NamespaceId::DEFAULT);
        let start = self.vertices.first().copied();
        let steps = [
            Step::new(FOLLOWS, Direction::Outgoing),
            Step::new(FOLLOWS, Direction::Incoming),
            Step::new(FOLLOWS, Direction::Outgoing),
        ];
        // One after the other: other work commits in between.
        let Ok(reached) = snapshot.follow(start, &steps).await else {
            return 0;
        };
        let Ok(edges) = self.edges(&snapshot).await else {
            return 0;
        };
        let hop = |at: &BTreeSet<GlobalVertexId>, way: Direction| -> BTreeSet<GlobalVertexId> {
            let pairs = edges.keys().map(|(from, to)| match way {
                Direction::Incoming => (*to, *from),
                Direction::Outgoing | Direction::Undirected => (*from, *to),
            });
            pairs
                .filter(|(from, _)| at.contains(from))
                .map(|(_, to)| to)
                .collect()
        };
        if let Err(refusal) = reached {
            // The start was just removed: `edges` found it gone too.
            assert!(
                matches!(refusal, Refusal::Failed { failure, .. } if failure == Failure::Missing),
                "{refusal:?}"
            );
            let its = |edge: &Edge| Some(edge.0) == start || Some(edge.1) == start;
            assert!(!edges.keys().any(its), "none of a vertex that is gone");
            return 0;
        }
        let first = hop(&start.into_iter().collect(), Direction::Outgoing);
        let expected = hop(&hop(&first, Direction::Incoming), Direction::Outgoing);
        assert_eq!(reached, Ok(expected), "as of {:?}", snapshot.moment());
        u64::from(!edges.is_empty())
    }
}

fn crash_one(cluster: &mut Cluster, rng: &mut Rng) {
    if let Some(id) = rng.pick(&cluster.up()).copied() {
        cluster.crash(id).unwrap();
    }
}

fn restart_one(cluster: &mut Cluster, rng: &mut Rng) {
    if let Some(id) = rng.pick(&cluster.down()).copied() {
        cluster.restart(id).unwrap();
    }
}

fn run(seed: u64, besides: Besides) -> Seen {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut run = Run::start(seed).await;
        for _ in 0..STEPS {
            let cluster = &mut run.cluster;
            match rng.below(100) {
                0..20 if besides == Besides::Moves => run.work_past(&mut rng).await,
                0..20 if besides == Besides::Removals => run.replace_vertex(&mut rng).await,
                0..70 => run.work(&mut rng).await,
                70..78 => crash_one(cluster, &mut rng),
                78..90 => restart_one(cluster, &mut rng),
                90..95 => cluster
                    .leader()
                    .into_iter()
                    .for_each(|id| cluster.isolate(id)),
                _ => cluster.heal(),
            }
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        let settled = run.cluster.settle().await;
        settled.unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        // Past the deadline of every part left behind.
        SimRuntime::sleep(Duration::from_secs(10)).await;
        let snapshot = Snapshot::now(&run.cluster, NamespaceId::DEFAULT);
        let edges = run.edges(&snapshot).await.expect("the last read");
        for (edge, told) in &run.told {
            let held = edges.get(edge).copied().unwrap_or_default();
            let went = [edge.0, edge.1].map(|end| run.removed.get(&end).copied());
            if went.contains(&Some(Went::Surely)) {
                assert_eq!(held, 0, "seed {seed}: {edge:?} has an end that is gone");
                continue;
            }
            if went.contains(&Some(Went::Perhaps)) && held == 0 {
                continue;
            }
            assert!(
                (told.least..=told.most).contains(&held),
                "seed {seed}: {edge:?} is there {held} times, told {told:?}"
            );
        }
        run.cluster.shutdown().unwrap();
        run.seen
    })
}

#[test]
fn a_traversal_sees_every_edge_across_shards_whole() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let checked = each_seed(&seeds, |seed| run(seed, Besides::Nothing)).expect("every seed's run");
    let total: u64 = checked.iter().map(|seen| seen.checked).sum();
    assert!(total > 0, "traversals were read: {checked:?}");
}

/// The gate of moving partitions online: under traversals of several hops
/// and edges written across shards, partitions change hands, and no one is
/// refused or reads an edge by one end alone.
#[test]
fn partitions_change_hands_under_traversals_and_edges_across_shards() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let seen = each_seed(&seeds, |seed| run(seed, Besides::Moves)).expect("every seed's run");
    let sum = |of: fn(&Seen) -> u64| seen.iter().map(of).sum::<u64>();
    assert!(sum(|each| each.moved) > 0, "partitions went: {seen:?}");
    assert!(sum(|each| each.meanwhile) > 0, "work went on: {seen:?}");
}

/// Vertices go with their edges on both shards at once: no reader finds an
/// edge to one that is gone, nor does any stay behind.
#[test]
fn a_vertex_goes_with_its_edges_on_every_shard() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let seen = each_seed(&seeds, |seed| run(seed, Besides::Removals)).expect("every seed's run");
    let sum = |of: fn(&Seen) -> u64| seen.iter().map(of).sum::<u64>();
    assert!(sum(|each| each.vanished) > 0, "some had edges: {seen:?}");
    assert!(
        sum(|each| each.checked) > 0,
        "traversals were read: {seen:?}"
    );
}

/// Adds vertices with two neighbors in partition 9 and one in partition 1
/// before and after the shard that holds both splits between them.
fn place_past_a_split(seed: u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let add = |to, vgp| {
            let (vgp, labels) = (Vgp::new(vgp), Vec::new());
            let change = Change::AddNode { vgp, labels };
            Direct::new(to).change_graph(NamespaceId::DEFAULT, change)
        };
        let mut neighbors = Vec::new();
        for vgp in [1, 9, 9] {
            let Ok(Answer::Applied(Applied::Added(vertex))) = add(&cluster, vgp).await else {
                panic!("seed {seed}: a vertex");
            };
            neighbors.push(vertex);
        }
        let middle = Slot::new(MIDDLE).unwrap().start();
        let mut added = Vec::new();
        for step in 0..3 {
            if step == 1 {
                assert_eq!(cluster.split(&middle).await, Outcome::Acked, "split");
            }
            let direct = Direct::new(&cluster);
            let adding = (0..4).map(|_| direct.add_vertex(NamespaceId::DEFAULT, &[], &neighbors));
            for answer in join_all(adding).await {
                added.push(answer.unwrap().expect("room"));
            }
        }
        assert!(
            added.iter().all(|vertex| vertex.vgp() == Vgp::new(9)),
            "seed {seed}: beside most of its neighbors: {added:?}"
        );
        let distinct: BTreeSet<_> = added.iter().chain(&neighbors).collect();
        assert_eq!(distinct.len(), 15, "seed {seed}: each is one of its own");
        cluster.settle().await.unwrap();
        let reads: Vec<_> = added
            .iter()
            .map(|vertex| Neighbors::new(*vertex, FOLLOWS, Direction::Outgoing))
            .collect();
        let snapshot = Snapshot::now(&cluster, NamespaceId::DEFAULT);
        let found = snapshot.read(&reads).await.unwrap();
        assert!(
            found
                .iter()
                .all(|found| found.as_ref().is_ok_and(Vec::is_empty)),
            "seed {seed}: they are there: {found:?}"
        );
        cluster.shutdown().unwrap();
    });
}

#[test]
fn a_vertex_goes_beside_its_neighbors_past_a_split() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let _runs = each_seed(&seeds, place_past_a_split).expect("every seed's run");
}
