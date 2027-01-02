use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::iter;

use proptest::array::uniform3;
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::{Just, Strategy, any, prop_oneof};
use proptest::test_runner::TestCaseError;
use proptest::{prop_assert, prop_assert_eq, proptest};

use crate::Side;

use super::part::{Along, Parts};
use super::{Asked, At, Chosen, Once, Part, Parted, Read, Seen, Sought, Told, Way};

mod held;

/// An edge: the vertices it leads from and to, and in which parts it is taken.
type Edge = (u8, u8, u8);

/// A part as it is made.
#[derive(Debug, Clone, Copy)]
struct Made {
    least: usize,
    most: Option<usize>,
    told: Told,
    asked: Asked,
    kept: Option<usize>,
}

const VERTICES: u8 = 3;

/// The longest ways that are listed one by one.
const LONGEST: usize = 6;

/// The most ways that are asked for of one search.
const MANY: usize = 5_000;

/// A part, a vertex, and those that are kept, or the ages of these.
type Place = (usize, u8, Vec<(usize, u8)>);

fn place(at: &At<u8, Own>) -> Place {
    let kept = at.kept().iter().map(|(of, own)| (*of, own.shown()));
    (at.part(), at.vertex(), kept.collect())
}

/// What later parts read of a vertex.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Own {
    /// Which it is.
    Itself(u8),
    /// How old it is; the younger the better.
    Age(u8),
}

impl Own {
    const fn shown(&self) -> u8 {
        match self {
            Self::Itself(shown) | Self::Age(shown) => *shown,
        }
    }
}

impl Seen for Own {
    type Like = Option<u8>;

    fn like(&self) -> Option<u8> {
        match self {
            Self::Itself(vertex) => Some(*vertex),
            Self::Age(_) => None,
        }
    }

    fn serves_for(&self, other: &Self) -> bool {
        self.shown() <= other.shown()
    }

    fn bytes(&self) -> usize {
        0
    }
}

/// What is asked of the edges and the vertices of a way.
#[derive(Debug, Clone, Copy)]
enum Asks {
    /// Something that has to do with every vertex that is kept.
    Something,
    /// That a vertex is older than each that is kept, by the ages of all.
    Older([u8; 3]),
}

impl Asks {
    /// What is read of `vertex`.
    fn seen(self, vertex: u8) -> Own {
        match self {
            Self::Something => Own::Itself(vertex),
            Self::Older(ages) => Own::Age(ages[usize::from(vertex)]),
        }
    }

    /// Whether a part may end at a vertex.
    fn may_end(self, place: &Place) -> bool {
        match self {
            Self::Something => is_well(place, 0),
            Self::Older(ages) => {
                let own = ages[usize::from(place.1)];
                place.2.iter().all(|(_, age)| own > *age)
            }
        }
    }

    fn may_take(self, place: &Place, edge: usize) -> bool {
        match self {
            Self::Something => is_well(place, edge),
            Self::Older(_) => true,
        }
    }
}

fn is_well((part, vertex, kept): &Place, edge: usize) -> bool {
    let kept = kept.iter();
    let kept = kept.flat_map(|(of, v)| iter::repeat_n(usize::from(*v), *of).chain([(*v).into()]));
    let all = kept.chain([edge, *part, (*vertex).into()]);
    all.sum::<usize>() % 7 != 1
}

/// The edges that are taken where `at` says.
fn asked_lead(edges: &[Edge], asks: Asks, at: &At<u8, Own>) -> Vec<(usize, u8)> {
    if at.side() == Side::Begin && at.read() == Read::All {
        return lead(edges, asks, &place(at));
    }
    let of_part = |(_, (.., parts)): &(usize, &Edge)| parts >> at.part() & 1 == 1;
    let all = edges.iter().enumerate().filter(of_part);
    let all = all.map(|(nth, (from, to, _))| match at.side() {
        Side::Begin => (*from, (nth, *to)),
        Side::End => (*to, (nth, *from)),
    });
    let here = all.filter(|(near, (edge, far))| {
        let from = if at.side() == Side::Begin { near } else { far };
        let is_so = || asks.may_take(&(at.part(), *from, Vec::new()), *edge);
        *near == at.vertex() && (at.read() == Read::Here || is_so())
    });
    here.map(|(_, step)| step).collect()
}

