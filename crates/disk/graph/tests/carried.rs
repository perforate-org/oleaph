//! Edges that carry values: both ends keep them alike, and a removal takes
//! the same one at both.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel, Value};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, EdgeIntent, EdgeIntents, EdgeValue, Ends, Error, Failure, GHOST,
    GlobalVertexId, Partitions, Refusal, Removed, Vgp,
};
use oleaph_pages as _;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

const WEIGHT: EdgeLabel = EdgeLabel::new(0);

fn value<V: Value>(value: &V) -> EdgeValue {
    EdgeValue::of(value).unwrap()
}

/// A vertex in each of `vgps`, each partition a graph of its own.
fn vertices<const N: usize>(vgps: [u32; N]) -> (Partitions, [GlobalVertexId; N]) {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let added = vgps.map(|vgp| {
        let vgp = Vgp::new(vgp);
        let labels = Vec::new();
        match partitions.apply(&Change::AddNode { vgp, labels }) {
            Ok(Applied::Added(vertex)) => vertex,
            other => panic!("{other:?}"),
        }
    });
    (partitions, added)
}

fn mistyped(result: Result<Applied, Error>) -> bool {
    let refusal = result.map_err(Refusal::from);
    matches!(
        refusal,
        Err(Refusal::Failed {
            failure: Failure::Mistyped,
            ..
        })
    )
}

fn ghosts(partitions: &Partitions) -> usize {
    let held = partitions
        .held()
        .filter_map(|tract| partitions.graph(tract.first()));
    held.map(|graph| graph.nodes_with_label(GHOST).count())
        .sum()
}

#[test]
fn an_edges_value_is_read_at_both_its_ends() {
    for vgps in [[1, 1], [1, 2]] {
        let (mut partitions, [a, b]) = vertices(vgps);
        let ends = Ends::new(a, WEIGHT, b);
        let value = value(&0.5_f32);
        let added = partitions.apply(&Change::AddEdgeWithValue { ends, value });
        assert_eq!(added, Ok(Applied::Linked));
        assert_eq!(partitions.edges_between(ends), Ok(vec![Some(value)]));
        let from = partitions.edges_directed(a, WEIGHT, Direction::Outgoing);
        assert_eq!(from, Ok(vec![(b, Some(value))]));
        let to = partitions.edges_directed(b, WEIGHT, Direction::Incoming);
        assert_eq!(to, Ok(vec![(a, Some(value))]));
        let found = partitions.neighbors(a, WEIGHT, Direction::Outgoing);
        assert_eq!(found, Ok(vec![b]));
        assert_eq!(partitions.degree(a, WEIGHT, Direction::Outgoing), Ok(1));
        assert_eq!(partitions.degree(a, WEIGHT, Direction::Incoming), Ok(0));
        let back = Ends::new(b, WEIGHT, a);
        assert_eq!(partitions.edges_between(back), Ok(vec![]), "the other way");
        assert_eq!(value.read::<f32>(), Some(0.5));
    }
}

#[test]
fn an_edge_that_carries_nothing_is_read_so() {
    let (mut partitions, [a, b]) = vertices([1, 2]);
    let ends = Ends::new(a, WEIGHT, b);
    for _ in 0..2 {
        let _added = partitions.apply(&Change::AddEdge(ends)).unwrap();
    }
    assert_eq!(partitions.edges_between(ends), Ok(vec![None, None]));
    let from = partitions.edges_directed(a, WEIGHT, Direction::Outgoing);
    assert_eq!(from, Ok(vec![(b, None), (b, None)]));
    let removed = partitions.apply(&Change::RemoveEdge(ends));
    assert_eq!(removed, Ok(Applied::Unlinked(Removed::Gone)));
    assert_eq!(partitions.edges_between(ends), Ok(vec![None]));
}

