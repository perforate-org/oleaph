//! Hops of several edges, made up at random: which walks they take, and which
//! of them a search chooses.

use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use super::model::{Drawing, Way};
use super::{EDGE_LABELS, drawings, held, number};

/// Walks that are as many as this are not asked for.
const MOST_ROWS: usize = 4_000;

/// What a walk may not come to twice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Walk,
    Trail,
    Simple,
    Acyclic,
}

impl Mode {
    /// The word for it, and a space.
    pub(super) const fn word(self) -> &'static str {
        match self {
            Self::Walk => "",
            Self::Trail => "TRAIL ",
            Self::Simple => "SIMPLE ",
            Self::Acyclic => "ACYCLIC ",
        }
    }
}

/// Which of the walks between two nodes are chosen.
#[derive(Clone, Copy, Debug)]
pub(super) enum Search {
    All,
    Any,
    AnyShortest,
    AllShortest,
    Paths(usize),
    Lengths(usize),
}

impl Search {
    /// The words for it, among paths of such a `mode`.
    pub(super) fn with(self, mode: Mode) -> String {
        let mode = mode.word();
        match self {
            Self::All => mode.to_owned(),
            Self::Any => format!("ANY {mode}"),
            Self::AnyShortest => format!("ANY SHORTEST {mode}"),
            Self::AllShortest => format!("ALL SHORTEST {mode}"),
            Self::Paths(paths) => format!("SHORTEST {paths} {mode}"),
            Self::Lengths(lengths) => format!("SHORTEST {lengths} {mode}GROUPS "),
        }
    }

    /// How many paths it takes at most, and of how many lengths.
    pub(super) const fn most(self) -> (usize, usize) {
        match self {
            Self::All => (usize::MAX, usize::MAX),
            Self::Any | Self::AnyShortest => (1, 1),
            Self::AllShortest => (usize::MAX, 1),
            Self::Paths(paths) => (paths, usize::MAX),
            Self::Lengths(lengths) => (usize::MAX, lengths),
        }
    }
}

/// What is asked of each edge.
#[derive(Clone, Copy, Debug)]
enum Each {
    Nothing,
    Rises,
    IsAbove,
    IsNotTheFirst,
}

/// Where a walk may end.
#[derive(Clone, Copy, Debug)]
pub(super) enum End {
    Anywhere,
    At(i64),
    WhereItBegan,
    Known,
}

#[derive(Clone, Debug)]
struct Walks {
    mode: Mode,
    search: Search,
    label: Option<&'static str>,
    way: Way,
    each: Each,
    least: usize,
    most: Option<usize>,
    end: End,
}

impl Display for Walks {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if matches!(self.end, End::Known) {
            write!(f, "MATCH (a), (b) ")?;
        }
        write!(f, "MATCH p = ")?;
        write!(f, "{}", self.search.with(self.mode))?;
        let label = self.label.map(|label| format!("[:{label}]"));
        let label = label.unwrap_or_else(|| "[]".to_owned());
        let edge = match self.way {
            Way::Out => format!("-{label}->"),
            Way::In => format!("<-{label}-"),
            Way::Either => format!("-{label}-"),
        };
        match self.each {
            Each::Nothing => write!(f, "(a){edge}"),
            Each::Rises => write!(f, "(a)((u){edge}(v) WHERE u.x < v.x)"),
            Each::IsAbove => write!(f, "(a)((){edge}(v WHERE v.x > 0))"),
            Each::IsNotTheFirst => write!(f, "(a)(({edge}(v)) WHERE v.x <> a.x)"),
        }?;
        match self.most {
            Some(most) => write!(f, "{{{},{most}}}", self.least),
            None => write!(f, "{{{},}}", self.least),
        }?;
        match self.end {
            End::Anywhere | End::Known => write!(f, "(b)"),
            End::At(x) => write!(f, "(b WHERE b.x = {x})"),
            End::WhereItBegan => write!(f, "(a)"),
        }?;
        let end = if matches!(self.end, End::WhereItBegan) {
            "a"
        } else {
            "b"
        };
        write!(f, " RETURN a.id AS f, {end}.id AS t, PATH_LENGTH(p) AS n")
    }
}