/// The edges that are taken at `place`.
fn lead(edges: &[Edge], asks: Asks, place: &Place) -> Vec<(usize, u8)> {
    let edges = edges.iter().enumerate();
    let edges = edges.filter(|(nth, (from, _, parts))| {
        *from == place.1 && parts >> place.0 & 1 == 1 && asks.may_take(place, *nth)
    });
    edges.map(|(nth, (_, to, _))| (nth, *to)).collect()
}

fn parts(made: &[Made]) -> impl Iterator<Item = Part> {
    let last = made.len().saturating_sub(1);
    made.iter().map(move |made| {
        let part = Part::of(made.least, made.most).ending(made.told, made.asked);
        let kept = made.kept.map(|until| until.min(last));
        kept.map_or(part, |until| part.kept_until(until))
    })
}

/// `search` once it is over.
fn searched(
    mut search: Parted<u8, usize, Own>,
    edges: &[Edge],
    (made, asks): (&[Made], Asks),
) -> Parted<u8, usize, Own> {
    for _ in 0..1_000 {
        if search.is_over() {
            return search;
        }
        assert!(
            search.held().vertices() < 6_000,
            "a search has an end to what it holds"
        );
        let wanted = search.wanted().iter();
        let lead = wanted.map(|at| (at.clone(), asked_lead(edges, asks, at)));
        let lead = lead.collect();
        let doubted = search.doubted().iter();
        let ends = doubted.filter(|at| {
            let is_asked = made[at.part()].asked == Asked::Something;
            !is_asked || at.read() == Read::Here || asks.may_end(&place(at))
        });
        let ends = ends.map(|at| (at.clone(), asks.seen(at.vertex())));
        let ends = ends.collect();
        search.found(lead, ends);
    }
    panic!("a search ends");
}

/// A way as it is listed: its edges, the vertices it comes to, and after how
/// many edges each of its parts ended.
#[derive(Debug, Clone)]
struct Listed {
    edges: Vec<usize>,
    vertices: Vec<u8>,
    ends: Vec<usize>,
}

impl Listed {
    fn at(&self, made: &[Made], asks: Asks) -> Place {
        let part = self.ends.len();
        let ends = self.ends.iter().enumerate();
        let kept = ends.filter(|(of, _)| made[*of].kept.is_some_and(|until| until >= part));
        let kept = kept.map(|(of, end)| (of, asks.seen(self.vertices[*end]).shown()));
        (part, self.vertices[self.edges.len()], kept.collect())
    }

    fn is_free(&self, once: Once) -> bool {
        let is_new =
            |vertices: &[u8]| vertices.iter().collect::<BTreeSet<_>>().len() == vertices.len();
        match once {
            Once::Nothing => true,
            Once::Edges => self.edges.iter().collect::<BTreeSet<_>>().len() == self.edges.len(),
            Once::Vertices => is_new(&self.vertices),
            Once::Inner => {
                let is_ring =
                    self.vertices.len() > 1 && self.vertices.first() == self.vertices.last();
                is_new(&self.vertices[usize::from(is_ring)..])
            }
        }
    }
}

/// Ways by their length, each as its edges and after how many of them those of
/// its parts ended of which that is told.
type ByLength = BTreeMap<usize, BTreeSet<(Vec<usize>, Vec<usize>)>>;

/// All ways from `start` of at most [`LONGEST`] edges, by where they end and how
/// long they are, each once where nothing tells it apart.
fn listed(
    edges: &[Edge],
    (made, asks): (&[Made], Asks),
    (start, once): (u8, Once),
) -> BTreeMap<u8, ByLength> {
    let mut found: BTreeMap<_, BTreeMap<_, BTreeSet<_>>> = BTreeMap::new();
    let mut open = vec![Listed {
        edges: Vec::new(),
        vertices: vec![start],
        ends: Vec::new(),
    }];
    while let Some(way) = open.pop() {
        let Some(part) = made.get(way.ends.len()) else {
            let length = way.edges.len();
            let inner = way.ends.iter().zip(made).take(made.len().saturating_sub(1));
            let told = inner.filter(|(_, part)| part.told == Told::Apart);
            let told = told.map(|(end, _)| *end).collect();
            let end = found.entry(way.vertices[length]).or_default();
            let _new = end.entry(length).or_default().insert((way.edges, told));
            continue;
        };
        let at = way.at(made, asks);
        let taken = way
            .edges
            .len()
            .abs_diff(way.ends.last().copied().unwrap_or_default());
        if taken >= part.least && (part.asked == Asked::Nothing || asks.may_end(&at)) {
            let mut ended = way.clone();
            ended.ends.push(way.edges.len());
            open.push(ended);
        }
        if way.edges.len() < LONGEST && part.most.is_none_or(|most| taken < most) {
            let further = lead(edges, asks, &at).into_iter().map(|(edge, to)| {
                let mut further = way.clone();
                further.edges.push(edge);
                further.vertices.push(to);
                further
            });
            open.extend(further.filter(|further| further.is_free(once)));
        }
    }
    found
}