/// A label's edges in a graph all carry values of one type, or none:
/// an edge that differs is refused at whichever end finds it, and leaves
/// neither a half of itself nor a ghost.
#[test]
fn an_edge_of_another_type_is_refused_whole() {
    let (mut partitions, [a, b, c]) = vertices([1, 2, 3]);
    let first = Change::AddEdgeWithValue {
        ends: Ends::new(a, WEIGHT, b),
        value: value(&1_u32),
    };
    let _added = partitions.apply(&first).unwrap();
    let before = partitions.clone();
    for ends in [Ends::new(b, WEIGHT, c), Ends::new(c, WEIGHT, b)] {
        for value in [value(&1_i32), value(&1_u64)] {
            let refused = partitions.apply(&Change::AddEdgeWithValue { ends, value });
            assert!(mistyped(refused), "{refused:?}");
        }
        let refused = partitions.apply(&Change::AddEdge(ends));
        assert!(mistyped(refused), "{refused:?}");
    }
    assert!(partitions == before, "nothing changed");
    // Each partition has one that says which vertex is next.
    assert_eq!(ghosts(&partitions), 3 + 2, "those of the first edge");

    let plain = Ends::new(a, EdgeLabel::new(1), b);
    let _plain = partitions.apply(&Change::AddEdge(plain)).unwrap();
    let value = value(&1_u32);
    let refused = partitions.apply(&Change::AddEdgeWithValue { ends: plain, value });
    assert!(mistyped(refused), "values after none: {refused:?}");
}

/// Edges promised beside each other are of one type, though the label has
/// none yet.
#[test]
fn promises_of_one_label_are_of_one_type() {
    let (partitions, [a, b, c, beside]) = vertices([1, 2, 3, 1]);
    let promise = |to, value| EdgeIntent::link_with_value(Ends::new(a, WEIGHT, to), value);
    let promised = promise(b, value(&1_u32));
    let check = |intent: EdgeIntent| {
        let checked = partitions.check(&intent);
        checked.and_then(|()| partitions.check_room(&intent, &[&promised]))
    };
    assert_eq!(check(promise(c, value(&2_u32))), Ok(()), "alike");
    let refused = [
        promise(c, value(&2_i32)),
        EdgeIntent::link(Ends::new(a, WEIGHT, c)),
        EdgeIntent::link(Ends::new(beside, WEIGHT, c)),
    ];
    for intent in refused {
        let checked = check(intent).map(|()| Applied::Linked);
        assert!(mistyped(checked), "{checked:?}");
    }
    let elsewhere = [
        EdgeIntent::link(Ends::new(a, EdgeLabel::new(1), c)),
        EdgeIntent::link_with_value(Ends::new(c, WEIGHT, c), value(&2_i32)),
    ];
    for intent in elsewhere {
        assert_eq!(check(intent), Ok(()), "another label, or partition");
    }
    let one = EdgeIntent::unlink(Ends::new(a, WEIGHT, b));
    assert_eq!(partitions.check_room(&one, &[&promised]), Ok(()));
}

