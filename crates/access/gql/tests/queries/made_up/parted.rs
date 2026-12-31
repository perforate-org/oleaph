//! Searches among paths of several parts, made up at random: which paths each of
//! them chooses.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter, Write as _};

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use super::model::{Drawing, Way};
use super::walks::{End, Mode, Search};
use super::{EDGE_LABELS, drawings, held, number};

/// No longer paths are compared.
const MOST_EDGES: usize = 8;

/// Paths that take more steps than these to find are not asked for.
const MOST_STEPS: usize = 60_000;

/// What is asked of each edge of a part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Each {
    Nothing,
    Rises,
    IsNotTheFirst,
    /// It leads to more than the vertex has that ended the part before.
    IsMore,
}

/// What a part leads to, if it is not the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Node {
    Unnamed,
    Named,
    Above,
    TheFirst,
    NotTheFirst,
    /// The very one that ended the part before.
    TheLast,
    /// One that stands so to the one that ended the part before.
    Beside(Beside),
}

/// What is asked of two numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Beside {
    More,
    Less,
    Same,
}

impl Beside {
    fn is_met(self, one: Option<i64>, other: Option<i64>) -> bool {
        one.zip(other).is_some_and(|(one, other)| match self {
            Self::More => one > other,
            Self::Less => one < other,
            Self::Same => one == other,
        })
    }
}

impl Display for Beside {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::More => ">",
            Self::Less => "<",
            Self::Same => "=",
        })
    }
}

impl Node {
    /// Whether it has a name that no other has.
    const fn is_named(self) -> bool {
        !matches!(self, Self::Unnamed | Self::TheFirst | Self::TheLast)
    }
}

/// Whether the edges of a part have a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edges {
    Unnamed,
    Named,
}

#[derive(Clone, Copy, Debug)]
struct Part {
    label: Option<&'static str>,
    way: Way,
    each: Each,
    /// How many edges it takes: one, or from so many to so many.
    times: Option<(usize, Option<usize>)>,
    edges: Edges,
    node: Node,
}

#[derive(Clone, Debug)]
struct Parted {
    mode: Mode,
    search: Search,
    parts: Vec<Part>,
    end: End,
}

/// What tells a path: after how many edges its parts ended, as far as that is told,
/// its edges, and the numbers that are returned of it; and where it ends.
type Found = BTreeSet<(Vec<usize>, Vec<usize>, Vec<usize>, usize)>;

/// The numbers that a query returns of a path.
type Row = Vec<usize>;

/// Rows by both ends of their paths, and how long these are.
type Rows = BTreeMap<[usize; 2], BTreeMap<usize, Vec<Row>>>;

impl Part {
    fn lengths(&self) -> (usize, usize) {
        let (least, most) = self.times.unwrap_or((1, Some(1)));
        (least, most.unwrap_or(usize::MAX))
    }

    const fn is_named(&self) -> bool {
        matches!(self.edges, Edges::Named)
    }

    /// Whether how many edges it takes tells one path from another.
    const fn is_told(&self) -> bool {
        self.is_named() || !matches!(self.each, Each::Nothing)
    }
}