fn some_part() -> impl Strategy<Value = Made> {
    let told = prop_oneof![Just(Told::Apart), Just(Told::Alike)];
    let asked = prop_oneof![Just(Asked::Nothing), Just(Asked::Something)];
    let lengths = (
        prop_oneof![3 => 0..2_usize, 1 => Just(2)],
        option::weighted(0.3, 0..3_usize),
    );
    (lengths, told, asked, option::weighted(0.3, 0..4_usize)).prop_map(
        |((least, more), told, asked, kept)| Made {
            least,
            most: more.map(|more| least.saturating_add(more)),
            told,
            asked,
            kept,
        },
    )
}

fn some_once() -> impl Strategy<Value = Once> {
    prop_oneof![
        3 => Just(Once::Nothing),
        1 => Just(Once::Edges),
        1 => Just(Once::Inner),
        1 => Just(Once::Vertices),
    ]
}

fn some_chosen() -> impl Strategy<Value = Chosen> {
    prop_oneof![
        (0..5_usize).prop_map(Chosen::Ways),
        (0..4_usize).prop_map(Chosen::Lengths),
    ]
}

/// What `way` is listed as.
fn told(way: &Way<usize>) -> (Vec<usize>, Vec<usize>) {
    (way.edges().to_vec(), way.ends().to_vec())
}

/// Checks that a search among `edges` finds what is asked for.
fn check(
    edges: &[Edge],
    (made, asks): (&[Made], Asks),
    (once, chosen): (Once, Chosen),
    aims: Option<&[u8]>,
) -> Result<(), TestCaseError> {
    let sought = Sought::from(0, chosen).coming(once);
    let sought = match aims {
        Some(aims) => sought.to(aims.iter().copied()),
        None => sought,
    };
    let search = searched(Parted::new(parts(made), sought), edges, (made, asks));
    let all = listed(edges, (made, asks), (0, once));
    for end in 0..VERTICES {
        let found = search.ways(end, MANY);
        let is_sought = aims.is_none_or(|aims| aims.contains(&end));
        prop_assert_eq!(search.reached().contains(&end), !found.is_empty());
        if !is_sought {
            prop_assert!(found.is_empty());
            continue;
        }
        let lengths: Vec<_> = found.iter().map(|way| way.edges().len()).collect();
        prop_assert!(lengths.is_sorted());
        let none = BTreeMap::new();
        let all = all.get(&end).unwrap_or(&none);
        // Longer ones are not listed.
        let found = found.iter().map(told);
        let found: Vec<_> = found.filter(|(way, _)| way.len() <= LONGEST).collect();
        let apart: BTreeSet<_> = found.iter().cloned().collect();
        prop_assert_eq!(apart.len(), found.len());
        match chosen {
            Chosen::Ways(most) => {
                prop_assert!(found.iter().all(|way| all[&way.0.len()].contains(way)));
                let listed = all
                    .iter()
                    .flat_map(|(length, ways)| vec![*length; ways.len()]);
                let listed: Vec<_> = listed.take(most).collect();
                let had: Vec<_> = found.iter().map(|(way, _)| way.len()).collect();
                prop_assert_eq!(had, listed);
            }
            Chosen::Lengths(most) => {
                let ways = all.values().take(most).flatten().cloned();
                // Not all are asked for where there are very many.
                if found.len() < MANY {
                    prop_assert_eq!(apart, ways.collect::<BTreeSet<_>>());
                }
            }
        }
    }
    Ok(())
}

fn some_asks() -> impl Strategy<Value = Asks> {
    prop_oneof![
        Just(Asks::Something),
        uniform3(0..3_u8).prop_map(Asks::Older),
    ]
}

