//! A plain model of the queries that are made up: it tries every way that
//! a pattern can lie on a graph, and has nothing to do with how the crate
//! goes about it.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};

/// The names of a pattern's nodes, one after another.
const NODES: [char; 4] = ['a', 'b', 'c', 'd'];

/// A node: its labels and its `x`. It also has an `id`, its place.
#[derive(Debug, Clone)]
pub(crate) struct Spot {
    pub labels: BTreeSet<&'static str>,
    pub x: Option<i64>,
}

/// A graph: its nodes, and its edges between them.
#[derive(Debug, Clone)]
pub(crate) struct Drawing {
    pub spots: Vec<Spot>,
    pub lines: Vec<(usize, &'static str, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Out,
    In,
    Either,
}

/// A hop of a pattern: `least..=most` edges, or just one when it names no
/// numbers.
#[derive(Debug, Clone)]
pub(crate) struct Leap {
    pub label: Option<&'static str>,
    pub way: Way,
    pub times: Option<(usize, usize)>,
}

/// Whether one match may take an edge twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Repeatable,
    Different,
}

/// A condition of the `x` of nodes, by their places in the pattern.
#[derive(Debug, Clone)]
pub(crate) enum Condition {
    IsNull(usize),
    Less(usize, i64),
    /// As `Less`, the number first.
    Above(usize, i64),
    Is(usize, i64),
    Equal(usize, usize),
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

/// What a query returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// The nodes of each match, and the `x` of the first.
    Matches,
    /// Each `x` of the last node, once.
    Distinct,
    /// Each `x` of the last node, once, in order, as many as this after
    /// this.
    DistinctOrdered {
        order: Order,
        skip: usize,
        most: usize,
    },
    /// The matches by the first node's `x`, as many as this after this.
    Ordered {
        order: Order,
        skip: usize,
        most: usize,
    },
    /// By the `x` of the first node, how many matches there are and the sum,
    /// the least and the count of different ones of the last node's `x`.
    Grouped,
    /// How many matches there are, told by the rows and by the last node.
    Counted,
    /// As `Counted`, by the `x` of the first node.
    CountedBy,
    /// How many nodes are the last one of a match, told apart by their `id`.
    Reached,
}

/// A query made up of a chain of nodes and hops.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    pub mode: Mode,
    /// The label each node wants, one more than there are hops.
    pub labels: Vec<Option<&'static str>>,
    pub leaps: Vec<Leap>,
    /// Whether the last node is the first again.
    pub shape: Shape,
    pub condition: Option<Condition>,
    /// A hop from the last node that need not be there.
    pub optional: Option<Leap>,
    pub wanted: Wanted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Open,
    Closed,
}

/// A row, each of its values a number or nothing.
pub(crate) type Row = Vec<Option<i64>>;

impl Display for Order {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Up => "ASC",
            Self::Down => "DESC",
        })
    }
}

impl Display for Leap {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let label = self.label.map(|label| format!(":{label}"));
        let label = label.unwrap_or_default();
        match self.way {
            Way::Out => write!(f, "-[{label}]->")?,
            Way::In => write!(f, "<-[{label}]-")?,
            Way::Either => write!(f, "-[{label}]-")?,
        }
        self.times
            .map_or(Ok(()), |(least, most)| write!(f, "{{{least},{most}}}"))
    }
}

impl Display for Condition {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::IsNull(node) => write!(f, "{}.x IS NULL", NODES[*node]),
            Self::Less(node, most) => write!(f, "{}.x < {most}", NODES[*node]),
            Self::Above(node, least) => write!(f, "{least} < {}.x", NODES[*node]),
            Self::Is(node, x) => write!(f, "{}.x = {x}", NODES[*node]),
            Self::Equal(one, other) => write!(f, "{}.x = {}.x", NODES[*one], NODES[*other]),
            Self::Not(not) => write!(f, "NOT ({not})"),
            Self::And(one, other) => write!(f, "({one}) AND ({other})"),
            Self::Or(one, other) => write!(f, "({one}) OR ({other})"),
        }
    }
}