impl Display for Parted {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if matches!(self.end, End::Known) {
            write!(f, "MATCH (a), (z) ")?;
        }
        write!(f, "MATCH p = {}(a)", self.search.with(self.mode))?;
        let mut returned = String::new();
        for (nth, part) in self.parts.iter().enumerate() {
            let before = self.before(nth);
            let name = if part.is_named() {
                format!("e{nth}")
            } else {
                String::new()
            };
            let label = part
                .label
                .map_or_else(String::new, |label| format!(":{label}"));
            let edge = match part.way {
                Way::Out => format!("-[{name}{label}]->"),
                Way::In => format!("<-[{name}{label}]-"),
                Way::Either => format!("-[{name}{label}]-"),
            };
            match part.each {
                Each::Nothing => write!(f, "{edge}"),
                Each::Rises => write!(f, "((u{nth}){edge}(v{nth}) WHERE u{nth}.x < v{nth}.x)"),
                Each::IsNotTheFirst => write!(f, "(({edge}(v{nth})) WHERE v{nth}.x <> a.x)"),
                Each::IsMore => write!(f, "(({edge}(v{nth})) WHERE v{nth}.x > {before}.x)"),
            }?;
            match part.times {
                None => {}
                Some((least, None)) => write!(f, "{{{least},}}")?,
                Some((least, Some(most))) => write!(f, "{{{least},{most}}}")?,
            }
            if part.is_named() && part.times.is_some() {
                write!(returned, ", SIZE(e{nth})")?;
            }
            if nth + 1 == self.parts.len() {
                match self.end {
                    End::Anywhere | End::Known => write!(f, "(z)"),
                    End::At(x) => write!(f, "(z WHERE z.x = {x})"),
                    End::WhereItBegan => write!(f, "(a)"),
                }?;
                continue;
            }
            match part.node {
                Node::Unnamed => write!(f, "()"),
                Node::Named => write!(f, "(n{nth})"),
                Node::Above => write!(f, "(n{nth} WHERE n{nth}.x > 0)"),
                Node::TheFirst => write!(f, "(a)"),
                Node::TheLast => write!(f, "({before})"),
                Node::NotTheFirst => write!(f, "(n{nth} WHERE n{nth}.x <> a.x)"),
                Node::Beside(so) => write!(f, "(n{nth} WHERE n{nth}.x {so} {before}.x)"),
            }?;
            if part.node.is_named() {
                write!(returned, ", n{nth}.id")?;
            }
        }
        let end = if matches!(self.end, End::WhereItBegan) {
            "a"
        } else {
            "z"
        };
        write!(f, " RETURN a.id, {end}.id, PATH_LENGTH(p){returned}")
    }
}

/// A path so far.
#[derive(Clone)]
struct SoFar {
    nodes: Vec<usize>,
    edges: Vec<usize>,
    /// Where the parts end that a path is told by.
    ends: Vec<usize>,
    told: Vec<usize>,
    /// The vertex that ended the part before, or the first if that has no name.
    before: usize,
}

impl Parted {
    /// The name of the vertex that ends the part before the part `nth`, or of the first
    /// if that has none.
    fn before(&self, nth: usize) -> String {
        let before = nth.checked_sub(1);
        let before = before.filter(|before| self.parts[*before].node.is_named());
        before.map_or_else(|| "a".to_owned(), |before| format!("n{before}"))
    }

    /// Whether the end of the part `nth` tells one path from another.
    fn is_told(&self, nth: usize) -> bool {
        let next = self.parts.get(nth + 1);
        self.parts[nth].node != Node::Unnamed
            || self.parts[nth].is_told()
            || next.is_some_and(Part::is_told)
    }

    /// Goes on with the part `nth`, of which `taken` edges are taken.
    fn go_on(
        &self,
        drawing: &Drawing,
        (nth, taken): (usize, usize),
        so_far: &SoFar,
        (found, left): (&mut Found, &Cell<usize>),
    ) {
        left.set(left.get().saturating_sub(1));
        if left.get() == 0 {
            return;
        }
        let x = |node: usize| drawing.spots[node].x;
        let differs = |one: usize, other: usize| {
            x(one)
                .zip(x(other))
                .is_some_and(|(one, other)| one != other)
        };
        let part = &self.parts[nth];
        let (first, at) = (so_far.nodes[0], so_far.nodes[so_far.nodes.len() - 1]);
        let (least, most) = part.lengths();
        if taken >= least {
            self.end(drawing, (nth, taken), so_far, (&mut *found, left));
        }
        let is_shut = self.mode == Mode::Simple && so_far.nodes[1..].contains(&first);
        if taken >= most || so_far.edges.len() >= MOST_EDGES || is_shut {
            return;
        }
        for (edge, (from, label, to)) in drawing.lines.iter().enumerate() {
            let out = (*from == at).then_some(*to);
            let back = (*to == at).then_some(*from);
            let next = match part.way {
                Way::Out => out,
                Way::In => back,
                Way::Either => out.or(back),
            };
            let Some(next) = next.filter(|_| part.label.is_none_or(|one| one == *label)) else {
                continue;
            };
            let is_met = match part.each {
                Each::Nothing => true,
                Each::Rises => x(at).zip(x(next)).is_some_and(|(one, other)| one < other),
                Each::IsNotTheFirst => differs(next, first),
                Each::IsMore => Beside::More.is_met(x(next), x(so_far.before)),
            };
            let may = match self.mode {
                Mode::Walk => true,
                Mode::Trail => !so_far.edges.contains(&edge),
                Mode::Simple => !so_far.nodes[1..].contains(&next),
                Mode::Acyclic => !so_far.nodes.contains(&next),
            };
            if is_met && may {
                let mut so_far = so_far.clone();
                so_far.nodes.push(next);
                so_far.edges.push(edge);
                self.go_on(drawing, (nth, taken + 1), &so_far, (&mut *found, left));
            }
        }
    }