impl Walks {
    /// The edges to take from `at` on a walk from `first`, and where each goes.
    fn steps(&self, drawing: &Drawing, first: usize, at: usize) -> Vec<(usize, usize)> {
        let x = |node: usize| drawing.spots[node].x;
        let mut steps = Vec::new();
        for (edge, (from, label, to)) in drawing.lines.iter().enumerate() {
            let out = (*from == at).then_some(*to);
            let back = (*to == at).then_some(*from);
            let next = match self.way {
                Way::Out => out,
                Way::In => back,
                Way::Either => out.or(back),
            };
            let has_label = self.label.is_none_or(|wanted| wanted == *label);
            let Some(next) = next.filter(|_| has_label) else {
                continue;
            };
            let meets = match self.each {
                Each::Nothing => true,
                Each::Rises => x(at).zip(x(next)).is_some_and(|(one, other)| one < other),
                Each::IsAbove => x(next).is_some_and(|x| x > 0),
                Each::IsNotTheFirst => x(next)
                    .zip(x(first))
                    .is_some_and(|(one, other)| one != other),
            };
            steps.extend(meets.then_some((edge, next)));
        }
        steps
    }

    /// How many walks from `first` there are of each length to each node, as
    /// many as a search may need.
    fn counted(&self, drawing: &Drawing, first: usize) -> Vec<Vec<usize>> {
        let nodes = drawing.spots.len();
        // Each of the three next lengths is at most a turn longer, and only a
        // walk goes over an edge again.
        let most = self.least + (4 * nodes).max(drawing.lines.len() + 1);
        let most = self.most.unwrap_or(most);
        let mut counts = vec![vec![0_usize; nodes]; most + 1];
        counts[0][first] = 1;
        if self.mode == Mode::Walk {
            for length in 0..most {
                counts[length + 1] = self.one_longer(drawing, first, &counts[length]);
            }
        } else {
            self.go_on(drawing, &[first], &[], &mut counts);
        }
        counts
    }

    /// How many walks from `first` there are to each node, one edge longer than
    /// those of which there are `so_far`.
    fn one_longer(&self, drawing: &Drawing, first: usize, so_far: &[usize]) -> Vec<usize> {
        let mut longer = vec![0_usize; so_far.len()];
        for (at, count) in so_far.iter().enumerate() {
            for (_, next) in self.steps(drawing, first, at) {
                longer[next] = longer[next].saturating_add(*count);
            }
        }
        longer
    }

    /// Counts the walks that go on from the last of `nodes`, over `edges`.
    fn go_on(
        &self,
        drawing: &Drawing,
        nodes: &[usize],
        edges: &[usize],
        counts: &mut [Vec<usize>],
    ) {
        let (first, last) = (nodes[0], nodes[nodes.len() - 1]);
        if nodes.len() == counts.len() || (self.mode == Mode::Simple && nodes[1..].contains(&first))
        {
            return;
        }
        for (edge, next) in self.steps(drawing, first, last) {
            let may = match self.mode {
                Mode::Walk => true,
                Mode::Trail => !edges.contains(&edge),
                Mode::Simple => !nodes[1..].contains(&next),
                Mode::Acyclic => !nodes.contains(&next),
            };
            if may {
                counts[nodes.len()][next] += 1;
                let nodes = [nodes, &[next]].concat();
                self.go_on(drawing, &nodes, &[edges, &[edge]].concat(), counts);
            }
        }
    }

    /// Whether a walk from `first` to `last` is asked for.
    fn may_end(&self, drawing: &Drawing, first: usize, last: usize) -> bool {
        match self.end {
            End::Anywhere | End::Known => true,
            End::At(x) => drawing.spots[last].x == Some(x),
            End::WhereItBegan => first == last,
        }
    }