fn some_edges() -> impl Strategy<Value = Vec<Edge>> {
    let taken = prop_oneof![2 => Just(u8::MAX), 1 => any::<u8>()];
    vec((0..VERTICES, 0..VERTICES, taken), 0..7)
}

proptest! {
    #[test]
    fn the_shortest_of_all_ways_are_found(
        edges in some_edges(),
        made in vec(some_part(), 1..4),
        chosen in (some_once(), some_chosen()),
        aims in option::of(vec(0..VERTICES, 0..3)),
        asks in some_asks(),
    ) {
        check(&edges, (&made, asks), chosen, aims.as_deref())?;
    }

    #[test]
    fn a_search_from_both_ends_finds_the_same(
        edges in some_edges(),
        made in vec(some_part(), 1..5),
        chosen in (some_once(), some_chosen()),
        aim in 0..VERTICES,
        asks in some_asks(),
    ) {
        check(&edges, (&made, asks), chosen, Some(&[aim]))?;
    }
}

/// Vertices in a row, each with two edges to the next.
fn doubled(vertices: u8) -> Vec<Edge> {
    let edges = (1..vertices).flat_map(|to| [(to.saturating_sub(1), to, 1); 2]);
    edges.collect()
}

/// Where edges were read, and how much was held each time.
type Reads = (BTreeSet<(Side, u8)>, Vec<usize>);

/// The `edges` where `at` says, whatever the part.
fn all_lead(edges: &[Edge], at: &At<u8, Own>) -> Vec<(usize, u8)> {
    let edges = edges.iter().enumerate();
    let edges = edges.map(|(nth, (from, to, _))| match at.side() {
        Side::Begin => (*from, (nth, *to)),
        Side::End => (*to, (nth, *from)),
    });
    let edges = edges.filter(|(near, _)| *near == at.vertex());
    edges.map(|(_, step)| step).collect()
}

/// The search for what is `sought` among `edges`, of `parts` that end wherever
/// `may_end` says of the part and the vertex, and what it read.
fn read(
    edges: &[Edge],
    parts: impl IntoIterator<Item = Part>,
    sought: Sought<u8>,
    may_end: impl Fn(usize, u8) -> bool,
) -> (Parted<u8, usize, Own>, Reads) {
    let mut search = Parted::new(parts, sought);
    let mut read = BTreeSet::new();
    let mut held = Vec::new();
    for _ in 0..1_000 {
        if search.is_over() {
            return (search, (read, held));
        }
        held.push(search.held().vertices());
        read.extend(search.wanted().iter().map(|at| (at.side(), at.vertex())));
        let lead = search
            .wanted()
            .iter()
            .map(|at| (at.clone(), all_lead(edges, at)));
        let lead = lead.collect();
        let ends = search.doubted().iter();
        let ends = ends.filter(|at| may_end(at.part(), at.vertex()));
        let ends = ends.map(|at| (at.clone(), Own::Itself(at.vertex())));
        let ends = ends.collect();
        search.found(lead, ends);
    }
    panic!("a search ends");
}

/// As [`read`], without that.
fn plain(
    edges: &[Edge],
    parts: impl IntoIterator<Item = Part>,
    sought: Sought<u8>,
    may_end: impl Fn(usize, u8) -> bool,
) -> Parted<u8, usize, Own> {
    read(edges, parts, sought, may_end).0
}

const ANY: Part = Part::of(0, None);

#[test]
fn a_search_holds_no_way_twice() {
    // 2^59 ways.
    let sought = Sought::from(0, Chosen::Lengths(1)).to([59]);
    let search = plain(&doubled(60), [ANY], sought, |_, _| true);
    // The balls have the vertex at which they meet twice.
    assert_eq!(search.held().vertices(), (60 + 1) + 60 + 2 * 59);
    assert_eq!(search.ways(59, 3).len(), 3);
}

#[test]
fn a_search_ends_where_all_is_found() {
    let sought = Sought::from(0, Chosen::Lengths(2)).to([3]);
    let mut edges = doubled(60);
    edges.push((3, 2, 0));
    let search = plain(&edges, [ANY], sought, |_, _| true);
    let lengths = search.ways(3, 100).into_iter().map(|way| way.edges().len());
    assert_eq!(
        lengths.collect::<Vec<_>>(),
        [vec![3; 8], vec![5; 16]].concat()
    );
    assert_eq!(search.reached(), [3]);
    assert!(
        search.held().vertices() < 40,
        "{}",
        search.held().vertices()
    );
}

