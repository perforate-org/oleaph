//! The cheapest paths over graphs made up at random are those that cost the
//! least of all the walks that there are.

use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use super::model::{Drawing, Way};
use super::walks::{End, Mode};
use super::{EDGE_LABELS, drawings, held, number};
use crate::graph::Held;

/// What an edge costs: as it is written, and in tenths, if a walk may take it.
type Price = (&'static str, Option<usize>);

const PRICES: [Price; 7] = [
    ("1", Some(10)),
    ("2", Some(20)),
    ("0.1", Some(1)),
    ("0.2", Some(2)),
    ("3e-1", Some(3)),
    ("10e-1", Some(10)),
    ("NULL", None),
];

/// How many of the walks that cost the least are kept.
#[derive(Debug, Clone, Copy)]
enum Kept {
    Any,
    All,
}

/// What is asked of each edge.
#[derive(Debug, Clone, Copy)]
enum Each {
    Nothing,
    /// That it costs more than two tenths.
    IsDear,
    /// That it leads to a node with a greater `x`.
    Rises,
}

#[derive(Debug, Clone)]
struct Asked {
    kept: Kept,
    mode: Mode,
    label: Option<&'static str>,
    way: Way,
    each: Each,
    least: usize,
    most: Option<usize>,
    end: End,
}

impl Display for Asked {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if matches!(self.end, End::Known) {
            f.write_str("MATCH (a), (b) ")?;
        }
        let kept = match self.kept {
            Kept::Any => "ANY",
            Kept::All => "ALL",
        };
        write!(f, "MATCH {kept} CHEAPEST {}(a)", self.mode.word())?;
        let label = self.label.map(|label| format!(":{label}"));
        let asks = match self.each {
            Each::IsDear => " WHERE e.tenths > 2",
            Each::Nothing | Each::Rises => "",
        };
        let edge = format!("[e{}{asks} COST e.cost]", label.unwrap_or_default());
        let edge = match self.way {
            Way::Out => format!("-{edge}->"),
            Way::In => format!("<-{edge}-"),
            Way::Either => format!("-{edge}-"),
        };
        match self.each {
            Each::Nothing | Each::IsDear => f.write_str(&edge),
            Each::Rises => write!(f, "((u){edge}(v) WHERE u.x < v.x)"),
        }?;
        match self.most {
            Some(most) => write!(f, "{{{},{most}}}", self.least),
            None => write!(f, "{{{},}}", self.least),
        }?;
        let end = match self.end {
            End::WhereItBegan => "a",
            End::Anywhere | End::At(_) | End::Known => "b",
        };
        match self.end {
            End::At(x) => write!(f, "(b WHERE b.x = {x})"),
            End::Anywhere | End::Known | End::WhereItBegan => write!(f, "({end})"),
        }?;
        write!(f, " RETURN a.id, {end}.id, SUM(e.tenths)")
    }
}

/// A walk, or a part of one.
#[derive(Debug, Clone)]
struct Walk {
    nodes: Vec<usize>,
    edges: Vec<usize>,
    cost: usize,
}

/// How many walks there are to a node at each cost.
type Costs = BTreeMap<usize, usize>;

/// Adds the walks of `more` to `costs`, for each node.
fn add(costs: &mut [Costs], more: &[Costs]) {
    for (all, one) in costs.iter_mut().zip(more) {
        for (cost, count) in one {
            *all.entry(*cost).or_default() += count;
        }
    }
}

