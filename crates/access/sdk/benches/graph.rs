//! What a graph costs on a running cluster: the operations of `LinkBench`
//! (Armstrong et al., SIGMOD 2013), each alone and in its mix, and the
//! walks of a few hops it leaves out.
//!
//! ```sh
//! cargo bench -p oleaph-sdk --bench graph -- <client dir> <id>=<addr>,<key> \
//!     [nodes=20000] [degree=10] [seconds=5] [clients=1,16,64] [only=AddLink,TwoHops] \
//!     [charter=<file> namespace=<name>]
//! ```
//!
//! `charter` and `namespace` measure a graph in a Byzantine fault tolerant
//! namespace, which goes by its charter, and not in the default one.
//!
//! `only` leaves the mix out. A cluster splits a shard that is busy or large
//! on its own, which changes what is measured part way: have its nodes run
//! with `--split-busier` and `--split-above` out of reach, and split before.
//!
//! It first adds a graph to the default namespace. As in `LinkBench`, how
//! many edges leave a node and which nodes are asked for both follow a
//! power law, one apart from the other, and every client waits for an
//! answer before it asks again. Unlike it, an edge is told by its value as
//! well as its ends, so an update removes one and adds another, and no
//! payload is beside a node.
#![expect(
    clippy::print_stdout,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::float_arithmetic,
    reason = "a benchmark: a failure should stop it, and its sums are small"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use oleaph_client::Client;
use oleaph_join::{Entry, peer, resolve};
use oleaph_net::{Quic, Wall};
use oleaph_sdk::{Direction, EdgeLabel, Error, Graph, NodeId, NodeLabel, Property, Step};
use oleaph_shard::NamespaceId;

use {
    lara_graph as _, oleaph_data as _, oleaph_graph as _, oleaph_meta as _, oleaph_raft as _,
    oleaph_sim as _, oleaph_storage as _, openraft_rt_sim as _, proptest as _, thiserror as _,
};

const PERSON: NodeLabel = NodeLabel::new(0);
const LINKED: EdgeLabel<u64> = EdgeLabel::new(0);
const VERSION: Property<u64> = Property::new(0);

/// How the edges that leave a node fall off from the node of the most.
const DEGREE_SKEW: f64 = 0.6;

/// How requests fall off from the node asked for the most.
const ACCESS_SKEW: f64 = 0.7;

/// Requests in flight while the graph is loaded.
const LOADERS: u64 = 64;

/// The cluster, as its client sees it.
type Cluster = Client<Quic, Wall>;

/// A request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    GetNode,
    UpdateNode,
    DeleteNode,
    AddNode,
    ListLinks,
    GetLink,
    CountLinks,
    AddLink,
    DeleteLink,
    UpdateLink,
    TwoHops,
    ThreeHops,
    Common,
}

impl Op {
    /// Every operation, and its share of `LinkBench`'s mix, in thousandths.
    const ALL: [(Self, u64); 13] = [
        (Self::GetNode, 129),
        (Self::UpdateNode, 74),
        (Self::DeleteNode, 10),
        (Self::AddNode, 26),
        (Self::ListLinks, 507),
        (Self::GetLink, 5),
        (Self::CountLinks, 49),
        (Self::AddLink, 90),
        (Self::DeleteLink, 30),
        (Self::UpdateLink, 80),
        (Self::TwoHops, 0),
        (Self::ThreeHops, 0),
        (Self::Common, 0),
    ];

    fn drawn(dice: &mut Dice) -> Self {
        let mut at = dice.below(1_000);
        for (op, share) in Self::ALL {
            if at < share {
                return op;
            }
            at -= share;
        }
        Self::ListLinks
    }
}

/// Numbers at random, the same from the same seed (splitmix64).
#[derive(Debug, Clone)]
struct Dice(u64);

impl Dice {
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    const fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    /// Below `end`, `n` with a chance that falls as `n` to the `skew`.
    fn skewed(&mut self, end: u64, skew: f64) -> u64 {
        let unit = (self.next() >> 11) as f64 / (1_u64 << 53) as f64;
        let at = end as f64 * unit.powf(1.0 / (1.0 - skew));
        (at as u64).min(end - 1)
    }
}

/// The graph under load.
struct Loaded {
    shards: Cluster,
    namespace: NamespaceId,
    nodes: Vec<NodeId>,
    /// What tells one edge from the others between its ends.
    fresh: AtomicU64,
}