#[test]
fn one_way_is_as_good_as_another() {
    // Of the ways to each vertex, one goes on.
    let sought = Sought::from(0, Chosen::Ways(1)).to([59]);
    let search = plain(&doubled(60), [ANY, ANY], sought, |_, _| true);
    // In the balls, a vertex is one place for each part.
    assert_eq!(search.held().vertices(), 2 * (60 + 1) + 60 + 59);
    assert_eq!(search.ways(59, 3).len(), 1);
    let to_both = Sought::from(0, Chosen::Ways(1)).to([58, 59]);
    let from_one = plain(&doubled(60), [ANY, ANY], to_both, |_, _| true);
    assert_eq!(from_one.held().vertices(), 60 + 59);
}

#[test]
fn a_longer_way_is_held_only_where_it_is_of_use() {
    let edges = [(0, 1, 0), (1, 2, 0), (0, 2, 0), (2, 3, 0)];
    let held = |chosen, once| {
        let sought = Sought::from(0, chosen).coming(once);
        plain(&edges, [ANY], sought, |_, _| true).held().vertices()
    };
    let shortest = 4 + 3;
    assert_eq!(held(Chosen::Ways(1), Once::Nothing), shortest);
    assert_eq!(held(Chosen::Lengths(1), Once::Nothing), shortest);
    // The longer way to 2, and those to 3.
    assert_eq!(held(Chosen::Ways(2), Once::Nothing), shortest + 4);
    // It may go on where the shorter does not.
    assert_eq!(held(Chosen::Ways(1), Once::Vertices), shortest + 4);
}

#[test]
fn a_part_has_no_more_edges_than_it_may() {
    let edges = [(0, 1, 0), (1, 2, 0), (2, 3, 0)];
    let sought = Sought::from(0, Chosen::Lengths(9));
    let search = plain(&edges, [Part::of(1, Some(2))], sought, |_, _| true);
    assert_eq!(search.reached(), [1, 2]);
}

#[test]
fn a_longer_way_goes_on_where_a_shorter_comes_to_a_vertex_again() {
    // By way of 3, to which 1 is on the shortest way; and it is the only way on.
    let edges = [(0, 1), (1, 3), (0, 2), (2, 5), (5, 3), (3, 1), (1, 4)];
    let edges = edges.map(|(from, to)| (from, to, 0));
    let sought = Sought::from(0, Chosen::Ways(1)).to([4]);
    let parts = [ANY.ending(Told::Alike, Asked::Something), ANY];
    let ways = |once| {
        let sought = sought.clone().coming(once);
        let search = plain(&edges, parts, sought, |_, vertex| vertex == 3);
        search
            .ways(4, 9)
            .iter()
            .map(|way| way.edges().to_vec())
            .collect::<Vec<_>>()
    };
    assert_eq!(ways(Once::Nothing), [[0, 1, 5, 6]]);
    assert_eq!(ways(Once::Edges), [[0, 1, 5, 6]]);
    assert_eq!(ways(Once::Inner), [[2, 3, 4, 5, 6]]);
    assert_eq!(ways(Once::Vertices), [[2, 3, 4, 5, 6]]);
}

#[test]
fn a_way_tells_where_its_parts_ended() {
    let parts = [ANY.ending(Told::Apart, Asked::Nothing), ANY];
    let sought = Sought::from(0, Chosen::Lengths(1));
    let edges = [(0, 1, 0), (1, 2, 0)];
    let search = plain(&edges, parts, sought.clone(), |_, _| true);
    // At each vertex, a knot for those in the first part, and one for those in the
    // second, whether they end the first there or came by an edge.
    assert_eq!(search.held().vertices(), 6 + 1 + 3 + 3);
    let ways = search.ways(2, 9);
    assert!(ways.iter().all(|way| way.edges() == [0, 1]), "{ways:?}");
    let ends: BTreeSet<_> = ways.iter().map(Way::ends).collect();
    assert_eq!(ends, BTreeSet::from([&[0][..], &[1], &[2]]));
    // Nobody can tell.
    let untold = plain(&edges, [ANY, ANY], sought, |_, _| true).ways(2, 9);
    assert_eq!(untold.len(), 1);
    assert!(untold.iter().all(|way| way.ends().is_empty()), "{untold:?}");
}