impl Asked {
    /// The edges to take from `at`, what each costs, and where it goes.
    fn steps(&self, (drawing, prices): (&Drawing, &[Price]), at: usize) -> Vec<[usize; 3]> {
        let x = |node: usize| drawing.spots[node].x;
        let lines = drawing.lines.iter().zip(prices).enumerate();
        let steps = lines.filter_map(|(edge, ((from, label, to), (_, cost)))| {
            let out = (*from == at).then_some(*to);
            let back = (*to == at).then_some(*from);
            let next = match self.way {
                Way::Out => out,
                Way::In => back,
                Way::Either => out.or(back),
            }?;
            let cost = (*cost)?;
            let fits = match self.each {
                Each::Nothing => true,
                Each::IsDear => cost > 2,
                Each::Rises => x(at).zip(x(next)).is_some_and(|(one, other)| one < other),
            };
            let has_label = self.label.is_none_or(|wanted| wanted == *label);
            (fits && has_label).then_some([edge, cost, next])
        });
        steps.collect()
    }

    /// The costs of the walks from `first` to each node.
    fn costs(&self, graph: (&Drawing, &[Price]), first: usize) -> Vec<Costs> {
        let nodes = graph.0.spots.len();
        let mut costs = vec![Costs::new(); nodes];
        if self.mode != Mode::Walk {
            let first = Walk {
                nodes: vec![first],
                edges: Vec::new(),
                cost: 0,
            };
            self.go_on(graph, &first, &mut costs);
            return costs;
        }
        // The cheapest walk comes to no node again that it need not.
        let most = self.most.unwrap_or(self.least + nodes);
        let mut so_far = vec![Costs::new(); nodes];
        let _first = so_far[first].insert(0, 1);
        for length in 0..=most {
            if length >= self.least {
                add(&mut costs, &so_far);
            }
            so_far = self.one_longer(graph, &so_far);
        }
        costs
    }

    /// The costs of walks that are one edge longer than those `so_far`.
    fn one_longer(&self, graph: (&Drawing, &[Price]), so_far: &[Costs]) -> Vec<Costs> {
        let mut longer = vec![Costs::new(); so_far.len()];
        for (at, costs) in so_far.iter().enumerate() {
            // No walk that goes on from a dearer one is the cheapest.
            let Some((cost, count)) = costs.first_key_value() else {
                continue;
            };
            for [_, more, next] in self.steps(graph, at) {
                *longer[next].entry(cost + more).or_default() += count;
            }
        }
        longer
    }

    /// Adds the cost of `walk` and of all those that go on from it to `costs`.
    fn go_on(&self, graph: (&Drawing, &[Price]), walk: &Walk, costs: &mut [Costs]) {
        let (first, last) = (walk.nodes[0], walk.nodes[walk.edges.len()]);
        if walk.edges.len() >= self.least {
            *costs[last].entry(walk.cost).or_default() += 1;
        }
        let is_back = self.mode == Mode::Simple && walk.nodes[1..].contains(&first);
        if is_back || self.most == Some(walk.edges.len()) {
            return;
        }
        for [edge, cost, next] in self.steps(graph, last) {
            let may = match self.mode {
                Mode::Walk => true,
                Mode::Trail => !walk.edges.contains(&edge),
                Mode::Simple => !walk.nodes[1..].contains(&next),
                Mode::Acyclic => !walk.nodes.contains(&next),
            };
            if may {
                let longer = Walk {
                    nodes: [&walk.nodes[..], &[next]].concat(),
                    edges: [&walk.edges[..], &[edge]].concat(),
                    cost: walk.cost + cost,
                };
                self.go_on(graph, &longer, costs);
            }
        }
    }

    /// The rows, in order: both ends of each walk, and its cost.
    fn answer(&self, graph: (&Drawing, &[Price])) -> Vec<[usize; 3]> {
        let mut rows = Vec::new();
        for first in 0..graph.0.spots.len() {
            let costs = self.costs(graph, first).into_iter().enumerate();
            let ends = costs.filter(|(last, _)| match self.end {
                End::Anywhere | End::Known => true,
                End::At(x) => graph.0.spots[*last].x == Some(x),
                End::WhereItBegan => first == *last,
            });
            let best = ends.filter_map(|(last, mut found)| Some((last, found.pop_first()?)));
            rows.extend(best.flat_map(|(last, (cost, count))| {
                let count = match self.kept {
                    Kept::Any => 1,
                    Kept::All => count,
                };
                std::iter::repeat_n([first, last, cost], count)
            }));
        }
        rows
    }
}