impl Display for Asked {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self.mode {
            Mode::Repeatable => "MATCH ",
            Mode::Different => "MATCH DIFFERENT EDGES ",
        })?;
        for (place, label) in self.labels.iter().enumerate() {
            let label = label.map(|label| format!(":{label}")).unwrap_or_default();
            write!(f, "({}{label})", NODES[self.node(place)])?;
            if let Some(leap) = self.leaps.get(place) {
                write!(f, "{leap}")?;
            }
        }
        if let Some(condition) = &self.condition {
            write!(f, " WHERE {condition}")?;
        }
        let last = NODES[self.last()];
        if let Some(leap) = &self.optional {
            write!(f, " OPTIONAL MATCH ({last}){leap}(z)")?;
        }
        let ids: Vec<_> = self
            .nodes()
            .map(|node| format!("{}.id", NODES[node]))
            .collect();
        let ids = ids.join(", ");
        let z = if self.optional.is_some() {
            ", z.id"
        } else {
            ""
        };
        match &self.wanted {
            Wanted::Matches => write!(f, " RETURN a.x, {ids}{z}"),
            Wanted::Distinct => write!(f, " RETURN DISTINCT {last}.x"),
            Wanted::DistinctOrdered { order, skip, most } => write!(
                f,
                " RETURN DISTINCT {last}.x AS x ORDER BY x {order} OFFSET {skip} LIMIT {most}"
            ),
            Wanted::Ordered { order, skip, most } => write!(
                f,
                " RETURN a.x, {ids}{z} ORDER BY a.x {order}, {ids}{z} OFFSET {skip} LIMIT {most}"
            ),
            Wanted::Grouped => write!(
                f,
                " RETURN a.x, count(*) AS n, sum({last}.x) AS s, min({last}.x) AS m, \
                 count(DISTINCT {last}.x) AS d GROUP BY a.x"
            ),
            Wanted::Counted => write!(f, " RETURN count(*) AS n, count({last}) AS l"),
            Wanted::Reached => write!(f, " RETURN count(DISTINCT {last}.id) AS n"),
            Wanted::CountedBy => write!(
                f,
                " RETURN a.x, count(*) AS n, count({last}) AS l GROUP BY a.x"
            ),
        }
    }
}

impl Asked {
    /// Which of [`NODES`] is at `place` of the chain.
    fn node(&self, place: usize) -> usize {
        if self.shape == Shape::Closed && place == self.leaps.len() {
            0
        } else {
            place
        }
    }

    fn last(&self) -> usize {
        self.node(self.leaps.len())
    }

    /// The nodes of the pattern, each once.
    const fn nodes(&self) -> std::ops::Range<usize> {
        match self.shape {
            Shape::Open => 0..self.labels.len(),
            Shape::Closed => 0..self.leaps.len(),
        }
    }

    /// Whether its rows come in an order it says.
    pub(crate) const fn is_ordered(&self) -> bool {
        matches!(
            self.wanted,
            Wanted::Ordered { .. } | Wanted::DistinctOrdered { .. }
        )
    }

    /// How many matches there may be over `drawing` at most, or over part of
    /// its chain, wherever one begins.
    pub(crate) fn most_matches(&self, drawing: &Drawing) -> usize {
        let leaps = self.leaps.iter().chain(&self.optional);
        let ways = leaps.map(|leap| leap.most_walks(drawing));
        ways.fold(drawing.spots.len(), usize::saturating_mul)
    }

    /// Its answer over `drawing`.
    pub(crate) fn answer(&self, drawing: &Drawing) -> Vec<Row> {
        let mut matches = Vec::new();
        for start in 0..drawing.spots.len() {
            self.lay(drawing, &[start], &[], &mut matches);
        }
        let x = |spot: usize| drawing.spots[spot].x;
        let mut rows = Vec::new();
        for spots in matches {
            let holds = |condition: &Condition| condition.holds(&|node| x(spots[node]));
            if self
                .condition
                .as_ref()
                .is_some_and(|condition| holds(condition) != Some(true))
            {
                continue;
            }
            let last = spots[self.last()];
            let nodes = self.nodes().map(|node| spots[node]);
            let row: Vec<_> = std::iter::once(x(spots[0])).chain(nodes.map(id)).collect();
            let ends = self.optional.as_ref();
            let ends = ends.map_or_else(|| vec![Vec::new()], |leap| leap.ends(drawing, last));
            let of = if self.wanted == Wanted::Reached {
                id(last)
            } else {
                x(last)
            };
            for end in ends {
                rows.push((row.iter().copied().chain(end).collect::<Row>(), of));
            }
        }
        self.wanted.of(rows)
    }