    /// The lengths of those walks that are chosen of as many of each length as
    /// `counts` says.
    fn chosen(&self, counts: impl Iterator<Item = usize>) -> Vec<usize> {
        let (paths, lengths) = self.search.most();
        let counts = counts.enumerate().skip(self.least);
        let there_are = counts.filter(|(_, count)| *count > 0).take(lengths);
        there_are
            .flat_map(|(length, count)| std::iter::repeat_n(length, count.min(MOST_ROWS)))
            .take(paths)
            .collect()
    }

    /// The rows: both ends of each walk, and its length.
    fn answer(&self, drawing: &Drawing) -> Vec<[usize; 3]> {
        let mut rows = Vec::new();
        for first in 0..drawing.spots.len() {
            let counts = self.counted(drawing, first);
            for last in 0..drawing.spots.len() {
                let chosen = self.chosen(counts.iter().map(|to| to[last]));
                let chosen = chosen.into_iter().map(|length| [first, last, length]);
                rows.extend(chosen.filter(|_| self.may_end(drawing, first, last)));
            }
        }
        rows
    }
}

fn walks() -> impl Strategy<Value = Walks> {
    let searches = prop_oneof![
        2 => Just(Search::All),
        1 => Just(Search::Any),
        2 => Just(Search::AnyShortest),
        2 => Just(Search::AllShortest),
        2 => (1_usize..=3).prop_map(Search::Paths),
        2 => (1_usize..=3).prop_map(Search::Lengths),
    ];
    let modes = prop::sample::select(vec![Mode::Walk, Mode::Trail, Mode::Simple, Mode::Acyclic]);
    let ways = prop::sample::select(vec![Way::Out, Way::In, Way::Either]);
    let labels = option::of(prop::sample::select(EDGE_LABELS.to_vec()));
    let each = prop::sample::select(vec![
        Each::Nothing,
        Each::Nothing,
        Each::Rises,
        Each::IsAbove,
        Each::IsNotTheFirst,
    ]);
    let ends = prop_oneof![
        3 => Just(End::Anywhere),
        2 => (0_i64..3).prop_map(End::At),
        1 => Just(End::WhereItBegan),
        2 => Just(End::Known),
    ];
    let times = (0_usize..=2, option::weighted(0.5, 0_usize..=2));
    let which = (searches, modes, ends);
    (which, ways, labels, each, times).prop_map(|(which, way, label, each, (least, more))| {
        let (search, mode, end) = which;
        let is_endless = matches!((search, mode), (Search::All, Mode::Walk));
        let further = more.or_else(|| is_endless.then_some(1));
        Walks {
            mode,
            search,
            label,
            way,
            each,
            least,
            most: further.map(|further| (least + further).max(1)),
            end,
        }
    })
}

/// How many times each of `rows` is there.
fn times<R: AsRef<[usize]>>(rows: &[R]) -> BTreeMap<&[usize], usize> {
    let mut times = BTreeMap::new();
    for row in rows {
        *times.entry(row.as_ref()).or_default() += 1;
    }
    times
}

/// Asks `all` of `drawing`, one after another.
fn check(drawing: &Drawing, all: &[Walks]) -> Result<(), TestCaseError> {
    let held = held(drawing);
    for asked in all {
        let text = asked.to_string();
        let wanted = asked.answer(drawing);
        if wanted.len() >= MOST_ROWS {
            continue;
        }
        for (how, answer) in [
            ("one shard", held.gql(&text, &BTreeMap::new())),
            ("two shards", held.spread(&text, &BTreeMap::new())),
        ] {
            let answer = answer.map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
            let rows = answer.rows().iter().map(|row| {
                let numbers = row.iter().filter_map(number);
                numbers.map(|number| usize::try_from(number).unwrap())
            });
            let rows: Vec<Vec<usize>> = rows.map(Iterator::collect).collect();
            prop_assert_eq!(times(&rows), times(&wanted), "{} on {}", &text, how);
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        // A failure is told in time, if not at its smallest.
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn made_up_walks_are_those_that_the_model_takes(
        drawing in drawings(),
        asked in vec(walks(), 24),
    ) {
        check(&drawing, &asked)?;
    }
}
