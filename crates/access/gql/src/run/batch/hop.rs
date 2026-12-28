//! Hops of one edge from the vertices of all rows of a batch.

use std::iter::once;

use oleaph_graph::{Ends, Fans, GlobalVertexId};

use super::Times;
use super::column::{Batch, Column};
use super::nodes::Nodes;
use super::values::or_apart;
use crate::plan::{Along, Hop, Landing, Slot, Taken};
use crate::row::element::Edge;
use crate::run::facts::{Way, carrying, ways};
use crate::run::graph::Graph;
use crate::run::{Run, is_within_bounds};

/// Where rows lead: the row, the vertex there, and the edge if it is wanted.
struct Led {
    rows: Vec<u32>,
    others: Vec<GlobalVertexId>,
    edges: Option<Vec<Edge>>,
}

impl Led {
    /// `rows`, each as often as it leads somewhere, with where that is in `to`
    /// and by what in `edge`, if they are to have that. None at all are for
    /// whoever looks why: the graph may know another label.
    fn into_batch(self, rows: &Batch, to: Option<Slot>, edge: Option<Slot>) -> Option<Batch> {
        if self.rows.is_empty() {
            return None;
        }
        let mut led = rows.at(&self.rows);
        if let Some(slot) = to {
            led.put(slot, Column::Nodes(self.others.into()));
        }
        if let Some((slot, edges)) = edge.zip(self.edges) {
            led.put(slot, Column::Edges(edges));
        }
        Some(led)
    }
}

/// The vertices in `slot`, if all of `rows` have one there.
fn nodes(rows: &Batch, slot: Slot) -> Option<&Nodes> {
    match &**rows.column(slot)? {
        Column::Nodes(nodes) => Some(nodes),
        Column::Edges(_) | Column::Counts(_) | Column::Beside(_) | Column::Mixed(_) => None,
    }
}

/// A row for each place that `hop` leads each of `rows` to, which goes on with
/// what `kept`, as many rows, holds.
pub(super) async fn hop<G: Graph>(
    run: &mut Run<'_, G>,
    hop: &Hop,
    (rows, kept): (&Batch, &Batch),
) -> Result<Option<Batch>, G::Error> {
    let Some(from) = nodes(rows, hop.from) else {
        return Ok(None);
    };
    let edge = match hop.edge {
        Some(Landing::Meet(_)) => return Ok(None),
        Some(Landing::Fill(slot)) => Some(slot),
        None => None,
    };
    let led = match hop.to {
        Landing::Meet(slot) => match nodes(rows, slot) {
            Some(to) => across(run, hop, from.each(), to.each()).await?,
            None => None,
        },
        Landing::Fill(_) if edge.is_some() => by_edges(run, hop, from.each()).await?,
        Landing::Fill(_) => fanned(run, hop, from).await?,
    };
    Ok(led.and_then(|led| led.into_batch(kept, hop.to.filled(), edge)))
}

/// Where `hop` leads from each of `from`, whatever the edges.
async fn fanned<G: Graph>(
    run: &Run<'_, G>,
    hop: &Hop,
    from: &Nodes,
) -> Result<Option<Led>, G::Error> {
    let Taken::Of(label) = hop.taken else {
        return Ok(None);
    };
    let distinct = from.distinct();
    let from = from.each();
    let graph = run.graph();
    let mut sides: Vec<(Way, Fans)> = Vec::new();
    for number in once(label).chain(carrying(label)) {
        for way in ways(hop.along) {
            let fans = graph.fans(&distinct.vertices, number, way.direction());
            let Some(fans) = fans.await? else {
                return Ok(None);
            };
            if !fans.others().is_empty() {
                sides.push((*way, fans));
            }
        }
    }
    let ends = (0..from.len()).map(|row| {
        let place = distinct.place(row);
        let ends = sides.iter().map(|(_, fans)| fans.at(place).len());
        ends.fold(0, usize::saturating_add)
    });
    let ends = ends.fold(0, usize::saturating_add);
    if !is_within_bounds(ends) {
        return Ok(None);
    }
    let mut rows = Vec::with_capacity(ends);
    let mut others = Vec::with_capacity(ends);
    for ((number, row), vertex) in (0_u32..).zip(0..).zip(from) {
        let place = distinct.place(row);
        for (way, fans) in &sides {
            let fan = fans.at(place);
            match way {
                Way::Out | Way::In => others.extend_from_slice(fan),
                Way::Back => others.extend(fan.iter().filter(|other| *other != vertex)),
            }
            rows.resize(others.len(), number);
        }
    }
    Ok(Some(Led {
        rows,
        others,
        edges: None,
    }))
}

