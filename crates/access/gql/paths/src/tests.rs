use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::ops::Range;

use lara_graph::Direction;
use proptest::collection::vec;
use proptest::prelude::{Just, Strategy, any, prop_oneof};
use proptest::{prop_assert, prop_assert_eq, proptest};

use super::held::bytes_in_order;
use super::reached::Reached;
use super::{Held, Kept, Ring, Route, Shortest, Side, Taking};

/// An edge: its number, and the vertices it leads from and to.
type Edge = (usize, u8, u8);

type Lead = super::Lead<u8, usize>;

const VERTICES: u8 = 7;

/// How `edges` lead on, for searches that take them as `taking` says and
/// begin or end where they are read.
fn lead(edges: &[Edge], taking: Taking, side: Side) -> Lead {
    let mut lead = Lead::new();
    let mut add = |from, step| lead.entry(from).or_default().push(step);
    for (edge, from, to) in edges.iter().copied() {
        let (from, to) = match side {
            Side::Begin => (from, to),
            Side::End => (to, from),
        };
        add(from, (edge, to));
        if taking == Taking::EitherWay && from != to {
            add(to, (edge, from));
        }
    }
    lead
}

/// Those of `lead` that lead from `wanted`.
fn told(lead: &Lead, wanted: &BTreeSet<u8>) -> Lead {
    let told = lead.iter().filter(|(vertex, _)| wanted.contains(vertex));
    told.map(|(vertex, steps)| (*vertex, steps.clone()))
        .collect()
}

/// Every way of the fewest edges, at least `least` and at most `most`, from
/// `begin` to `end`, that takes none twice.
fn all(lead: &Lead, (begin, end): (u8, u8), least: usize, most: usize) -> BTreeSet<Vec<usize>> {
    let mut ahead = vec![(Vec::new(), begin)];
    for length in 0..=most {
        let there = ahead.iter().filter(|(_, at)| *at == end);
        let found: BTreeSet<_> = there.map(|(way, _)| way.clone()).collect();
        if length >= least && !found.is_empty() {
            return found;
        }
        let longer = ahead.iter().flat_map(|(way, at)| {
            let steps = lead.get(at).into_iter().flatten();
            let new = steps.filter(|(edge, _)| !way.contains(edge));
            new.map(|(edge, far)| ([way.as_slice(), &[*edge]].concat(), *far))
        });
        ahead = longer.collect();
    }
    BTreeSet::new()
}

/// No search takes more turns, as a way passes each vertex once at most. One
/// that goes on forever may use up all memory before it is stopped.
const TURNS: Range<usize> = 0..100;

/// There is room for whatever a search holds.
const WHATEVER: fn(Held) -> Result<(), Infallible> = |_| Ok(());

/// `search` once it wants no more of `edges`.
fn over(mut search: Shortest<u8, usize>, edges: &[Edge], taking: Taking) -> Shortest<u8, usize> {
    let leads = [Side::Begin, Side::End].map(|side| lead(edges, taking, side));
    for _ in TURNS {
        if search.is_over() {
            return search;
        }
        let begin = told(&leads[0], &search.wanted(Side::Begin));
        let end = told(&leads[1], &search.wanted(Side::End));
        search.found(&begin, &end, WHATEVER).unwrap();
    }
    panic!("it goes on forever")
}

fn edges() -> impl Strategy<Value = Vec<Edge>> {
    vec((0..VERTICES, 0..VERTICES), 0..12).prop_map(|ends| {
        let numbered = ends.into_iter().enumerate();
        numbered.map(|(nth, (from, to))| (nth, from, to)).collect()
    })
}

fn taking() -> impl Strategy<Value = Taking> {
    prop_oneof![Just(Taking::OneWay), Just(Taking::EitherWay)]
}

fn most() -> impl Strategy<Value = Option<usize>> {
    prop_oneof![Just(None), (0..5_usize).prop_map(Some)]
}