fn asked() -> impl Strategy<Value = Asked> {
    let kept = prop::sample::select(vec![Kept::Any, Kept::All]);
    let mode = prop_oneof![
        3 => Just(Mode::Walk),
        1 => Just(Mode::Trail),
        1 => Just(Mode::Simple),
        1 => Just(Mode::Acyclic),
    ];
    let label = option::weighted(0.3, prop::sample::select(EDGE_LABELS.to_vec()));
    let way = prop::sample::select(vec![Way::Out, Way::In, Way::Either]);
    let each = prop_oneof![
        3 => Just(Each::Nothing),
        1 => Just(Each::IsDear),
        1 => Just(Each::Rises),
    ];
    let end = prop_oneof![
        3 => Just(End::Anywhere),
        1 => (0_i64..3).prop_map(End::At),
        1 => Just(End::WhereItBegan),
        2 => Just(End::Known),
    ];
    let times = (0_usize..=3, option::weighted(0.5, 0_usize..=3));
    ((kept, mode, end), label, way, each, times).prop_map(
        |((kept, mode, end), label, way, each, (least, more))| {
            // Another walk than these may have to be longer than it need be.
            let least = if mode == Mode::Walk {
                least
            } else {
                least.min(1)
            };
            Asked {
                kept,
                mode,
                label,
                way,
                each,
                least,
                most: more.map(|more| (least + more).max(1)),
                end,
            }
        },
    )
}

/// The graph that `drawing` shows, whose edges cost `prices`.
fn priced(drawing: &Drawing, prices: &[Price]) -> Held {
    let mut held = held(&Drawing {
        lines: Vec::new(),
        ..drawing.clone()
    });
    for ((from, label, to), (cost, tenths)) in drawing.lines.iter().zip(prices) {
        let tenths = tenths.map(|tenths| format!(", tenths: {tenths}"));
        let cost = format!("{{cost: {cost}{}}}", tenths.unwrap_or_default());
        let text =
            format!("MATCH (a {{id: {from}}}), (b {{id: {to}}}) INSERT (a)-[:{label} {cost}]->(b)");
        let edited = held.edit(&text, &BTreeMap::new());
        let _changes = edited.unwrap_or_else(|failed| panic!("{text}: {failed}"));
    }
    held
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        // A failure is told in time, if not at its smallest.
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    //= docs/queries.md#cheapest-paths
    //# `ANY CHEAPEST` finds one
    //# path between two nodes that costs the least in all, and `ALL CHEAPEST` every path that costs as
    //# little.
    //= docs/queries.md#cheapest-paths
    //# No path takes an edge whose cost is `NULL`, as when it has no `km`.
    #[test]
    fn made_up_cheapest_paths_are_the_cheapest_there_are(
        drawing in drawings(),
        prices in vec(prop::sample::select(PRICES.to_vec()), 7),
        all in vec(asked(), 24),
    ) {
        let held = priced(&drawing, &prices);
        for asked in all {
            let text = asked.to_string();
            let wanted = asked.answer((&drawing, &prices));
            for (how, answer) in [
                ("one shard", held.gql(&text, &BTreeMap::new())),
                ("two shards", held.spread(&text, &BTreeMap::new())),
            ] {
                let answer = answer
                    .map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
                let rows = answer.rows().iter().map(|row| {
                    // A walk of no edges costs nothing.
                    let numbers = row.iter().map(|value| number(value).unwrap_or_default());
                    numbers.map(|number| usize::try_from(number).unwrap()).collect::<Vec<_>>()
                });
                let mut rows: Vec<_> = rows.collect();
                rows.sort();
                prop_assert_eq!(&rows, &wanted, "{} on {}", &text, how);
            }
        }
    }
}
