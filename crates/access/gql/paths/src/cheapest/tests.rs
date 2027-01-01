use std::cmp;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::Infallible;
use std::ops::Range;

use proptest::collection::vec;
use proptest::prelude::{Just, Strategy, prop_oneof};
use proptest::{prop_assert, prop_assert_eq, proptest};

use super::{Cheapest, Chosen, Cost, Held, Kept, Once, Side, Taking, Wanted};

/// An edge: its number, the vertices it leads from and to, and what it costs.
type Edge = (usize, u8, u8, u64);

type Priced = super::Priced<u8, usize>;

const VERTICES: u8 = 6;

/// More edges than any of the ways has that are looked for: each after the cheapest goes round
/// once more than another at most.
const LONGEST: usize = 33;

/// No search takes more turns: each comes to all of the few vertices at once at most.
const TURNS: Range<usize> = 0..100;

/// So many quarters.
fn cost(parts: u64) -> Cost {
    let part = Cost::new(0, 2_500_000_000_000_000_000).unwrap();
    (1..parts).fold(part, |cost, _| cost.and(part))
}

/// How `edges` lead on, for searches that take them as `led` says and begin or end where they
/// are read.
fn priced(edges: &[Edge], led: Led, side: Side) -> Priced {
    let mut priced = Priced::new();
    let mut add = |from, step| priced.entry(from).or_default().push(step);
    for (edge, from, to, parts) in edges.iter().copied() {
        let (from, to) = match side {
            Side::Begin => (from, to),
            Side::End => (to, from),
        };
        add(from, (edge, cost(parts), to));
        if led.turns(edge) && from != to {
            add(to, (edge, cost(parts), from));
        }
    }
    priced
}

/// Those of `priced` that lead from `wanted`.
fn told(priced: &Priced, wanted: &BTreeSet<u8>) -> Priced {
    let told = priced.iter().filter(|(vertex, _)| wanted.contains(vertex));
    told.map(|(vertex, steps)| (*vertex, steps.clone()))
        .collect()
}

/// Which edges there are: those one way, those either way, or those either way of which some may
/// be taken one way only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Led {
    On,
    Both,
    Mixed,
}

impl Led {
    const fn taking(self) -> Taking {
        match self {
            Self::On => Taking::OneWay,
            Self::Both | Self::Mixed => Taking::EitherWay,
        }
    }

    /// The ways of which `kept` are wanted.
    const fn wanted(self, kept: Kept) -> Wanted {
        let wanted = Wanted::new(kept, self.taking());
        match self {
            Self::On | Self::Mixed => wanted,
            Self::Both => wanted.mirrored(),
        }
    }

    /// Whether the edge of this number is taken the other way too.
    const fn turns(self, edge: usize) -> bool {
        match self {
            Self::On => false,
            Self::Both => true,
            Self::Mixed => edge.is_multiple_of(2),
        }
    }
}

/// Whether a way may take an edge twice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Again {
    Never,
    Free,
}

/// Every cheapest way from `begin` to `end` of at least `least` edges and at most `most`.
fn all(
    priced: &Priced,
    (begin, end): (u8, u8),
    (least, most): (usize, usize),
    again: Again,
) -> BTreeSet<Vec<usize>> {
    let mut ahead = vec![(Vec::new(), Cost::NOTHING, begin)];
    let mut found: BTreeMap<Cost, BTreeSet<Vec<usize>>> = BTreeMap::new();
    for length in 0..=most {
        for (way, cost, _) in ahead
            .iter()
            .filter(|(.., at)| *at == end && length >= least)
        {
            found.entry(*cost).or_default().extend([way.clone()]);
        }
        let best = found.keys().next().copied();
        let longer = ahead.iter().flat_map(|(way, near, at)| {
            let steps = priced.get(at).into_iter().flatten();
            let new = steps.filter(|(edge, ..)| again == Again::Free || !way.contains(edge));
            new.map(|(edge, cost, far)| {
                ([way.as_slice(), &[*edge]].concat(), near.and(*cost), *far)
            })
        });
        let longer = longer.filter(|(_, cost, _)| best.is_none_or(|best| *cost <= best));
        // Of the ways to one vertex, those that cost more than another as long are on none.
        let longer: Vec<_> = longer.collect();
        let mut cheapest: BTreeMap<u8, Cost> = BTreeMap::new();
        for (_, cost, at) in &longer {
            let known = cheapest.entry(*at).or_insert(*cost);
            *known = (*known).min(*cost);
        }
        let kept = longer.into_iter();
        ahead = kept
            .filter(|(_, cost, at)| again == Again::Never || cheapest.get(at) == Some(cost))
            .collect();
    }
    found
        .pop_first()
        .map_or_else(BTreeSet::new, |(_, ways)| ways)
}