proptest! {
    #[test]
    fn the_shortest_ways_are_all_found(
        edges in edges(),
        taking in taking(),
        most in most(),
        ends in vec((0..VERTICES, 0..VERTICES), 1..6),
    ) {
        let lead = lead(&edges, taking, Side::Begin);
        let search = |kept| Shortest::new(ends.iter().copied(), kept, most);
        let (every, one) = (search(Kept::All), search(Kept::One));
        let (every, one) = (over(every, &edges, taking), over(one, &edges, taking));
        for asked in &ends {
            let expected = all(&lead, *asked, 0, most.unwrap_or(edges.len()));
            let ways = every.ways(*asked, usize::MAX);
            prop_assert_eq!(ways.len(), expected.len());
            prop_assert_eq!(ways.into_iter().collect::<BTreeSet<_>>(), expected.clone());
            let way = one.ways(*asked, usize::MAX);
            prop_assert_eq!(way.len(), expected.len().min(1));
            prop_assert!(way.iter().all(|way| expected.contains(way)));
            prop_assert_eq!(every.ways(*asked, 2).len(), expected.len().min(2));
        }
    }

    #[test]
    fn ways_to_every_vertex_are_found_at_once(
        edges in edges(),
        taking in taking(),
        most in most(),
        starts in vec(0..VERTICES, 1..4),
    ) {
        let lead = lead(&edges, taking, Side::Begin);
        let search = Shortest::around(starts.iter().copied(), Kept::All, most);
        let search = over(search, &edges, taking);
        for start in starts {
            let reached = search.reached(start);
            for end in 0..VERTICES {
                let expected = all(&lead, (start, end), 0, most.unwrap_or(edges.len()));
                prop_assert_eq!(reached.contains(&end), !expected.is_empty());
                let ways = search.ways((start, end), usize::MAX);
                prop_assert_eq!(ways.into_iter().collect::<BTreeSet<_>>(), expected);
            }
        }
    }

    #[test]
    fn a_route_is_a_shortest_way(
        edges in edges(),
        taking in taking(),
        is_along in any::<bool>(),
        (begin, end) in (0..VERTICES, 0..VERTICES),
    ) {
        let direction = match (taking, is_along) {
            (Taking::OneWay, true) => Direction::Outgoing,
            (Taking::OneWay, false) => Direction::Incoming,
            (Taking::EitherWay, _) => Direction::Undirected,
        };
        let next = |taken, near: &u8| -> Vec<u8> {
            let side = if taken == Direction::Incoming { Side::End } else { Side::Begin };
            let steps = lead(&edges, taking, side).remove(near).unwrap_or_default();
            steps.into_iter().map(|(_, far)| far).collect()
        };
        let mut route = Route::between(begin, end, direction);
        for _ in TURNS {
            if let Some((taken, wanted)) = route.wanted() {
                route.found(wanted.iter().map(|near| next(taken, near)));
            }
        }
        prop_assert_eq!(route.wanted(), None);
        let whole = if direction == Direction::Incoming { (end, begin) } else { (begin, end) };
        let shortest = all(&lead(&edges, taking, Side::Begin), whole, 0, edges.len());
        let shortest = shortest.first().map(|way| way.len().saturating_add(1));
        let vertices = route.vertices();
        prop_assert_eq!(vertices.as_ref().map(Vec::len), shortest);
        if let Some(vertices) = vertices {
            prop_assert_eq!((vertices.first(), vertices.last()), (Some(&begin), Some(&end)));
            let mut steps = vertices.windows(2);
            prop_assert!(steps.all(|step| next(direction, &step[0]).contains(&step[1])));
        }
    }

    #[test]
    fn the_shortest_rings_are_all_found(
        edges in edges(),
        taking in taking(),
        most in most(),
        root in 0..VERTICES,
    ) {
        let lead = lead(&edges, taking, Side::Begin);
        let expected = all(&lead, (root, root), 1, most.unwrap_or(edges.len()));
        for (kept, times) in [(Kept::All, expected.len()), (Kept::One, expected.len().min(1))] {
            let mut ring = Ring::new(root, taking, kept, most);
            for _ in TURNS {
                let wanted: BTreeSet<_> = ring.wanted().collect();
                if !wanted.is_empty() {
                    ring.found(&told(&lead, &wanted));
                }
            }
            prop_assert_eq!(ring.wanted().next(), None);
            let ways = ring.ways(usize::MAX);
            prop_assert_eq!(ways.len(), times);
            prop_assert!(ways.iter().all(|way| expected.contains(way)));
        }
    }
}

/// How many vertices are read between the two ends of a path of four edges,
/// with `beside` more leaves at every vertex on it.
fn read(beside: usize) -> usize {
    let path = (0..4_u8).map(|at| (at, at.saturating_add(1)));
    let mut next = 5..;
    let leaves = (0..=4_u8).flat_map(|at| {
        next.by_ref()
            .take(beside)
            .map(move |leaf| (at, leaf))
            .collect::<Vec<_>>()
    });
    let edges = path.chain(leaves).enumerate();
    let edges: Vec<_> = edges.map(|(nth, (from, to))| (nth, from, to)).collect();
    let lead = lead(&edges, Taking::EitherWay, Side::Begin);
    let mut search = Shortest::new([(0, 4)], Kept::One, None);
    let mut read = Vec::new();
    while !search.is_over() {
        assert!(TURNS.contains(&read.len()), "it goes on forever");
        let [begin, end] = [Side::Begin, Side::End].map(|side| {
            let wanted = search.wanted(side);
            read.push(wanted.len());
            told(&lead, &wanted)
        });
        search.found(&begin, &end, WHATEVER).unwrap();
    }
    assert_eq!(search.ways((0, 4), 9), [[0, 1, 2, 3]]);
    read.into_iter().sum()
}

#[test]
fn both_ends_are_read_from_by_turns() {
    // The leaves of the last vertex on either side are not read.
    assert_eq!(read(0), 4);
    assert_eq!(read(10), 24);
}