#[test]
fn the_side_with_fewer_edges_is_read() {
    // 0 leads to many, of which one leads on to 100 by way of another part.
    let mut edges: Vec<Edge> = (1..90).map(|to| (0, to, 0)).collect();
    edges.extend([(7, 95, 0), (95, 96, 0), (96, 100, 0)]);
    let parts = [ANY.ending(Told::Apart, Asked::Something), ANY];
    for chosen in [Chosen::Lengths(1), Chosen::Ways(1)] {
        let sought = Sought::from(0, chosen).to([100]);
        let (search, (read, held)) = read(&edges, parts, sought, |_, vertex| vertex == 95);
        let begun = (Side::Begin, 0);
        let ended = [95, 96, 100].map(|vertex| (Side::End, vertex));
        assert!(read.iter().eq(iter::once(&begun).chain(&ended)), "{read:?}");
        assert_eq!(held, [0, 2, 2, 91, 91, 92, 92, 94]);
        let ways = search.ways(100, 9);
        let ways: Vec<_> = ways.iter().map(|way| (way.edges(), way.ends())).collect();
        assert_eq!(ways, [(&[6, 89, 90, 91][..], &[2][..])]);
    }
}

/// The ways to 5 among `edges`, each vertex's of which are `ordered` before they
/// are told.
fn ways_told(
    edges: &[Edge],
    sought: Sought<u8>,
    ordered: impl Fn(&mut Vec<(usize, u8)>),
) -> Vec<Way<usize>> {
    let mut search = Parted::new([ANY, ANY], sought);
    for _ in 0..100 {
        let lead = search.wanted().iter().map(|at| {
            let mut lead = all_lead(edges, at);
            ordered(&mut lead);
            (at.clone(), lead)
        });
        let lead = lead.collect();
        search.found(lead, HashMap::new());
    }
    assert!(search.is_over());
    search.ways(5, 2)
}

#[test]
fn what_is_taken_does_not_hang_on_the_order_that_edges_are_told_in() {
    let edges = doubled(6);
    for aims in [vec![5], vec![4, 5]] {
        let sought = Sought::from(0, Chosen::Ways(1)).to(aims);
        let ways = ways_told(&edges, sought.clone(), |_| ());
        assert_eq!(ways.len(), 1);
        assert_eq!(ways, ways_told(&edges, sought, |lead| lead.reverse()));
    }
}

/// Vertices in `rows` of `wide`, each with an edge to every one of the next row,
/// one before them that leads to the first row, and one that the last leads to.
fn rows(wide: u8, rows: u8) -> (Vec<Edge>, u8) {
    let inner = wide.saturating_mul(rows);
    let last = inner.saturating_add(1);
    let all: Vec<_> = (0..=last).collect();
    let (first, others) = all.split_at(1);
    let mut by_row: Vec<_> = others.chunks(wide.into()).collect();
    by_row.insert(0, first);
    let edges = by_row.windows(2).flat_map(|two| {
        let [near, far] = two else {
            return Vec::new();
        };
        let edges = near.iter();
        let edges = edges.flat_map(|from| far.iter().map(|to| (*from, *to, 0)));
        edges.collect()
    });
    (edges.collect(), last)
}

#[test]
fn a_way_that_is_too_long_is_not_gone_on_with() {
    // Another graph hangs from where the ways begin, and none leads back.
    let (mut edges, last) = rows(2, 5);
    let (off, _) = rows(4, 20);
    let off = off.iter().map(|(from, to, _)| {
        let far = |vertex: u8| vertex.saturating_add(100);
        (if *from == 0 { 0 } else { far(*from) }, far(*to), 0)
    });
    edges.extend(off);
    for (chosen, count) in [(Chosen::Ways(9), 9), (Chosen::Lengths(1), 32)] {
        for once in [Once::Nothing, Once::Edges, Once::Vertices] {
            let sought = Sought::from(0, chosen).to([last]).coming(once);
            let (search, (read, _)) = read(&edges, [ANY], sought, |_, _| true);
            assert_eq!(search.ways(last, 99).len(), count);
            let aside = read.iter().filter(|(_, vertex)| *vertex > 100);
            assert_eq!(aside.count(), 0, "{read:?}");
        }
    }
}

