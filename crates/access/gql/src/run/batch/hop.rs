//! Hops of one edge from the vertices of all rows of a batch.

use oleaph_graph::{Ends, GlobalVertexId};

use super::Times;
use super::closing::Closed;
use super::column::{Batch, Column};
use super::nodes::Nodes;
use super::sides::{Sides, degrees};
use super::values::or_apart;
use crate::plan::{Along, Hop, Landing, Slot, Taken};
use crate::row::element::Edge;
use crate::run::Run;
use crate::run::facts::gathered::is_within_bounds;
use crate::run::graph::Graph;
use crate::run::lookup::walk::look_for_another;

/// Where rows lead: the row, the vertex there, and the edge if it is wanted.
#[derive(Default)]
struct Led {
    rows: Vec<u32>,
    others: Vec<GlobalVertexId>,
    edges: Option<Vec<Edge>>,
}

impl Led {
    /// `rows`, each as often as it leads somewhere, with where that is in `to`
    /// and by what in `edge`, if they are to have that.
    fn into_batch(self, rows: &Batch, to: Option<Slot>, edge: Option<Slot>) -> Batch {
        let mut led = rows.at(&self.rows);
        if let Some(slot) = to {
            led.put(slot, Column::Nodes(self.others.into()));
        }
        if let Some((slot, edges)) = edge.zip(self.edges) {
            led.put(slot, Column::Edges(edges));
        }
        led
    }
}

/// A row for each place that `hop` leads each of `rows` to, which goes on with
/// what `kept`, as many rows, holds.
pub(super) async fn hop<G: Graph>(
    run: &mut Run<'_, G>,
    hop: &Hop,
    (rows, kept): (&Batch, &Batch),
) -> Result<Option<Batch>, G::Error> {
    let Some(from) = rows.nodes(hop.from) else {
        return Ok(None);
    };
    let edge = match hop.edge {
        Some(Landing::Meet(_)) => return Ok(None),
        Some(Landing::Fill(slot)) => Some(slot),
        None => None,
    };
    // Those that an index told of before are all that it is to come to.
    let known = hop.to.met().or(hop.toward);
    let known = known.and_then(|slot| rows.nodes(slot));
    let led = if let Some(to) = known {
        across(run, hop, from.each(), to.each()).await?
    } else if hop.to.filled().is_none() {
        None
    } else if edge.is_some() {
        by_edges(run, hop, (rows, from.each())).await?
    } else {
        fanned(run, hop, (rows, from)).await?
    };
    let Some(led) = led else {
        return Ok(None);
    };
    if led.rows.is_empty() && !is_looked_for(run, hop, from).await? {
        return Ok(None);
    }
    if run.take(kept.weight_at(&led.rows)).is_err() {
        return Ok(None);
    }
    Ok(Some(led.into_batch(kept, hop.to.filled(), edge)))
}

/// Looks whether the graph knows the edges of `hop`, which leads nowhere from
/// `from`, by another label. If that fails, it is for the rows one by one.
async fn is_looked_for<G: Graph>(
    run: &mut Run<'_, G>,
    hop: &Hop,
    from: &Nodes,
) -> Result<bool, G::Error> {
    let looked = look_for_another(&mut run.known, hop, from.pages()).await;
    Ok(or_apart(looked)?.is_some())
}

/// Where `hop` leads from each of `from`, one for each of `rows`, whatever the
/// edges.
async fn fanned<G: Graph>(
    run: &Run<'_, G>,
    hop: &Hop,
    (rows, from): (&Batch, &Nodes),
) -> Result<Option<Led>, G::Error> {
    let Taken::Of(label) = hop.taken else {
        return Ok(None);
    };
    let distinct = from.distinct();
    let graph = run.graph();
    let sides = Sides::of(graph, distinct.vertices(), (label, hop.along)).await?;
    let Some(sides) = sides else {
        return Ok(None);
    };
    let places = |row| sides.most(distinct.place(row));
    let closed = Closed::of(graph, hop, (rows, places)).await?;
    let mut led = Led::default();
    for ((number, row), vertex) in (0_u32..).zip(0..).zip(from.each()) {
        let ends = sides.from((distinct.place(row), *vertex));
        led.others.extend(ends.filter(|end| closed.has(row, *end)));
        led.rows.resize(led.others.len(), number);
        if !is_within_bounds(led.rows.len()) {
            return Ok(None);
        }
    }
    Ok(Some(led))
}

/// Where `hop` leads from each of `from`, one for each of `rows`, with the
/// edges that lead there.
async fn by_edges<G: Graph>(
    run: &Run<'_, G>,
    hop: &Hop,
    (rows, from): (&Batch, &[GlobalVertexId]),
) -> Result<Option<Led>, G::Error> {
    let (graph, facts) = run.known.parts();
    let all = from.iter().copied().collect();
    let edges = facts.edges(graph, &all, hop.along, &hop.taken).await;
    let Some(edges) = or_apart(edges)? else {
        return Ok(None);
    };
    let places = |row| {
        let edges = from.get(row).and_then(|vertex| edges.get(vertex));
        edges.map_or(0, Vec::len)
    };
    let closed = Closed::of(graph, hop, (rows, places)).await?;
    let mut led = Led::default();
    let mut taken = Vec::new();
    for ((number, row), vertex) in (0_u32..).zip(0..).zip(from) {
        for edge in edges.get(vertex).into_iter().flatten() {
            let end = if edge.from() == *vertex {
                edge.to()
            } else {
                edge.from()
            };
            if closed.has(row, end) {
                led.rows.push(number);
                led.others.push(end);
                taken.push(*edge);
            }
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
    let ends = |one, other| match hop.along {
        Along::Out => Some(Ends::new(one, label, other)),
        Along::In => Some(Ends::new(other, label, one)),
        Along::Either | Along::Neither => None,
    };
    let aims = from.iter().zip(to).map(|(from, to)| ends(*from, *to));
    let Some(aims) = aims.collect::<Option<Vec<_>>>() else {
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
    for ((row, aim), end) in (0_u32..).zip(&aims).zip(to) {
        for edge in edges.get(aim).into_iter().flatten() {
            rows.push(row);
            others.push(*end);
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
        (&hop.taken, rows.nodes(hop.from), graph.sees_every_end())
    else {
        return Ok(None);
    };
    let distinct = from.distinct();
    let degrees = degrees(graph, distinct.vertices(), (*label, hop.along)).await?;
    let Some(degrees) = degrees else {
        return Ok(None);
    };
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
    if led.is_empty() && !is_looked_for(run, hop, from).await? {
        return Ok(None);
    }
    let mut led = rows.at(&led);
    led.put(times, Column::Counts(counts));
    Ok(Some(led))
}