#[test]
fn a_tree_grows_for_all_that_begin_there() {
    let mut search = Shortest::<u32, ()>::new((1..100).map(|end| (0, end)), Kept::One, None);
    assert_eq!(search.wanted(Side::Begin), BTreeSet::from([0]));
    assert!(search.wanted(Side::End).is_empty());
    let all = (1..100).map(|end| ((), end)).collect();
    let none = HashMap::new();
    search
        .found(&HashMap::from([(0, all)]), &none, WHATEVER)
        .unwrap();
    assert!(search.is_over());
    assert_eq!(search.held().vertices(), 199);
}

#[test]
fn a_ring_holds_what_it_came_to() {
    let mut ring = Ring::<u32, ()>::new(0, Taking::OneWay, Kept::One, None);
    assert_eq!(ring.held().vertices(), 1, "where it begins");
    ring.found(&HashMap::from([(0, vec![((), 1), ((), 2)])]));
    assert_eq!(ring.held().vertices(), 3);
}

#[test]
fn what_was_reached_is_not_reached_again() {
    let mut reached = Reached::at(0);
    assert_eq!(
        reached.grow(Kept::All, [('a', 0, 1), ('b', 0, 0)], |_| true),
        [1]
    );
    assert!(reached.grow(Kept::All, [('c', 1, 0)], |_| true).is_empty());
    assert_eq!(reached.held().vertices(), 2);
}

#[test]
fn of_several_edges_to_a_place_one_is_held_if_one_is_kept() {
    let held = |kept| {
        let mut reached = Reached::at(0);
        let steps = ('a'..='z').map(|edge| (edge, 0, 1));
        assert_eq!(reached.grow(kept, steps, |_| true), [1]);
        reached.held().bytes()
    };
    let more = held(Kept::All) - held(Kept::One);
    assert_eq!(more, 25 * size_of::<(char, i32)>());
}

#[test]
fn what_is_not_wanted_is_not_reached() {
    let mut reached = Reached::at(0);
    let steps = [('a', 0, 1), ('b', 0, 2)];
    assert_eq!(reached.grow(Kept::All, steps, |place| *place == 2), [2]);
}

#[test]
fn a_ring_tells_no_more_than_two_beginnings_apart() {
    // By each of five edges one comes to a vertex of its own, and from there to 9.
    let mut ring = Ring::<u32, u32>::new(0, Taking::EitherWay, Kept::One, None);
    ring.found(&HashMap::from([(0, (1..=5).map(|to| (to, to)).collect())]));
    assert_eq!(ring.held().vertices(), 6);
    let lead = (1..=5).map(|from| (from, vec![(from + 10, 9)]));
    ring.found(&lead.collect());
    assert_eq!(ring.held().vertices(), 8);
}

#[test]
fn a_map_in_order_makes_room_for_some_at_once() {
    let room = [0, 1, 11, 12].map(bytes_in_order::<u64>);
    assert_eq!(room, [0, 88, 88, 96]);
}

#[test]
fn a_search_asks_after_each_tree_whether_that_fits() {
    // Each of a hundred trees is to grow by all that leads from one vertex.
    let mut search = Shortest::around(1..=100_u32, Kept::One, None);
    let none = HashMap::new();
    let to_all = (1..=100).map(|start| (start, vec![((), 0)])).collect();
    search.found(&to_all, &none, WHATEVER).unwrap();
    assert_eq!(search.held().vertices(), 200);
    let from_it = HashMap::from([(0, (1..=100).map(|far| ((), far)).collect())]);
    let mut asked = Vec::new();
    let found = search.found(&from_it, &none, |held| {
        asked.push(held);
        if held.vertices() > 500 {
            Err(held)
        } else {
            Ok(())
        }
    });
    assert_eq!(found, Err(asked[3]));
    let vertices: Vec<_> = asked.iter().map(|held| held.vertices()).collect();
    assert_eq!(vertices, [299, 398, 497, 596]);
    assert!(asked.is_sorted_by_key(|held| held.bytes()));
    assert_eq!(search.held(), asked[3]);
}

#[test]
fn what_a_search_holds_is_what_it_takes() {
    let leaves = |many: u32| {
        let all = (1..=many).map(|far| (u64::from(far), far)).collect();
        HashMap::from([(0, all)])
    };
    let held = |many| {
        let mut ring = Ring::<u32, u64>::new(0, Taking::EitherWay, Kept::One, None);
        ring.found(&leaves(many));
        let mut search = Shortest::around([0_u32], Kept::One, None);
        search
            .found(&leaves(many), &HashMap::new(), WHATEVER)
            .unwrap();
        [ring.held().bytes(), search.held().bytes()]
    };
    let more = [held(1 << 12), held(1 << 10)];
    let [ring, search] = [0, 1].map(|of| (more[0][of] - more[1][of]).div_euclid(3 << 10));
    // A place, twice for the next turn, the edge to it and how many are there.
    let place = size_of::<(u32, Option<u64>)>();
    assert!((4 * place..8 * place + 64).contains(&ring), "{ring}");
    assert!((4 + 4 + 24 + 16..128).contains(&search), "{search}");
}