/// `search` once it wants no more of `edges`.
fn over(mut search: Cheapest<u8, usize>, edges: &[Edge], led: Led) -> Cheapest<u8, usize> {
    let sides = [Side::Begin, Side::End].map(|side| priced(edges, led, side));
    for _ in TURNS {
        if search.is_over() {
            return search;
        }
        let begin = told(&sides[0], &search.wanted(Side::Begin));
        let end = told(&sides[1], &search.wanted(Side::End));
        let Ok(()) = search.found(begin, end, |_| Ok::<_, Infallible>(()));
    }
    panic!("it goes on forever")
}

fn edges() -> impl Strategy<Value = Vec<Edge>> {
    let parts = prop_oneof![1..4_u64, 1..12_u64];
    vec((0..VERTICES, 0..VERTICES, parts), 0..11).prop_map(|all| {
        let numbered = all.into_iter().enumerate();
        numbered
            .map(|(nth, (from, to, costs))| (nth, from, to, costs))
            .collect()
    })
}

fn led() -> impl Strategy<Value = Led> {
    prop_oneof![Just(Led::On), Just(Led::Both), Just(Led::Mixed)]
}

fn most() -> impl Strategy<Value = Option<usize>> {
    prop_oneof![Just(None), (0..5_usize).prop_map(Some)]
}

