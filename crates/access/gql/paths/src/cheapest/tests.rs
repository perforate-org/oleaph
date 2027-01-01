use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use proptest::collection::vec;
use proptest::prelude::{Just, Strategy, prop_oneof};
use proptest::{prop_assert, prop_assert_eq, proptest};

use super::{Cheapest, Cost, Kept, Side, Taking, Wanted};

/// An edge: its number, the vertices it leads from and to, and what it costs.
type Edge = (usize, u8, u8, u64);

type Priced = super::Priced<u8, usize>;

const VERTICES: u8 = 6;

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
        search.found(begin, end);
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

/// How many vertices each turn of a search between 0 and `end` reads, by edges with two ends and
/// what they cost.
fn read(
    edges: impl IntoIterator<Item = (u32, u32, u64)>,
    end: u32,
) -> (Vec<usize>, Cheapest<u32, ()>) {
    let mut lead: super::Priced<u32, ()> = HashMap::new();
    for (from, to, parts) in edges {
        let cost = cost(parts);
        lead.entry(from).or_default().push(((), cost, to));
        lead.entry(to).or_default().push(((), cost, from));
    }
    let wanted = Wanted::new(Kept::One, Taking::EitherWay);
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
        search.found(ahead, back);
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
    assert!(search.held() > 1_000);
}
