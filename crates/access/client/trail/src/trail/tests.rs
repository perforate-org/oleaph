//! What a trail tells while others change a simulated cluster, against what the
//! space holds in the end.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_client::{Controller, Direct, Shards};
use oleaph_feed::Act;
use oleaph_graph::{Change, Deed, EdgeValue, Ends, GlobalVertexId, Row};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Committee, Faults, Lie, Outcome, Rng};
use oleaph_storage::{Command, Deadline, Install, Lifetime, Recording, WriteBatch, group};
use openraft_rt_sim::SimRuntime;

use super::{Known, Trail};
use crate::{Follower, Moment};

const SPACE: SpaceId = SpaceId::DEFAULT;

/// A copy of the space, by what it was told alone.
#[derive(Debug, Default, PartialEq)]
struct Copy {
    held: BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)>,
    rows: BTreeMap<GlobalVertexId, Row>,
    edges: BTreeMap<(Ends, Option<EdgeValue>), usize>,
}

impl Copy {
    /// Does what changed at one moment: first what may add a vertex, and last
    /// what may take one away.
    fn follow(&mut self, moment: Moment) {
        let mut gone = Vec::new();
        let mut edges = Vec::new();
        for act in moment.acts {
            match act {
                Act::Put {
                    key,
                    value,
                    lifetime,
                } => {
                    let _was = self.held.insert(key, (value, lifetime));
                }
                Act::Removed(key) => {
                    let _was = self.held.remove(&key);
                }
                Act::Graph(Deed::Changed(row)) => {
                    let _was = self.rows.insert(row.vertex, *row);
                }
                Act::Graph(Deed::Gone(vertex)) => gone.push(vertex),
                Act::Graph(deed) => edges.push(deed),
                other => panic!("{other:?}"),
            }
        }
        for deed in edges {
            match deed {
                Deed::Linked(ends, value) => {
                    let has = |end| self.rows.contains_key(&end);
                    assert!(
                        has(ends.from()) && has(ends.to()),
                        "{ends:?} wants both ends"
                    );
                    let count = self.edges.entry((ends, value)).or_default();
                    *count = count.checked_add(1).unwrap();
                }
                Deed::Unlinked(ends, value) => {
                    let count = self.edges.get_mut(&(ends, value)).expect("it was told of");
                    *count = count.checked_sub(1).unwrap();
                }
                other @ (Deed::Changed(_) | Deed::Gone(_) | _) => panic!("{other:?}"),
            }
        }
        self.edges.retain(|_, count| *count > 0);
        for vertex in gone {
            let _was = self.rows.remove(&vertex);
        }
    }
}

/// Someone who changes a space.
struct Other<S> {
    rng: Rng,
    shards: S,
    space: SpaceId,
    vertices: Vec<GlobalVertexId>,
    edges: Vec<(Ends, Option<EdgeValue>)>,
}

impl<S: Shards + Sync> Other<S> {
    fn new(seed: u64, shards: S, space: SpaceId) -> Self {
        Self {
            rng: Rng::new(seed),
            shards,
            space,
            vertices: Vec::new(),
            edges: Vec::new(),
        }
    }

    fn pick(&mut self) -> Option<GlobalVertexId> {
        self.rng.pick(&self.vertices).copied()
    }

    async fn change(&self, change: Change) {
        let direct = Direct::new(&self.shards);
        let _answer = direct.change_graph(self.space, change).await.unwrap();
    }

    async fn write(&self, batch: WriteBatch) {
        let direct = Direct::new(&self.shards);
        let _version = direct.write(self.space, batch).await.unwrap();
    }