impl Loaded {
    const fn graph(&self) -> Graph<'_, Cluster> {
        Graph::new(&self.shards, self.namespace)
    }

    /// A node, some asked for more than others: which, has nothing to do
    /// with how many edges it has.
    fn asked_for(&self, dice: &mut Dice) -> NodeId {
        let count = self.nodes.len() as u64;
        let rank = dice.skewed(count, ACCESS_SKEW);
        self.nodes[(rank.wrapping_mul(0x9e37_79b1) % count) as usize]
    }

    fn any(&self, dice: &mut Dice) -> NodeId {
        self.nodes[dice.below(self.nodes.len() as u64) as usize]
    }

    /// Adds an edge from `from`, and answers where it leads.
    async fn link(&self, from: NodeId, dice: &mut Dice) -> Result<NodeId, Error> {
        let to = self.any(dice);
        let value = self.fresh.fetch_add(1, Ordering::Relaxed);
        let graph = self.graph();
        graph.add_edge_with_value(from, to, LINKED, value).await?;
        Ok(to)
    }

    /// Makes a request, and answers how long it took. What it needs to be
    /// told or to take away is found or made first, outside of that time.
    async fn request(&self, op: Op, dice: &mut Dice) -> Result<Duration, Error> {
        let graph = self.graph();
        let node = self.asked_for(dice);
        let leaving = Direction::Outgoing;
        let hop = Step::new(EdgeLabel::new(LINKED.id()), leaving);
        match op {
            Op::GetNode => timed(graph.property(node, VERSION)).await,
            Op::UpdateNode => timed(graph.set_property(node, VERSION, dice.next())).await,
            Op::AddNode => timed(graph.add_node_with_labels(&[PERSON])).await,
            Op::DeleteNode => {
                let doomed = graph.add_node_with_labels(&[PERSON]).await?;
                for _ in 0..5 {
                    let _to = self.link(doomed, dice).await?;
                }
                timed(graph.remove_node(doomed)).await
            }
            Op::ListLinks => timed(graph.edges_directed(node, LINKED, leaving)).await,
            Op::GetLink => {
                let to = graph.neighbors(node, LINKED).await?.first().copied();
                timed(graph.contains_edge(node, to.unwrap_or(node), LINKED)).await
            }
            Op::CountLinks => timed(graph.degree(node, LINKED, leaving)).await,
            Op::AddLink => timed(self.link(node, dice)).await,
            Op::DeleteLink => {
                let to = self.link(node, dice).await?;
                timed(graph.remove_edge(node, to, LINKED)).await
            }
            Op::UpdateLink => {
                let to = self.link(node, dice).await?;
                timed(async {
                    let _was = graph.remove_edge(node, to, LINKED).await?;
                    let value = self.fresh.fetch_add(1, Ordering::Relaxed);
                    graph.add_edge_with_value(node, to, LINKED, value).await
                })
                .await
            }
            Op::TwoHops => timed(graph.snapshot().follow(&[node], &[hop; 2])).await,
            Op::ThreeHops => timed(graph.snapshot().follow(&[node], &[hop; 3])).await,
            Op::Common => {
                let (other, seen) = (self.asked_for(dice), graph.snapshot());
                timed(seen.common_neighbors(node, other, LINKED, leaving)).await
            }
        }
    }

    /// Makes one request after another until `until`, of `op` or of the mix
    /// when there is none.
    async fn ask(&self, op: Option<Op>, mut dice: Dice, until: Instant) -> Tally {
        let mut tally = Tally::default();
        while Instant::now() < until {
            let op = op.unwrap_or_else(|| Op::drawn(&mut dice));
            match self.request(op, &mut dice).await {
                Ok(took) => tally.took.push((op, took)),
                Err(error) => tally.failed.push(error),
            }
        }
        tally
    }

    /// Has `clients` clients [ask](Self::ask) at once for `lasting`.
    async fn under(self: &Arc<Self>, op: Option<Op>, clients: u64, lasting: Duration) -> Tally {
        let until = Instant::now() + lasting;
        let client = |id: u64| {
            let loaded = Arc::clone(self);
            let dice = Dice(id.wrapping_mul(0x5851_f42d_4c95_7f2d));
            tokio::spawn(async move { loaded.ask(op, dice, until).await })
        };
        let mut all = Tally::default();
        for tally in join_all((1..=clients).map(client)).await {
            let tally = tally.expect("a client");
            all.took.extend(tally.took);
            all.failed.extend(tally.failed);
        }
        all
    }
}

/// How long `work` took.
async fn timed<T>(work: impl Future<Output = Result<T, Error>>) -> Result<Duration, Error> {
    let mut work = Box::pin(work);
    let started = Instant::now();
    let _done = work.as_mut().await?;
    Ok(started.elapsed())
}

/// What clients saw.
#[derive(Debug, Default)]
struct Tally {
    took: Vec<(Op, Duration)>,
    failed: Vec<Error>,
}