    /// Adds to `matches` every way to go on from the match of its first
    /// nodes to `spots`, over the edges `taken`.
    fn lay(
        &self,
        drawing: &Drawing,
        spots: &[usize],
        taken: &[usize],
        matches: &mut Vec<Vec<usize>>,
    ) {
        let place = spots.len() - 1;
        let here = spots[place];
        let fits =
            self.labels[place].is_none_or(|label| drawing.spots[here].labels.contains(label));
        if !fits || here != spots[self.node(place)] {
            return;
        }
        let Some(leap) = self.leaps.get(place) else {
            matches.push(spots.to_vec());
            return;
        };
        for (end, edges) in leap.walks(drawing, here) {
            let taken: Vec<_> = taken.iter().chain(&edges).copied().collect();
            let different: BTreeSet<_> = taken.iter().collect();
            if self.mode == Mode::Repeatable || different.len() == taken.len() {
                let spots: Vec<_> = spots.iter().copied().chain([end]).collect();
                self.lay(drawing, &spots, &taken, matches);
            }
        }
    }
}

/// The `id` of a node.
fn id(spot: usize) -> Option<i64> {
    i64::try_from(spot).ok()
}

impl Leap {
    /// The `id` of each node it leads to from `start`, or of none.
    fn ends(&self, drawing: &Drawing, start: usize) -> Vec<Row> {
        let walks = self.walks(drawing, start).into_iter();
        let ends: Vec<_> = walks.map(|(end, _)| vec![id(end)]).collect();
        if ends.is_empty() {
            vec![vec![None]]
        } else {
            ends
        }
    }

    /// The edges it may take from `here`, and where each leads.
    fn steps(&self, drawing: &Drawing, here: usize) -> Vec<(usize, usize)> {
        let mut steps = Vec::new();
        for (edge, (from, label, to)) in drawing.lines.iter().enumerate() {
            let fits = self.label.is_none_or(|wanted| wanted == *label);
            let forward = fits && self.way != Way::In && *from == here;
            let back = fits && self.way != Way::Out && *to == here;
            steps.extend(forward.then_some((*to, edge)));
            // A loop is one edge, whichever way it is taken.
            let is_taken = forward && from == to;
            steps.extend((back && !is_taken).then_some((*from, edge)));
        }
        steps
    }

    /// How many walks there may be from one node at most, or back to one.
    fn most_walks(&self, drawing: &Drawing) -> usize {
        let either = Self {
            way: Way::Either,
            ..self.clone()
        };
        let spots = 0..drawing.spots.len();
        let steps = spots.map(|here| either.steps(drawing, here).len()).max();
        let steps = steps.unwrap_or_default().max(1);
        let (least, most) = self.times.unwrap_or((1, 1));
        let walks = (0..=most).scan(1_usize, |walks, _| {
            Some(std::mem::replace(walks, walks.saturating_mul(steps)))
        });
        walks.skip(least).fold(0, usize::saturating_add)
    }

    /// Where it leads from `start` in up to `most` edges, none of them twice,
    /// and in how many, each way there is.
    pub(crate) fn trails(
        &self,
        drawing: &Drawing,
        start: usize,
        most: usize,
    ) -> Vec<(usize, usize)> {
        let mut ahead = vec![(start, Vec::new())];
        let mut found = Vec::new();
        while let Some((here, taken)) = ahead.pop() {
            found.push((here, taken.len()));
            if taken.len() < most {
                let steps = self.steps(drawing, here).into_iter();
                let steps = steps.filter(|(_, edge)| !taken.contains(edge));
                let longer = |edge| taken.iter().copied().chain([edge]).collect();
                ahead.extend(steps.map(|(end, edge)| (end, longer(edge))));
            }
        }
        found
    }