    async fn step(&mut self) {
        let key = format!("k{:02}", self.rng.below(30));
        match self.rng.below(12) {
            0..=2 => {
                let value = self.rng.below(100).to_string();
                self.write(WriteBatch::new().put(key, value)).await;
            }
            3 => {
                let end = Lifetime::Until(self.shards.now().after(Duration::from_secs(9_000)));
                self.write(WriteBatch::new().put_for(key, "ends", end))
                    .await;
            }
            4 => self.write(WriteBatch::new().delete(key)).await,
            5 | 6 => {
                let label = NodeLabel::new(u16::try_from(self.rng.below(3)).unwrap());
                let direct = Direct::new(&self.shards);
                let added = direct.add_vertex(self.space, &[label], &[]).await;
                self.vertices.push(added.unwrap().unwrap());
            }
            7 | 8 => {
                if let (Some(from), Some(to)) = (self.pick(), self.pick()) {
                    let label = u16::try_from(self.rng.below(3)).unwrap();
                    let ends = Ends::new(from, EdgeLabel::new(label), to);
                    // The edges of a label all carry something, or none does.
                    let value = (label == 2).then(|| EdgeValue::of(&self.rng.below(9)).unwrap());
                    self.change(link(ends, value)).await;
                    self.edges.push((ends, value));
                }
            }
            9 => {
                if let Some((ends, value)) = self.edges.pop() {
                    self.change(unlink(ends, value)).await;
                }
            }
            10 => {
                if let Some(vertex) = self.pick() {
                    let label = NodeLabel::new(7);
                    self.change(Change::AddNodeLabel { vertex, label }).await;
                    let record = group::record(vertex);
                    self.write(WriteBatch::new().put(record, key)).await;
                }
            }
            _ => {
                if let Some(vertex) = self.vertices.pop() {
                    self.edges
                        .retain(|(ends, _)| ends.from() != vertex && ends.to() != vertex);
                    let record = group::record(vertex);
                    self.write(WriteBatch::new().delete(record)).await;
                    self.change(Change::RemoveNode(vertex)).await;
                }
            }
        }
    }
}

fn link(ends: Ends, value: Option<EdgeValue>) -> Change {
    value.map_or(Change::AddEdge(ends), |value| Change::AddEdgeWithValue {
        ends,
        value,
    })
}

fn unlink(ends: Ends, value: Option<EdgeValue>) -> Change {
    value.map_or(Change::RemoveEdge(ends), |value| {
        Change::RemoveEdgeWithValue { ends, value }
    })
}

/// Has the shards of a new cluster keep what they change.
async fn kept(seed: u64) -> Cluster {
    let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
    cluster.settle().await.unwrap();
    for shard in cluster.shards() {
        let recording = Command::Install(Install::Recording(Recording::Changes));
        let _done = cluster.propose_in(shard.id(), recording).await.unwrap();
    }
    cluster
}

/// Has `trail` tell `copy` of more.
async fn follow<S: Shards + Sync>(trail: &mut Trail<S>, copy: &mut Copy, until: Deadline) {
    match trail.next(until).await {
        Ok(moments) => moments.into_iter().for_each(|moment| copy.follow(moment)),
        Err(error) => assert!(error.is_passing(), "{error}"),
    }
}

/// Has `other` make `steps` changes, while `trail` tells `copy` of more.
async fn changing<O: Shards + Sync, S: Shards + Sync>(
    other: &mut Other<O>,
    steps: usize,
    trail: &mut Trail<S>,
    copy: &mut Copy,
) {
    for _ in 0..steps {
        Box::pin(other.step()).await;
        follow(trail, copy, other.shards.now()).await;
    }
}

/// All that the space holds by now, and what the trail tells of it.
async fn caught_up<S: Shards + Sync>(trail: &mut Trail<S>, copy: &mut Copy, shards: &impl Shards) {
    SimRuntime::sleep(Duration::from_millis(50)).await;
    let now = shards.now();
    while trail.known() != Known::All || trail.told() < now {
        follow(trail, copy, shards.now()).await;
        SimRuntime::sleep(Duration::from_millis(50)).await;
    }
}

fn all(cluster: &Arc<Cluster>) -> Trail<Arc<Cluster>> {
    Trail::of_all(Follower::new(Arc::clone(cluster), SPACE, cluster.now()))
}