proptest! {
    #[test]
    fn the_cheapest_ways_are_all_found(
        edges in edges(),
        led in led(),
        least in 0..4_usize,
        most in most(),
        ends in vec((0..VERTICES, 0..VERTICES), 1..6),
    ) {
        let begin = priced(&edges, led, Side::Begin);
        let search = |kept| {
            let wanted = led.wanted(kept).long(least, most);
            over(Cheapest::new(wanted, ends.iter().copied(), []), &edges, led)
        };
        let (every, one) = (search(Kept::All), search(Kept::One));
        for asked in &ends {
            // One that is to be longer than it need be takes at most each vertex more.
            let longest = most.unwrap_or_else(|| least.saturating_add(usize::from(VERTICES)));
            let is_trail = least == 1 && led.taking() == Taking::EitherWay && asked.0 == asked.1;
            let again = if is_trail { Again::Never } else { Again::Free };
            let expected = all(&begin, *asked, (least, longest), again);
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
        led in led(),
        least in 0..4_usize,
        most in most(),
        starts in vec(0..VERTICES, 1..4),
    ) {
        let begin = priced(&edges, led, Side::Begin);
        let wanted = led.wanted(Kept::All).long(least, most);
        let search = Cheapest::new(wanted, [], starts.iter().copied());
        let search = over(search, &edges, led);
        for start in starts {
            let reached = search.reached(start);
            for end in (0..VERTICES).filter(|end| *end != start || least == 0) {
                let longest = most.unwrap_or_else(|| least.saturating_add(usize::from(VERTICES)));
                let expected = all(&begin, (start, end), (least, longest), Again::Free);
                let ways = search.ways((start, end), usize::MAX);
                prop_assert_eq!(ways.into_iter().collect::<BTreeSet<_>>(), expected.clone());
                prop_assert_eq!(reached.contains(&end), !expected.is_empty());
            }
        }
    }
}

fn chosen() -> impl Strategy<Value = Chosen> {
    prop_oneof![
        (1..5_usize).prop_map(Chosen::Ways),
        (1..4_usize).prop_map(Chosen::Lengths),
    ]
}

fn once() -> impl Strategy<Value = Once> {
    prop_oneof![
        Just(Once::Nothing),
        Just(Once::Edges),
        Just(Once::Inner),
        Just(Once::Vertices),
    ]
}

/// What a way from `start` costs and where it comes to, if it takes edges of `priced` and comes
/// `once` to some things.
fn walked(priced: &Priced, once: Once, start: u8, way: &[usize]) -> Vec<(Cost, u8)> {
    // An edge may lead on both ways.
    let mut ahead = vec![(Cost::NOTHING, vec![start])];
    for (nth, edge) in way.iter().enumerate() {
        let may = match once {
            Once::Edges => !way[..nth].contains(edge),
            Once::Nothing | Once::Inner | Once::Vertices => true,
        };
        let longer = ahead.iter().filter(|_| may).flat_map(|(cost, vertices)| {
            let steps = priced.get(vertices.last().unwrap()).into_iter().flatten();
            let steps = steps.filter(|(step, _, far)| {
                let inner = match once {
                    Once::Nothing | Once::Edges => &[],
                    Once::Inner => &vertices[1..],
                    Once::Vertices => &vertices[..],
                };
                let is_back = once == Once::Inner && nth > 0 && vertices[1..].contains(&start);
                step == edge && !inner.contains(far) && !is_back
            });
            steps.map(|(_, more, far)| (cost.and(*more), [vertices.as_slice(), &[*far]].concat()))
        });
        ahead = longer.collect();
    }
    ahead
        .into_iter()
        .map(|(cost, vertices)| (cost, *vertices.last().unwrap()))
        .collect()
}

/// What the ways cost from `start` to each vertex that take at least `least` edges and at most
/// `most`, and come `once` to some things, in order, as far as `up_to`.
fn costs(
    priced: &Priced,
    (start, end): (u8, u8),
    (least, most): (usize, usize),
    once: Once,
) -> Vec<Cost> {
    /// A way: what it costs, and its vertices and edges.
    type Way = (Cost, Vec<u8>, Vec<usize>);
    /// So many of the cheapest of each length to each vertex are enough.
    const ENOUGH: usize = 400;
    let mut ahead: Vec<Way> = vec![(Cost::NOTHING, vec![start], Vec::new())];
    let mut found = Vec::new();
    for length in 0..=most {
        let there = ahead.iter().filter(|(_, at, _)| at.last() == Some(&end));
        found.extend(there.filter(|_| length >= least).map(|(cost, ..)| *cost));
        let longer = ahead.iter().flat_map(|(cost, at, edges)| {
            let steps = priced.get(at.last().unwrap()).into_iter().flatten();
            let is_back = once == Once::Inner && at[1..].contains(&start);
            let steps = steps.filter(move |(edge, _, far)| match once {
                Once::Nothing => true,
                Once::Edges => !edges.contains(edge),
                Once::Inner => !is_back && !at[1..].contains(far),
                Once::Vertices => !at.contains(far),
            });
            steps.map(|(edge, more, far)| {
                let at = [at.as_slice(), &[*far]].concat();
                (cost.and(*more), at, [edges.as_slice(), &[*edge]].concat())
            })
        });
        let mut longer: Vec<Way> = longer.collect();
        if once == Once::Nothing {
            longer.sort_by_key(|(cost, ..)| *cost);
            let mut left = [ENOUGH; 256];
            longer.retain(|(_, at, _)| {
                let left = &mut left[usize::from(*at.last().unwrap())];
                let fewer = left.checked_sub(1);
                *left = fewer.unwrap_or_default();
                fewer.is_some()
            });
        }
        ahead = longer;
    }
    found.sort_unstable();
    found
}

/// Those of `costs` that are `chosen`.
fn those(costs: Vec<Cost>, chosen: Chosen) -> Vec<Cost> {
    match chosen {
        Chosen::Ways(most) => costs.into_iter().take(most).collect(),
        Chosen::Lengths(most) => {
            let first: BTreeSet<_> = costs.iter().copied().collect();
            let first: BTreeSet<_> = first.into_iter().take(most).collect();
            costs
                .into_iter()
                .filter(|cost| first.contains(cost))
                .collect()
        }
    }
}

proptest! {
    #[test]
    fn ways_are_found_in_order(
        edges in edges(),
        led in led(),
        (chosen, once) in (chosen(), once()),
        (least, most) in (0..4_usize, most()),
        ends in vec((0..VERTICES, 0..VERTICES), 1..4),
        starts in vec(0..VERTICES, 0..3),
    ) {
        let begin = priced(&edges, led, Side::Begin);
        let wanted = led.wanted(Kept::All).long(least, most).ranked(chosen, once);
        let search = Cheapest::new(wanted, ends.iter().copied(), starts.iter().copied());
        let search = over(search, &edges, led);
        let around = starts
            .iter()
            .flat_map(|start| (0..VERTICES).map(move |end| (*start, end)));
        for asked in ends.iter().copied().chain(around) {
            let longest = most.unwrap_or(LONGEST);
            let expected = those(costs(&begin, asked, (least, longest), once), chosen);
            let ways = search.ways(asked, usize::MAX);
            let different: BTreeSet<_> = ways.iter().collect();
            // Those by parallel vertices may take the same edges.
            prop_assert!(different.len() <= ways.len());
            let mut found = Vec::new();
            for way in &ways {
                let walked = walked(&begin, once, asked.0, way);
                let there = walked.iter().filter(|(_, end)| *end == asked.1);
                let cost = there.map(|(cost, _)| *cost).min();
                prop_assert!(cost.is_some(), "{:?}: {:?}", asked, way);
                found.extend(cost);
                prop_assert!(way.len() >= least && way.len() <= longest);
            }
            prop_assert_eq!(found, expected, "{:?}", asked);
        }
    }
}

/// How many vertices each turn of a search between 0 and `end` reads, by edges with two ends and
/// what they cost.
fn read(
    edges: impl IntoIterator<Item = (u32, u32, u64)>,
    end: u32,
) -> (Vec<usize>, Cheapest<u32, ()>) {
    read_for(Wanted::new(Kept::One, Taking::EitherWay), edges, end)
}

/// As [`read`], for the ways that are `wanted`.
fn read_for(
    wanted: Wanted,
    edges: impl IntoIterator<Item = (u32, u32, u64)>,
    end: u32,
) -> (Vec<usize>, Cheapest<u32, ()>) {
    let mut lead: super::Priced<u32, ()> = HashMap::new();
    for (from, to, parts) in edges {
        let cost = cost(parts);
        lead.entry(from).or_default().push(((), cost, to));
        lead.entry(to).or_default().push(((), cost, from));
    }
    let mut search = Cheapest::new(wanted, [(0, end)], []);
    let mut read = Vec::new();
    while !search.is_over() {
        assert!(TURNS.contains(&read.len()), "it goes on forever");
        let told = [Side::Begin, Side::End].map(|side| {
            let all = search.wanted(side).into_iter();
            let all = all.map(|vertex| (vertex, lead.get(&vertex).cloned().unwrap_or_default()));
            all.collect::<super::Priced<u32, ()>>()
        });
        read.push(told.iter().map(HashMap::len).sum());
        let [ahead, back] = told;
        let Ok(()) = search.found(ahead, back, |_| Ok::<_, Infallible>(()));
    }
    (read, search)
}

#[test]
fn what_is_as_far_as_halfway_is_not_read() {
    // Of the leaves around either end, one costs less than half of what the way does.
    let leaves = (10..60).map(|leaf| (leaf % 2, leaf, if leaf < 12 { 4 } else { 5 }));
    let (turns, search) = read(leaves.chain([(0, 1, 10)]), 1);
    assert_eq!(search.ways((0, 1), 9).len(), 1);
    assert_eq!(turns, [2, 2]);
}

#[test]
fn more_is_read_with_each_turn() {
    // Nothing leads to the end, which is read at once.
    let leaves = (1..=500).map(|leaf| (0, leaf, 1));
    let around = (1..=500).map(|leaf| (leaf, leaf + 500, 1));
    let end = [
        (5_000, 5_001, 1),
        (5_001, 5_002, 1),
        (5_002, 5_003, 1),
        (5_003, 5_004, 1),
    ];
    let (turns, search) = read(leaves.chain(around).chain(end), 5_000);
    assert!(search.ways((0, 5_000), 9).is_empty());
    assert_eq!(turns, [2, 129, 257, 501, 117]);
    assert!(search.held().vertices() > 1_000);
}

#[test]
fn nothing_is_read_where_no_way_can_end() {
    // All around the end is known at once.
    let leaves = (1..=500).map(|leaf| (0, leaf, 1));
    let (turns, search) = read(leaves, 1_000);
    assert!(search.ways((0, 1_000), 9).is_empty());
    assert_eq!(turns, [2]);
}

#[test]
fn a_way_back_takes_no_edge_twice_that_costs_half_of_it() {
    // There and back by the edge 0 costs as much as around by the others.
    let edges = [(0, 0, 1, 3), (1, 0, 2, 2), (2, 2, 3, 2), (3, 3, 0, 2)];
    for led in [Led::Both, Led::Mixed] {
        let wanted = led.wanted(Kept::All).long(1, None);
        let search = over(Cheapest::new(wanted, [(0, 0)], []), &edges, led);
        let ways: BTreeSet<_> = search.ways((0, 0), 9).into_iter().collect();
        let around = [vec![1, 2, 3], vec![3, 2, 1]];
        let expected = match led {
            Led::Both => around.as_slice(),
            Led::On | Led::Mixed => &around[..1],
        };
        assert_eq!(ways, expected.iter().cloned().collect(), "{led:?}");
    }
}

#[test]
fn a_way_back_by_edges_that_lead_either_way_is_read_from_one_side() {
    for (led, sides) in [(Led::Both, 1), (Led::Mixed, 2)] {
        let wanted = led.wanted(Kept::One).long(1, None);
        let search = Cheapest::<u8, usize>::new(wanted, [(0, 0)], []);
        let asked = [Side::Begin, Side::End].map(|side| search.wanted(side).len());
        assert_eq!(asked.iter().sum::<usize>(), sides, "{led:?}");
    }
}

#[test]
fn a_longer_way_that_costs_more_is_not_held() {
    // To each of a line there are ways of many lengths, of which the short one is the cheapest.
    let line = (0..5).map(|at| (usize::from(at), at, at + 1, 1));
    let loops = (0..5).map(|at| (usize::from(at) + 5, at, at, 1));
    let edges: Vec<_> = line.chain(loops).collect();
    let wanted = Led::On.wanted(Kept::One).long(0, Some(20));
    let search = over(Cheapest::new(wanted, [], [0]), &edges, Led::On);
    assert_eq!(search.ways((0, 5), 9), [vec![0, 1, 2, 3, 4]]);
    // Each vertex once, and each edge.
    assert_eq!(search.held().vertices(), 6 + 10);
}

#[test]
fn no_more_is_read_once_as_many_ways_are_known_as_are_wanted() {
    let leaves = (10..60).map(|leaf| (leaf % 2, leaf, 5));
    let wanted = Wanted::new(Kept::One, Taking::EitherWay);
    for (chosen, turns) in [(Chosen::Lengths(1), 1), (Chosen::Lengths(2), 3)] {
        let wanted = wanted.ranked(chosen, Once::Edges);
        let (read, search) = read_for(wanted, leaves.clone().chain([(0, 1, 1)]), 1);
        assert_eq!(search.ways((0, 1), 9).len(), 1);
        assert_eq!(read.len(), turns, "{chosen:?}");
    }
}

#[test]
fn too_many_ways_to_look_at_are_told() {
    // At each of 20 vertices there are two ways on, which cost the same.
    let steps = (0..20_u8).flat_map(|at| [(at, at + 1), (at, at + 1)]);
    let edges: Vec<_> = steps
        .enumerate()
        .map(|(nth, (from, to))| (nth, from, to, 1))
        .collect();
    let wanted = Led::On
        .wanted(Kept::One)
        .ranked(Chosen::Lengths(1), Once::Nothing);
    let search = over(Cheapest::new(wanted, [(0, 20)], []), &edges, Led::On);
    assert_eq!(search.held().vertices(), usize::MAX);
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
        while !search.is_over() && refused.is_none() {
            let all = search.wanted(Side::Begin).into_iter();
            let told = all.map(|vertex| (vertex, lead(vertex))).collect();
            let found = search.found(told, HashMap::new(), |held| {
                most = cmp::max_by_key(most, held, |held: &Held| held.bytes());
                fits(held).then_some(()).ok_or(held)
            });
            refused = found.err();
            assert!(refused.is_some() || search.held().bytes() <= most.bytes());
        }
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