proptest! {
    /// Of several edges between two vertices, a removal takes one with the
    /// least value, at both ends, whether they are in one partition or two
    /// and in whatever order they came.
    #[test]
    fn both_ends_lose_the_same_edge(
        values in proptest::collection::vec(any::<u16>(), 1..12),
        to in 1_u32..3,
        removals in 1_usize..13,
    ) {
        let (mut partitions, [a, b]) = vertices([1, to]);
        let ends = Ends::new(a, WEIGHT, b);
        for carried in &values {
            let value = value(carried);
            let _added = partitions.apply(&Change::AddEdgeWithValue { ends, value }).unwrap();
        }
        let mut left: Vec<_> = values.iter().map(|carried| Some(value(carried))).collect();
        left.sort_unstable();
        for _ in 0..removals {
            let removed = partitions.apply(&Change::RemoveEdge(ends));
            let expected = if left.is_empty() { Removed::Absent } else { Removed::Gone };
            prop_assert_eq!(removed, Ok(Applied::Unlinked(expected)));
            left = left.into_iter().skip(1).collect();
            let leaving = partitions.edges_between(ends).unwrap();
            prop_assert_eq!(&leaving, &left);
            let mut entering: Vec<_> = partitions
                .edges_directed(b, WEIGHT, Direction::Incoming)
                .unwrap()
                .into_iter()
                .map(|(_, value)| value)
                .collect();
            entering.sort_unstable();
            prop_assert_eq!(&entering, &left);
        }
    }

    /// Removals in one part each take an edge of their own: those that name
    /// a value one that carries it, and the others the least of the rest.
    /// The part is refused when one finds none.
    #[test]
    fn each_removal_of_a_part_takes_an_edge_of_its_own(
        values in proptest::collection::vec(0..4_u16, 0..8),
        named in proptest::collection::vec(0..4_u16, 0..4),
        least in 0..4_usize,
        to in 1_u32..3,
    ) {
        let (mut partitions, [a, b]) = vertices([1, to]);
        let ends = Ends::new(a, WEIGHT, b);
        for carried in &values {
            let value = value(carried);
            let _added = partitions.apply(&Change::AddEdgeWithValue { ends, value }).unwrap();
        }
        let mut left = values;
        left.sort_unstable();
        let mut found = true;
        for name in &named {
            let at = left.iter().position(|carried| carried == name);
            found &= at.map(|at| left.remove(at)).is_some();
        }
        found &= least <= left.len();
        let leasts = (0..least).map(|_| EdgeIntent::unlink(ends));
        let named = named.iter().map(|name| EdgeIntent::unlink_with_value(ends, value(name)));
        let part: EdgeIntents = leasts.chain(named).collect();
        let checked = partitions.check_part(&part, []);
        prop_assert_eq!(checked, if found { Ok(()) } else { Err(Error::Absent) });
        if found {
            for intent in part.iter() {
                let effect = partitions.carry_out(intent).unwrap();
                prop_assert_eq!(effect.applied(), Applied::Unlinked(Removed::Gone));
            }
            let left: Vec<_> = left.iter().skip(least).map(|carried| Some(value(carried))).collect();
            prop_assert_eq!(partitions.edges_between(ends).unwrap(), left);
        }
    }
}

/// An edge that is to have no like is refused where there is one, whatever
/// the partitions of its ends, unless its part takes that one away; and it is
/// in the way of its like until it is decided.
#[test]
fn an_edge_that_is_to_have_no_like_finds_one_there() {
    for to in 1..3 {
        let (mut partitions, [a, b]) = vertices([1, to]);
        let ends = Ends::new(a, WEIGHT, b);
        let link = |number: u32| EdgeIntent::link_with_value(ends, value(&number));
        let unlink = |number: u32| EdgeIntent::unlink_with_value(ends, value(&number));
        for number in [3, 5] {
            assert_eq!(partitions.check(&link(number).alone()), Ok(()), "none yet");
            let _linked = partitions.carry_out(&link(number).alone()).unwrap();
        }
        let check =
            |part: &[EdgeIntent]| partitions.check_part(&part.iter().copied().collect(), []);
        for number in [3, 5] {
            assert_eq!(
                check(&[link(number).alone()]),
                Err(Error::Present),
                "{number}"
            );
            assert_eq!(check(&[link(number)]), Ok(()), "beside it");
        }
        assert_eq!(check(&[link(4).alone()]), Ok(()), "another value");
        assert_eq!(check(&[link(3).alone(), unlink(3)]), Ok(()), "in its place");
        assert_eq!(check(&[link(3).alone(), unlink(5)]), Err(Error::Present));
        assert_eq!(
            check(&[link(4), link(4).alone()]),
            Err(Error::Present),
            "both added"
        );
        let [leaving, entering] = link(3).alone().halves();
        for half in [leaving, entering] {
            assert_eq!(check(&[half]), Err(Error::Present), "at either end");
        }
    }
}