    /// Ends the part `nth` after `taken` edges, if it may.
    fn end(
        &self,
        drawing: &Drawing,
        (nth, taken): (usize, usize),
        so_far: &SoFar,
        (found, left): (&mut Found, &Cell<usize>),
    ) {
        let x = |node: usize| drawing.spots[node].x;
        let part = &self.parts[nth];
        let (first, at) = (so_far.nodes[0], so_far.nodes[so_far.nodes.len() - 1]);
        let mut so_far = so_far.clone();
        if part.is_named() && part.times.is_some() {
            so_far.told.push(taken);
        }
        if nth + 1 == self.parts.len() {
            let is_met = match self.end {
                End::Anywhere | End::Known => true,
                End::At(wanted) => x(at) == Some(wanted),
                End::WhereItBegan => at == first,
            };
            if is_met {
                let _new = found.insert((so_far.ends, so_far.edges, so_far.told, at));
            }
            return;
        }
        let is_met = match part.node {
            Node::Unnamed | Node::Named => true,
            Node::Above => x(at).is_some_and(|x| x > 0),
            Node::TheFirst => at == first,
            Node::TheLast => at == so_far.before,
            Node::NotTheFirst => x(at).zip(x(first)).is_some_and(|(one, other)| one != other),
            Node::Beside(so) => so.is_met(x(at), x(so_far.before)),
        };
        if !is_met {
            return;
        }
        so_far.before = if part.node.is_named() { at } else { first };
        if part.node.is_named() {
            so_far.told.push(at);
        }
        if self.is_told(nth) {
            so_far.ends.push(so_far.edges.len());
        }
        self.go_on(drawing, (nth + 1, 0), &so_far, (found, left));
    }

    /// The rows of all paths, by both ends and how long they are; none if they are
    /// too many to tell.
    fn all(&self, drawing: &Drawing) -> Option<Rows> {
        let mut all = Rows::new();
        for first in 0..drawing.spots.len() {
            let mut found = BTreeSet::new();
            let left = Cell::new(MOST_STEPS);
            let so_far = SoFar {
                nodes: vec![first],
                edges: Vec::new(),
                ends: Vec::new(),
                told: Vec::new(),
                before: first,
            };
            self.go_on(drawing, (0, 0), &so_far, (&mut found, &left));
            if left.get() == 0 {
                return None;
            }
            for (_, edges, told, last) in found {
                let row = [vec![first, last, edges.len()], told].concat();
                let lengths = all.entry([first, last]).or_default();
                lengths.entry(edges.len()).or_default().push(row);
            }
        }
        Some(all)
    }

    /// How many paths are chosen of each length of `all` between two nodes.
    fn chosen(&self, all: &BTreeMap<usize, Vec<Row>>) -> Vec<(usize, usize)> {
        let (paths, lengths) = self.search.most();
        let mut left = paths;
        let counts = all.iter().take(lengths).map(|(length, rows)| {
            let count = rows.len().min(left);
            left -= count;
            (*length, count)
        });
        counts.filter(|(_, count)| *count > 0).collect()
    }

    /// Checks that `rows` are those of the paths that are chosen of `all`.
    fn check(&self, all: &Rows, rows: Vec<Row>) -> Result<(), String> {
        let mut given = Rows::new();
        for row in rows.into_iter().filter(|row| row[2] <= MOST_EDGES) {
            let by_length = given.entry([row[0], row[1]]).or_default();
            by_length.entry(row[2]).or_default().push(row);
        }
        let none = BTreeMap::new();
        for ends in all.keys().chain(given.keys()) {
            let all = all.get(ends).unwrap_or(&none);
            let given = given.get(ends).unwrap_or(&none);
            let wanted = self.chosen(all);
            let there_are = given.iter().map(|(length, some)| (*length, some.len()));
            let there_are: Vec<_> = there_are.collect();
            if there_are != wanted {
                return Err(format!("{ends:?}: {there_are:?} instead of {wanted:?}"));
            }
            for (length, some) in given {
                is_among(some, all[length].clone())?;
            }
        }
        Ok(())
    }
}