#[test]
fn what_a_younger_vertex_does_is_not_done_again() {
    // From 0 to each of 1 to 9, from these to 10, on to 19, and none is old
    // enough there.
    let mut edges: Vec<Edge> = (1..10).map(|to| (0, to, 0)).collect();
    edges.extend((1..10).map(|from| (from, 10, 0)));
    edges.extend((10..19).map(|from: u8| (from, from.saturating_add(1), 0)));
    let parts = [ONE.kept_until(1), ANY.ending(Told::Alike, Asked::Something)];
    let held = |seen: fn(u8) -> Own| {
        let mut search = Parted::new(parts, Sought::from(0, Chosen::Ways(1)));
        while !search.is_over() {
            let wanted = search.wanted().iter();
            let lead = wanted.map(|at| (at.clone(), all_lead(&edges, at)));
            let lead = lead.collect();
            let ends = search.doubted().iter().filter(|at| at.part() == 0);
            let ends = ends.map(|at| (at.clone(), seen(at.vertex())));
            let ends = ends.collect();
            search.found(lead, ends);
        }
        assert!(search.reached().is_empty());
        search.held().vertices()
    };
    let begun = 1 + 9 * 2;
    // Each of the nine goes on by itself, or one of them does.
    assert_eq!(held(Own::Itself), begun + 9 * 10 * 2);
    assert_eq!(held(|_| Own::Age(3)), begun + 10 * 2);
    assert_eq!(held(Own::Age), begun + 10 * 2);
}

#[test]
fn nothing_is_read_where_no_way_may_end() {
    let parts = [ANY.ending(Told::Alike, Asked::Something)];
    let sought = Sought::from(0, Chosen::Ways(1)).to([3]);
    let (search, (read, _)) = read(&doubled(4), parts, sought, |_, vertex| vertex != 3);
    assert!(search.reached().is_empty());
    assert!(read.is_empty(), "{read:?}");
}

#[test]
fn the_ends_are_read_around_for_as_long_as_the_ways_are() {
    // A way of 20 edges, which goes on at both ends.
    let edges: Vec<Edge> = (0..60)
        .map(|from: u8| (from, from.saturating_add(1), 0))
        .collect();
    let sought = Sought::from(20, Chosen::Ways(1)).to([40]);
    let (search, (read, _)) = read(&edges, [ANY], sought, |_, _| true);
    assert_eq!(search.ways(40, 9).len(), 1);
    assert_eq!(read.len(), 20);
    assert!(read.iter().all(|(_, at)| (20..=40).contains(at)));
}

#[test]
fn it_is_not_looked_for_longer_ways_for_every_edge() {
    // A second way takes one edge more, and all goes on at both ends.
    let mut edges: Vec<Edge> = (0..90)
        .map(|from: u8| (from, from.saturating_add(1), 0))
        .collect();
    edges.extend([(20, 100, 0), (100, 21, 0)]);
    let reads = |most| {
        let sought = Sought::from(20, Chosen::Ways(most)).to([60]);
        let (search, (read, _)) = read(&edges, [ANY], sought, |_, _| true);
        assert_eq!(search.ways(60, 9).len(), most);
        read.len()
    };
    assert_eq!(reads(1), 40);
    // It reads somewhat more before it looks again.
    assert_eq!(reads(2), 56);
}

/// A part of one edge, one of any with something asked, and another edge.
fn read_across() -> [Part; 3] {
    let inner = ANY.ending(Told::Alike, Asked::Something);
    [ONE.kept_until(1), inner, ONE]
}

const ONE: Part = Part::of(1, Some(1));

