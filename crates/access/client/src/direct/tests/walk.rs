//! Hops that the shards take on, and what two vertices share.

use std::collections::BTreeSet;

use futures_util::FutureExt as _;
use lara_graph::Direction;
use oleaph_graph::{GlobalVertexId, Step, Vgp};
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;
use proptest::collection::vec;
use proptest::prelude::*;

use super::Scripted;
use super::rows::Halves;
use crate::Snapshot;
use crate::remote::{AsOf, Call, Common, Look, Reply, Sight, Walk, Walked};
use crate::shards::Error;

fn step(halves: &Halves, direction: Direction) -> Step {
    Step::new(halves.related(), direction)
}

/// Where hops in `directions` lead from `starts`.
fn follow(
    halves: &Halves,
    starts: &[GlobalVertexId],
    directions: &[Direction],
) -> Vec<GlobalVertexId> {
    let steps: Vec<_> = directions.iter().map(|way| step(halves, *way)).collect();
    let snapshot = Snapshot::now(halves, NamespaceId::DEFAULT);
    let reached = snapshot.follow(starts.iter().copied(), &steps);
    let reached = reached.now_or_never().unwrap().unwrap().unwrap();
    reached.into_iter().collect()
}

/// What both of `of` have edges to in `direction`.
fn common(halves: &Halves, of: [GlobalVertexId; 2], direction: Direction) -> Vec<GlobalVertexId> {
    let snapshot = Snapshot::now(halves, NamespaceId::DEFAULT);
    let shared = snapshot.common(Common::new(of, step(halves, direction)));
    shared.now_or_never().unwrap().unwrap().unwrap()
}

/// A vertex and `count` others, each with an edge from it and one to it.
fn wheel(count: usize) -> (Halves, GlobalVertexId, Vec<GlobalVertexId>) {
    let halves = Halves::new();
    let hub = halves.node(1, 0);
    let spokes: Vec<_> = (0..count).map(|_| halves.node(2, 0)).collect();
    for spoke in &spokes {
        halves.edge(hub, *spoke);
        halves.edge(*spoke, hub);
    }
    halves.pass();
    (halves, hub, spokes)
}

/// What the first shard of `halves` answers of `walk`.
fn first(halves: &Halves, walk: Walk) -> Reply {
    let call = Call::AsOf(AsOf::new(
        Deadline::from_millis(100),
        vec![Look::Walk(walk)],
    ));
    halves.first(call)
}

const OUT: Direction = Direction::Outgoing;
const IN: Direction = Direction::Incoming;

#[test]
fn a_shard_takes_every_hop_among_its_own_vertices_at_once() {
    let halves = Halves::new();
    let nodes = [1, 2, 9, 10, 11].map(|vgp| halves.node(vgp, 0));
    for (from, to) in [(0, 1), (1, 0), (1, 2), (2, 3), (3, 4)] {
        halves.edge(nodes[from], nodes[to]);
    }
    halves.pass();
    assert_eq!(follow(&halves, &[nodes[2]], &[OUT, OUT]), vec![nodes[4]]);
    assert_eq!(halves.trips(), [2], "both hops");
    assert_eq!(
        follow(&halves, &[nodes[0]], &[OUT, OUT, OUT, OUT]),
        vec![nodes[0], nodes[2], nodes[4]]
    );
    assert_eq!(halves.trips(), [1, 1, 2, 1, 2], "two hops, then each apart");
    assert_eq!(follow(&halves, &[nodes[0]], &[]), vec![nodes[0]], "nowhere");
    assert_eq!(follow(&halves, &[], &[OUT]), vec![], "from nowhere");
    assert_eq!(halves.trips(), [0_u64; 0]);
}

#[test]
fn a_shard_that_holds_both_compares_what_they_lead_to() {
    let halves = Halves::new();
    let [a, b, c, d] = [1, 2, 9, 9].map(|vgp| halves.node(vgp, 0));
    for (from, to) in [(a, c), (a, c), (a, d), (b, c), (c, d), (a, b)] {
        halves.edge(from, to);
    }
    halves.pass();
    assert_eq!(common(&halves, [a, b], OUT), vec![c], "once");
    assert_eq!(halves.trips(), [1]);
    assert_eq!(common(&halves, [a, c], OUT), vec![d], "on two shards");
    assert_eq!(halves.trips(), [0_u64; 0], "each is read");
    halves.forget();
    assert_eq!(common(&halves, [c, d], IN), vec![a]);
    assert_eq!(halves.trips(), [1, 2], "once told");
}