/// Where `hop` leads from each of `from`, with the edges that lead there.
async fn by_edges<G: Graph>(
    run: &Run<'_, G>,
    hop: &Hop,
    from: &[GlobalVertexId],
) -> Result<Option<Led>, G::Error> {
    let (graph, facts) = run.known.parts();
    let all = from.iter().copied().collect();
    let edges = facts.edges(graph, &all, hop.along, &hop.taken).await;
    let Some(edges) = or_apart(edges)? else {
        return Ok(None);
    };
    let mut led = Led {
        rows: Vec::new(),
        others: Vec::new(),
        edges: None,
    };
    let mut taken = Vec::new();
    for (row, vertex) in (0_u32..).zip(from) {
        for edge in edges.get(vertex).into_iter().flatten() {
            let (from, to) = (edge.from(), edge.to());
            led.rows.push(row);
            led.others.push(if from == *vertex { to } else { from });
            taken.push(*edge);
        }
        if !is_within_bounds(taken.len()) {
            return Ok(None);
        }
    }
    led.edges = Some(taken);
    Ok(Some(led))
}

/// The edges that `hop` takes from each of `from` to the one of `to` beside it.
async fn across<G: Graph>(
    run: &Run<'_, G>,
    hop: &Hop,
    from: &[GlobalVertexId],
    to: &[GlobalVertexId],
) -> Result<Option<Led>, G::Error> {
    let Taken::Of(label) = hop.taken else {
        return Ok(None);
    };
    let ends = |from, to| match hop.along {
        Along::Out => Some(Ends::new(from, label, to)),
        Along::In => Some(Ends::new(to, label, from)),
        Along::Either | Along::Neither => None,
    };
    let aims: Option<Vec<_>> = { from.iter().zip(to) }
        .map(|(from, to)| ends(*from, *to))
        .collect();
    let Some(aims) = aims else {
        return Ok(None);
    };
    let (graph, facts) = run.known.parts();
    let asked = aims.iter().copied().collect();
    let Some(edges) = or_apart(facts.between(graph, &asked).await)? else {
        return Ok(None);
    };
    let mut rows = Vec::new();
    let mut others = Vec::new();
    let mut taken = Vec::new();
    for ((row, aim), to) in (0_u32..).zip(&aims).zip(to) {
        for edge in edges.get(aim).into_iter().flatten() {
            rows.push(row);
            others.push(*to);
            taken.push(*edge);
        }
        if !is_within_bounds(rows.len()) {
            return Ok(None);
        }
    }
    Ok(Some(Led {
        rows,
        others,
        edges: Some(taken),
    }))
}

/// Those of `rows` that `hop` leads anywhere, with how many times as many rows
/// each stands for in `times`.
pub(super) async fn tally<G: Graph>(
    run: &mut Run<'_, G>,
    (hop, times): (&Hop, Slot),
    rows: &Batch,
) -> Result<Option<Batch>, G::Error> {
    let graph = run.graph();
    let (Taken::Of(label), Some(from), true) =
        (&hop.taken, nodes(rows, hop.from), graph.sees_every_end())
    else {
        return Ok(None);
    };
    let distinct = from.distinct();
    let mut degrees = vec![0_u64; distinct.vertices.len()];
    for number in once(*label).chain(carrying(*label)) {
        for way in ways(hop.along) {
            let some = graph.degrees(&distinct.vertices, number, way.direction());
            let Some(some) = some.await? else {
                return Ok(None);
            };
            for (sum, degree) in degrees.iter_mut().zip(some) {
                *sum = sum.saturating_add(degree.into());
            }
        }
    }
    let before = Times::of(rows, times);
    let mut led = Vec::new();
    let mut counts = Vec::new();
    for (number, row) in (0_u32..).zip(0..rows.len()) {
        let degree = degrees.get(distinct.place(row)).copied();
        if let Some(degree) = degree.filter(|degree| *degree > 0) {
            led.push(number);
            counts.push(before.at(row).saturating_mul(degree));
        }
    }
    if led.is_empty() {
        return Ok(None);
    }
    let mut led = rows.at(&led);
    led.put(times, Column::Counts(counts));
    Ok(Some(led))
}