//= docs/changes.md#what-it-promises
//# **The first copy fits what follows.** It is read in parts while others go on
//# writing.
#[test]
fn a_copy_made_while_others_change_the_space_comes_to_what_it_holds() {
    for seed in 1..=8 {
        SimRuntime::with_seed(seed).block_on(async {
            let cluster = Arc::new(kept(seed).await);
            let mut other = Other::new(seed, Arc::clone(&cluster), SPACE);
            for _ in 0..60 {
                other.step().await;
            }
            let (mut trail, mut copy) = (all(&cluster), Copy::default());
            changing(&mut other, 20, &mut trail, &mut copy).await;
            assert_eq!(cluster.split(b"k15").await, Outcome::Acked);
            changing(&mut other, 40, &mut trail, &mut copy).await;
            caught_up(&mut trail, &mut copy, &cluster).await;
            let (mut again, mut whole) = (all(&cluster), Copy::default());
            caught_up(&mut again, &mut whole, &cluster).await;
            assert!(!whole.held.is_empty() && !whole.edges.is_empty());
            assert_eq!(copy, whole, "seed {seed}");
        });
    }
}

#[test]
fn whoever_knows_what_there_was_is_told_only_what_changes() {
    SimRuntime::with_seed(3).block_on(async {
        let cluster = Arc::new(kept(3).await);
        let put = |key: &str| WriteBatch::new().put(key, "v");
        let direct = Direct::new(&*cluster);
        let _before = direct.write(SPACE, put("a")).await.unwrap();
        let follower = Follower::new(Arc::clone(&cluster), SPACE, cluster.now());
        let (mut trail, mut copy) = (Trail::on(follower), Copy::default());
        assert_eq!(trail.known(), Known::All);
        // What commits at the very moment is not after it.
        SimRuntime::sleep(Duration::from_millis(50)).await;
        let _after = direct.write(SPACE, put("b")).await.unwrap();
        caught_up(&mut trail, &mut copy, &cluster).await;
        let held: Vec<_> = copy.held.keys().collect();
        assert_eq!(held, [b"b"]);
    });
}

//= docs/changes.md#what-it-promises
//# One that lies can neither make a change up nor hide one.
#[test]
fn a_member_that_lies_changes_nothing_of_what_a_committee_tells() {
    for (seed, lie) in [(1, Lie::Values), (2, Lie::Silence), (3, Lie::Values)] {
        SimRuntime::with_seed(seed).block_on(async {
            let mut cluster = Cluster::start(seed, 4, Faults::default()).unwrap();
            cluster.settle().await.unwrap();
            let liar = cluster.ids()[0];
            let committee = Committee::charter(&cluster, seed, Some((liar, lie))).await;
            let committee = committee.unwrap();
            let _terms = committee.control().await.unwrap();
            // The committee keeps what a client learns.
            cluster.shutdown().unwrap();
            let (space, writer) = (committee.space(), committee.client(1));
            assert!(writer.learn().await);
            let recording = Install::Recording(Recording::Changes);
            let controller = Controller::new(&writer);
            let installed = Box::pin(controller.install(space, &recording)).await;
            installed.unwrap();
            let mut other = Other::new(seed, writer, space);
            for _ in 0..20 {
                Box::pin(other.step()).await;
            }
            let all = |origin| {
                let client = committee.client(origin);
                let now = client.now();
                Trail::of_all(Follower::new(client, space, now))
            };
            let (mut trail, mut copy) = (all(2), Copy::default());
            changing(&mut other, 20, &mut trail, &mut copy).await;
            caught_up(&mut trail, &mut copy, &other.shards).await;
            let (mut again, mut whole) = (all(3), Copy::default());
            caught_up(&mut again, &mut whole, &other.shards).await;
            assert!(!whole.held.is_empty());
            assert_eq!(copy, whole, "seed {seed}");
        });
    }
}