#[test]
fn a_vertex_that_is_not_there_stops_a_walk() {
    let halves = Halves::new();
    let here = halves.node(1, 0);
    let gone = GlobalVertexId::new(Vgp::new(1), lara_graph::NodeId::new(9));
    halves.pass();
    let snapshot = Snapshot::now(&halves, NamespaceId::DEFAULT);
    let out = step(&halves, OUT);
    let walked = snapshot.follow([here, gone], &[out, out]).now_or_never();
    assert!(matches!(walked, Some(Ok(Err(_)))), "{walked:?}");
    for of in [[here, gone], [gone, here]] {
        let shared = snapshot.common(Common::new(of, out)).now_or_never();
        assert!(matches!(shared, Some(Ok(Err(_)))), "{shared:?}");
    }
}

#[test]
fn a_shard_hands_a_walk_back_once_it_did_enough() {
    let (halves, hub, spokes) = wheel(200);
    // Each two hops go on from 201 vertices along 400 edges, so a turn is
    // four hops, and sixteen turns are all of a call.
    let steps = [OUT; 65];
    let walk = Walk::new(vec![hub], steps.map(|way| step(&halves, way)).to_vec());
    let walked = Walked::new(64, Ok(vec![hub]));
    assert_eq!(
        first(&halves, walk),
        Reply::AsOf(vec![Sight::Walked(walked)])
    );
    assert_eq!(follow(&halves, &[hub], &steps), spokes);
    assert_eq!(halves.trips(), [1, 1]);
}

#[test]
fn a_shard_goes_on_from_so_many_vertices_at_most() {
    for (count, taken) in [(1024, 2), (1025, 1)] {
        let (halves, hub, spokes) = wheel(count);
        let walk = |starts| Walk::new(starts, vec![step(&halves, OUT); 2]);
        let reached = if taken == 2 {
            vec![hub]
        } else {
            spokes.clone()
        };
        let walked = Walked::new(taken, Ok(reached));
        assert_eq!(
            first(&halves, walk(vec![hub])),
            Reply::AsOf(vec![Sight::Walked(walked)])
        );
        let from_all = first(&halves, walk(spokes.clone()));
        let is_refused = matches!(from_all, Reply::Failed(_));
        assert_eq!(is_refused, count > 1024, "{from_all:?}");
        assert_eq!(follow(&halves, &spokes, &[OUT]), vec![hub], "cut up");
    }
}

#[test]
fn an_answer_that_shares_nothing_fails() {
    let of = [1, 2].map(|node| GlobalVertexId::new(Vgp::new(1), lara_graph::NodeId::new(node)));
    let common = Common::new(of, Step::new(lara_graph::EdgeLabel::new(2), OUT));
    for sight in [
        Sight::Value(None),
        Sight::Vertex(Ok(oleaph_graph::Found::Degree(1))),
    ] {
        let shards = Scripted::new([Reply::AsOf(vec![sight])]);
        let snapshot = Snapshot::now(&shards, NamespaceId::DEFAULT);
        let shared = snapshot.common(common).now_or_never().unwrap();
        assert!(matches!(shared, Err(Error::Failed(_))), "{shared:?}");
    }
}

fn ways() -> impl Strategy<Value = Vec<Direction>> {
    vec(prop_oneof![Just(OUT), Just(IN)], 0..5)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// However the vertices lie on the shards, and whatever the client
    /// knows of these, a walk comes to where its hops lead.
    #[test]
    fn a_walk_comes_to_where_its_hops_lead(
        edges in vec((0..8_usize, 0..8_usize), 0..20),
        starts in vec(0..8_usize, 0..3),
        ways in ways(),
        two in (0..8_usize, 0..8_usize),
    ) {
        let halves = Halves::new();
        let nodes = [1, 1, 2, 3, 8, 9, 9, 10].map(|vgp| halves.node(vgp, 0));
        for (from, to) in &edges {
            halves.edge(nodes[*from], nodes[*to]);
        }
        halves.pass();
        halves.forget();
        let hop = |from: &BTreeSet<usize>, way: Direction| -> BTreeSet<usize> {
            let edges = edges.iter().map(|(a, b)| if way == OUT { (a, b) } else { (b, a) });
            edges.filter(|(a, _)| from.contains(a)).map(|(_, b)| *b).collect()
        };
        let from: BTreeSet<_> = starts.iter().copied().collect();
        let to = ways.iter().fold(from, |at, way| hop(&at, *way));
        let at = |found: BTreeSet<usize>| found.into_iter().map(|node| nodes[node]).collect::<Vec<_>>();
        let starts: Vec<_> = starts.into_iter().map(|node| nodes[node]).collect();
        prop_assert_eq!(follow(&halves, &starts, &ways), at(to));
        halves.forget();
        let of = [two.0, two.1];
        let [one, other] = of.map(|node| hop(&BTreeSet::from([node]), OUT));
        let shared = at(one.intersection(&other).copied().collect());
        prop_assert_eq!(common(&halves, of.map(|node| nodes[node]), OUT), shared);
    }
}
