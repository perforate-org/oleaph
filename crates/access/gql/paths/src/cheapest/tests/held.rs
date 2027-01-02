//! What a search for the cheapest ways says that it takes.

use std::cmp;
use std::collections::HashMap;
use std::convert::Infallible;

use super::{Cheapest, Chosen, Cost, Held, Kept, Once, Priced, Side, TURNS, Taking, Wanted, cost};
use crate::cheapest::Apart;
use crate::cheapest::ground::Ground;
use crate::cheapest::tree::{Spot, Tree};

const PLAIN: Wanted = Wanted::new(Kept::All, Taking::OneWay);

/// How many edges lead from 0 to 1, all for as much.
const MANY: usize = 100;

fn side_by_side() -> Priced {
    let steps = (0..MANY).map(|edge| (edge, cost(1), 1));
    Priced::from([(0, steps.collect())])
}

#[test]
fn what_is_known_of_edges_takes_them_from_both_ends() {
    let mut ground = Ground::default();
    assert_eq!(ground.held().bytes(), 0);
    ground.add(Side::Begin, &side_by_side());
    let edges = size_of::<(usize, Cost, u8)>() * 2 * MANY;
    assert!(ground.held().bytes() > edges, "{:?}", ground.held());
}

#[test]
fn a_tree_takes_every_edge_that_it_comes_to_a_vertex_by() {
    let held = |wanted| {
        let mut tree = Tree::at(0, Apart::Nothing, wanted);
        let fits = |_| Ok::<_, Infallible>(());
        tree.read(&[0], &side_by_side(), fits).unwrap();
        tree.held().bytes()
    };
    let one = held(Wanted::new(Kept::One, Taking::OneWay));
    let more = held(PLAIN) - one;
    let edges = size_of::<(usize, Spot<u8, usize>)>() * (MANY - 1);
    assert!(more >= edges, "{more}");
}

#[test]
fn ways_whose_turn_is_to_come_take_their_edges() {
    // From each vertex two edges lead on to the next. So wherever the second of the ways leaves
    // the first, others may leave it too, and each of them is as long as what is left.
    const LONG: u64 = 90;
    let mut search = Cheapest::new(
        PLAIN.ranked(Chosen::Ways(2), Once::Nothing),
        [(0, LONG)],
        [],
    );
    let mut most = Held::default();
    for _ in TURNS {
        let told = |side| {
            let all = search.wanted(side).into_iter();
            let all = all.map(|vertex| {
                let far = match side {
                    Side::Begin => Some(vertex + 1).filter(|far| *far <= LONG),
                    Side::End => vertex.checked_sub(1),
                };
                let edges = far.into_iter().flat_map(|far| [(0_u64, far), (1, far)]);
                let edges = edges.map(|(edge, to)| (edge, cost(1), to));
                (vertex, edges.collect())
            });
            all.collect::<HashMap<_, Vec<_>>>()
        };
        let (begin, end) = (told(Side::Begin), told(Side::End));
        let fits = |held| {
            most = cmp::max_by_key(most, held, |held: &Held| held.bytes());
            Ok::<_, Infallible>(())
        };
        search.found(begin, end, fits).unwrap();
    }
    assert!(search.is_over());
    // What is found in the end holds none of those.
    let waiting = most.bytes() - search.held().bytes();
    let edges = usize::try_from((1..LONG).sum::<u64>()).unwrap();
    assert!(waiting > edges * size_of::<(u64, u64)>(), "{waiting}");
}

#[test]
fn a_search_asks_whether_what_it_holds_fits() {
    // Around a corner of a grid, each edge of which costs as much.
    let most_held = |wanted: Wanted, long: u64, fits: fn(Held) -> bool| {
        let lead = |(x, y): (u64, u64)| {
            let on = [(0_u64, (x + 1, y)), (1, (x, y + 1))].into_iter();
            let on = on.filter(|(_, far)| far.0.max(far.1) < long);
            on.map(|(edge, far)| (edge, cost(1), far)).collect()
        };
        let mut search = Cheapest::new(wanted, [], [(0, 0)]);
        let (mut refused, mut most) = (None, Held::default());
        for _ in TURNS {
            if search.is_over() || refused.is_some() {
                break;
            }
            let all = search.wanted(Side::Begin).into_iter();
            let told = all.map(|vertex| (vertex, lead(vertex))).collect();
            let found = search.found(told, HashMap::new(), |held| {
                most = cmp::max_by_key(most, held, |held: &Held| held.bytes());
                fits(held).then_some(()).ok_or(held)
            });
            refused = found.err();
            assert!(refused.is_some() || search.held().bytes() <= most.bytes());
        }
        assert!(search.is_over() || refused.is_some(), "a search ends");
        (refused, most)
    };
    let plain = Wanted::new(Kept::All, Taking::OneWay);
    let ranked = plain.ranked(Chosen::Ways(20), Once::Nothing);
    let [small, large, many] = [(plain, 10), (plain, 20), (ranked, 10)].map(|(wanted, long)| {
        let (refused, most) = most_held(wanted, long, |_| true);
        assert_eq!(refused, None);
        most.bytes()
    });
    // Of each vertex what the way there takes, and of the edges on from it.
    let each = (large - small).div_euclid(300);
    assert!((150..800).contains(&each), "{each}");
    // The ways to each, and what they are found by.
    assert!(many > 5 * small, "{many} {small}");
    for wanted in [plain, ranked] {
        let (refused, most) = most_held(wanted, 10, |held| held.bytes() <= 20_000);
        let refused = refused.unwrap();
        assert_eq!(refused, most, "it goes no further");
        assert!((20_000..40_000).contains(&refused.bytes()), "{refused:?}");
    }
}