/// Checks that `rows` are some of `all`, each as many times at most.
fn is_among(rows: &[Row], mut all: Vec<Row>) -> Result<(), String> {
    for row in rows {
        let place = all.iter().position(|one| one == row);
        let place = place.ok_or_else(|| format!("{row:?} is not of {all:?}"))?;
        let _one = all.swap_remove(place);
    }
    Ok(())
}

fn parts() -> impl Strategy<Value = Part> {
    let label = option::weighted(0.3, prop::sample::select(EDGE_LABELS.to_vec()));
    let way = prop::sample::select(vec![Way::Out, Way::In, Way::Either]);
    let each = prop::sample::select(vec![
        Each::Nothing,
        Each::Nothing,
        Each::Nothing,
        Each::Nothing,
        Each::Nothing,
        Each::Rises,
        Each::IsNotTheFirst,
        Each::IsMore,
    ]);
    let times = option::weighted(0.75, (0_usize..=1, option::weighted(0.3, 0_usize..=2)));
    let edges = prop::sample::select(vec![Edges::Unnamed, Edges::Named]);
    let node = prop::sample::select(vec![
        Node::Unnamed,
        Node::Unnamed,
        Node::Unnamed,
        Node::Named,
        Node::Named,
        Node::Above,
        Node::TheFirst,
        Node::TheLast,
        Node::NotTheFirst,
        Node::Beside(Beside::More),
        Node::Beside(Beside::Less),
        Node::Beside(Beside::Same),
    ]);
    (label, way, each, times, edges, node).prop_map(|(label, way, each, times, edges, node)| {
        let times = times.map(|(least, more)| (least, more.map(|more| (least + more).max(1))));
        // Only what may be repeated has nodes of its own.
        let is_plain = times.is_some() || matches!(each, Each::Nothing);
        Part {
            label,
            way,
            each,
            times: if is_plain { times } else { Some((1, Some(1))) },
            edges,
            node,
        }
    })
}

fn asked() -> impl Strategy<Value = Parted> {
    let searches = prop_oneof![
        1 => Just(Search::Any),
        3 => Just(Search::AnyShortest),
        3 => Just(Search::AllShortest),
        2 => (1_usize..=3).prop_map(Search::Paths),
        2 => (1_usize..=3).prop_map(Search::Lengths),
    ];
    let modes = prop::sample::select(vec![
        Mode::Walk,
        Mode::Walk,
        Mode::Walk,
        Mode::Trail,
        Mode::Simple,
        Mode::Acyclic,
    ]);
    let ends = prop_oneof![
        2 => Just(End::Anywhere),
        2 => (0_i64..3).prop_map(End::At),
        1 => Just(End::WhereItBegan),
        2 => Just(End::Known),
    ];
    (modes, searches, vec(parts(), 1..=4), ends).prop_map(|(mode, search, parts, end)| Parted {
        mode,
        search,
        parts,
        end,
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        // A failure is told in time, if not at its smallest.
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    //= docs/queries.md#shortest-paths
    //# Several edges after the prefix are one path, and it is the whole of it
    //# that counts.
    #[test]
    fn a_search_chooses_among_whole_paths_of_several_parts(
        drawing in drawings(),
        queries in vec(asked(), 24),
    ) {
        let held = held(&drawing);
        for asked in &queries {
            let Some(all) = asked.all(&drawing) else {
                continue;
            };
            let text = asked.to_string();
            for (how, answer) in [
                ("one shard", held.gql(&text, &BTreeMap::new())),
                ("two shards", held.spread(&text, &BTreeMap::new())),
            ] {
                let answer = answer
                    .map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
                let rows = answer.rows().iter().map(|row| {
                    let numbers = row.iter().filter_map(number);
                    numbers.map(|number| usize::try_from(number).unwrap()).collect()
                });
                let checked = asked.check(&all, rows.collect());
                prop_assert_eq!(checked, Ok(()), "{} on {}", &text, how);
            }
        }
    }
}