impl Tally {
    /// Prints a line of what was seen of `op`, or of all of them.
    fn print(&self, name: &str, op: Option<Op>, clients: u64, lasting: Duration) {
        let asked = |(of, _): &&(Op, Duration)| op.is_none_or(|op| op == *of);
        let mut took: Vec<_> = self
            .took
            .iter()
            .filter(asked)
            .map(|(_, took)| *took)
            .collect();
        took.sort_unstable();
        let Some(last) = took.len().checked_sub(1) else {
            return println!("{name:<16}{clients:>5}  none; {:?}", self.failed.first());
        };
        let at = |share: f64| took[(last as f64 * share) as usize].as_secs_f64() * 1e3;
        println!(
            "{name:<16}{clients:>5}{:>10.0}/s{:>9.3}{:>9.3}{:>9.3} ms  {} failed{}",
            took.len() as f64 / lasting.as_secs_f64(),
            at(0.5),
            at(0.99),
            at(0.999),
            self.failed.len(),
            self.failed
                .first()
                .map(|error| format!(": {error}"))
                .unwrap_or_default(),
        );
    }
}

/// Adds `nodes` nodes, and `degree` edges to each on average.
async fn load((shards, namespace): (Cluster, NamespaceId), nodes: u64, degree: u64) -> Arc<Loaded> {
    let mut loaded = Loaded {
        shards,
        namespace,
        nodes: Vec::new(),
        fresh: AtomicU64::new(0),
    };
    let started = Instant::now();
    let graph = loaded.graph();
    let adding = (0..LOADERS).map(async |loader| {
        let mut added = Vec::new();
        for _ in (loader..nodes).step_by(LOADERS as usize) {
            added.push(graph.add_node_with_labels(&[PERSON]).await.expect("a node"));
        }
        added
    });
    let added = join_all(adding).await.concat();
    let took = started.elapsed().as_secs_f64();
    println!("{nodes} nodes in {took:.1} s");
    loaded.nodes = added;

    let (loaded, linking_since) = (Arc::new(loaded), Instant::now());
    let share = (nodes * degree).div_ceil(LOADERS);
    let linking = (1..=LOADERS).map(|loader| {
        let loaded = Arc::clone(&loaded);
        tokio::spawn(async move {
            let mut dice = Dice(loader);
            for _ in 0..share {
                let from = dice.skewed(nodes, DEGREE_SKEW);
                let from = loaded.nodes[from as usize];
                let _to = loaded.link(from, &mut dice).await.expect("an edge");
            }
        })
    });
    for linked in join_all(linking).await {
        linked.expect("a loader");
    }
    let (edges, linking_took) = (share * LOADERS, linking_since.elapsed().as_secs_f64());
    println!("{edges} edges in {linking_took:.1} s");
    loaded
}

/// What the command line sets as `name=<what>`.
fn set(name: &str) -> Option<String> {
    std::env::args().find_map(|arg| Some(arg.strip_prefix(name)?.strip_prefix('=')?.to_owned()))
}

/// The numbers the command line sets as `name=<number>`, or else `otherwise`.
fn setting(name: &str, otherwise: &str) -> Vec<u64> {
    let set = set(name).unwrap_or_else(|| otherwise.to_owned());
    set.split(',')
        .map(|number| number.parse().expect("a number"))
        .collect()
}

#[tokio::main]
async fn main() {
    let mut words = std::env::args().skip(1).filter(|arg| arg != "--bench");
    let (Some(dir), Some(at)) = (words.next(), words.next()) else {
        return println!("skipped: it needs a cluster, <client dir> <id>=<addr>,<key>");
    };
    let charters = set("charter").into_iter().map(Into::into).collect();
    let entry = Entry::new(dir, vec![peer(&at).expect("a node")], charters);
    let (_endpoint, client) = entry.join().await.expect("a cluster");
    let namespace = match set("namespace") {
        Some(name) => resolve(&client, &name.parse().expect("a name")).await,
        None => Ok(NamespaceId::DEFAULT),
    };
    let namespace = namespace.expect("a namespace");

    let lasting = Duration::from_secs(setting("seconds", "5")[0]);
    let crowds = setting("clients", "1,16,64");
    let loaded = load(
        (client, namespace),
        setting("nodes", "20000")[0],
        setting("degree", "10")[0],
    )
    .await;

    println!(
        "{:<16}{:>5}{:>12}{:>9}{:>9}{:>9}",
        "", "at once", "", "p50", "p99", "p99.9"
    );
    let only = set("only");
    let measured = |op: Op| {
        let mut names = only.iter().flat_map(|names| names.split(','));
        only.is_none() || names.any(|name| name == format!("{op:?}"))
    };
    for (op, _) in Op::ALL.into_iter().filter(|(op, _)| measured(*op)) {
        for clients in &crowds {
            let seen = loaded.under(Some(op), *clients, lasting).await;
            seen.print(&format!("{op:?}"), None, *clients, lasting);
        }
    }
    for clients in crowds.into_iter().filter(|_| only.is_none()) {
        let seen = loaded.under(None, clients, lasting).await;
        seen.print("mix", None, clients, lasting);
        for (op, _) in Op::ALL.into_iter().filter(|(_, share)| *share > 0) {
            seen.print(&format!("  {op:?}"), Some(op), clients, lasting);
        }
    }
}