    /// Where it leads from `start`, and over which edges.
    fn walks(&self, drawing: &Drawing, start: usize) -> Vec<(usize, Vec<usize>)> {
        let (least, most) = self.times.unwrap_or((1, 1));
        let mut ahead = vec![(start, Vec::new())];
        let mut found = Vec::new();
        for length in 0..=most {
            if length >= least {
                found.extend(ahead.iter().cloned());
            }
            let mut further = Vec::new();
            for (here, taken) in ahead {
                let steps = self.steps(drawing, here).into_iter();
                let longer = |edge| taken.iter().copied().chain([edge]).collect();
                further.extend(steps.map(|(end, edge)| (end, longer(edge))));
            }
            ahead = further;
        }
        found
    }
}

impl Condition {
    /// Whether it holds of nodes whose `x` are these, if that is known.
    pub(crate) fn holds(&self, x: &impl Fn(usize) -> Option<i64>) -> Option<bool> {
        match self {
            Self::IsNull(node) => Some(x(*node).is_none()),
            Self::Less(node, most) => x(*node).map(|x| x < *most),
            Self::Above(node, least) => x(*node).map(|x| x > *least),
            Self::Is(node, wanted) => x(*node).map(|x| x == *wanted),
            Self::Equal(one, other) => Some(x(*one)? == x(*other)?),
            Self::Not(not) => not.holds(x).map(|holds| !holds),
            Self::And(one, other) => match (one.holds(x), other.holds(x)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Self::Or(one, other) => match (one.holds(x), other.holds(x)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
        }
    }
}

/// Which `x` come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    Up,
    Down,
}

impl Order {
    /// Whether `one` comes before `other`.
    fn of(self, one: Option<i64>, other: Option<i64>) -> Ordering {
        match self {
            Self::Up => compare(one, other),
            Self::Down => compare(other, one),
        }
    }
}

/// `one` before `other`, nothing after every number.
fn compare(one: Option<i64>, other: Option<i64>) -> Ordering {
    (one.is_none(), one).cmp(&(other.is_none(), other))
}

impl Wanted {
    /// What it makes of `rows`, each with the last node's `x`, or its `id` if
    /// it tells them apart by that.
    fn of(&self, rows: Vec<(Row, Option<i64>)>) -> Vec<Row> {
        match self {
            Self::Matches => rows.into_iter().map(|(row, _)| row).collect(),
            Self::Distinct => {
                let different: BTreeSet<_> = rows.into_iter().map(|(_, last)| last).collect();
                different.into_iter().map(|x| vec![x]).collect()
            }
            Self::DistinctOrdered { order, skip, most } => {
                let different: BTreeSet<_> = rows.into_iter().map(|(_, last)| last).collect();
                let mut different: Vec<_> = different.into_iter().collect();
                different.sort_by(|one, other| order.of(*one, *other));
                let page = different.into_iter().skip(*skip).take(*most);
                page.map(|x| vec![x]).collect()
            }
            Self::Ordered { order, skip, most } => {
                let mut rows: Vec<_> = rows.into_iter().map(|(row, _)| row).collect();
                rows.sort_by(|one, other| {
                    let first = order.of(one[0], other[0]);
                    let rest = one.iter().zip(other).skip(1);
                    let rest = rest.map(|(here, there)| compare(*here, *there));
                    rest.fold(first, Ordering::then)
                });
                rows.into_iter().skip(*skip).take(*most).collect()
            }
            Self::Grouped => {
                let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
                for (row, last) in rows {
                    groups.entry(row[0]).or_default().push(last);
                }
                let groups = groups.into_iter().map(|(x, group)| {
                    let known: Vec<i64> = group.iter().flatten().copied().collect();
                    let different: BTreeSet<_> = known.iter().collect();
                    let sum = (!known.is_empty()).then(|| known.iter().sum());
                    let least = known.iter().min().copied();
                    vec![x, id(group.len()), sum, least, id(different.len())]
                });
                groups.collect()
            }
            Self::Counted => vec![vec![id(rows.len()); 2]],
            Self::Reached => {
                let different: BTreeSet<_> = rows.into_iter().map(|(_, last)| last).collect();
                vec![vec![id(different.len())]]
            }
            Self::CountedBy => {
                let mut counts: BTreeMap<_, usize> = BTreeMap::new();
                for (row, _) in rows {
                    *counts.entry(row[0]).or_default() += 1;
                }
                let counts = counts.into_iter();
                counts.map(|(x, n)| vec![x, id(n), id(n)]).collect()
            }
        }
    }
}