#[test]
fn what_is_too_far_off_is_not_asked_about() {
    // From 0 two ways lead on, one of which comes to 5 and the other to 105; and an
    // edge from 1 to 4 that is not taken there after all.
    let rows = [0, 100].map(|by: u8| {
        (0..5).map(move |at: u8| {
            let from = by.saturating_add(at);
            (from, from.saturating_add(1), 0)
        })
    });
    let mut edges: Vec<Edge> = rows.into_iter().flatten().collect();
    edges.extend([(0, 101, 0), (1, 4, 0)]);
    let last = edges.len().saturating_sub(1);
    let mut search = Parted::new(read_across(), Sought::from(0, Chosen::Ways(1)).to([5]));
    while !search.is_over() {
        let asked = search.wanted().iter().chain(search.doubted());
        let across = asked.filter(|at| at.part() == 1 && at.read() == Read::All);
        assert!(
            across.clone().all(|at| !at.kept().is_empty()),
            "it is told what the vertex is read with: {search:?}"
        );
        assert!(across.clone().all(|at| at.vertex() < 100), "{search:?}");
        let wanted = search.wanted().iter();
        let lead = wanted.map(|at| {
            let mut lead = all_lead(&edges, at);
            lead.retain(|(edge, _)| at.read() == Read::Here || *edge != last);
            (at.clone(), lead)
        });
        let lead = lead.collect();
        let ends = search.doubted().iter();
        let ends = ends.map(|at| (at.clone(), Own::Itself(at.vertex())));
        let ends = ends.collect();
        search.found(lead, ends);
    }
    let ways = search.ways(5, 9);
    let ways: Vec<_> = ways.iter().map(Way::edges).collect();
    assert_eq!(ways, [[0, 1, 2, 3, 4]]);
}

#[test]
fn a_vertex_does_not_serve_for_a_younger_one() {
    // 1 comes to 3 at once, and 2 by way of 4; 5, to which that leads, is older
    // than 2 alone.
    let edges = [(0, 1), (0, 2), (1, 3), (2, 4), (4, 3), (3, 5)];
    let edges = edges.map(|(from, to)| (from, to, 0));
    let ages = [0, 8, 2, 1, 1, 5];
    let parts = [ONE.kept_until(1), ANY.ending(Told::Alike, Asked::Something)];
    for aims in [vec![5], vec![0, 5]] {
        let mut search = Parted::new(parts, Sought::from(0, Chosen::Ways(1)).to(aims));
        while !search.is_over() {
            let wanted = search.wanted().iter();
            let lead = wanted.map(|at| (at.clone(), all_lead(&edges, at)));
            let lead = lead.collect();
            let age = |at: &At<u8, Own>| ages[usize::from(at.vertex())];
            let ends = search.doubted().iter();
            let ends = ends.filter(|at| at.kept().iter().all(|(_, own)| age(at) > own.shown()));
            let ends = ends.map(|at| (at.clone(), Own::Age(age(at))));
            let ends = ends.collect();
            search.found(lead, ends);
        }
        let ways = search.ways(5, 9);
        let ways: Vec<_> = ways.iter().map(Way::edges).collect();
        assert_eq!(ways, [[1, 3, 4, 5]]);
    }
}

#[test]
fn what_nothing_hangs_on_is_asked_at_once() {
    let part = ANY.ending(Told::Alike, Asked::Something);
    let sought = Sought::from(0, Chosen::Ways(1));
    let search = Parted::<u8, usize, Own>::new([part; 3], sought.clone());
    assert_eq!(search.doubted().len(), 3);
    // What is asked of the second is told what the first left.
    let parts = [part.kept_until(1), part, part];
    let after = Parted::<u8, usize, Own>::new(parts, sought);
    assert_eq!(after.doubted().len(), 1);
}

#[test]
fn ways_from_both_ends_are_one_if_a_part_may_have_their_edges() {
    let parts = Parts::of([Part::of(2, Some(3)), ANY]);
    let of = |edges| {
        let begun = Some(Along::<Own>::begun());
        let mut along = iter::successors(begun, |along| parts.further(along));
        along.nth(edges).unwrap()
    };
    // The other end is in the last part there, so in the other here.
    let back = |edges| {
        let (ended, _) = parts.reversed().ended(&of(0).loose(), None).unwrap();
        let mut along = iter::successors(Some(ended), |along| parts.reversed().further(along));
        along.nth(edges).unwrap()
    };
    let joined = |ahead, from_end| parts.join(&of(ahead), &back(from_end));
    assert!(!joined(1, 0) && !joined(0, 1));
    assert!(joined(1, 1) && joined(2, 0) && joined(0, 3) && joined(2, 1));
    assert!(!joined(2, 2) && !joined(3, 1));
    // One is in the first part, and the other in the last.
    assert!(!parts.join(&of(2), &of(0)));
}
