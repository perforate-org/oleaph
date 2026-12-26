//! Hops from the vertices of rows.

use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::EdgeLabel;
use leaph_gql::Value;
use oleaph_graph::{Ends, Vgp};

use crate::catalog::mark::Mark;
use crate::plan::{Along, Hop, Landing, Reach, Repeats, Slot, Taken, Walks};
use crate::row::Row;
use crate::row::element::{Edge, Element, Walk};
use crate::run::facts::Facts;
use crate::run::facts::changed::is_nowhere;
use crate::run::graph::{Graph, Page};
use crate::run::known::Known;
use crate::run::{Broken, within_bounds};

/// A walk that a row takes.
struct Taking {
    /// The row, by its place.
    row: usize,
    walk: Walk,
}

/// A row for each place that `hop` leads each of `rows` to.
pub(in crate::run) async fn hop<G: Graph>(
    known: &mut Known<'_, G>,
    hop: &Hop,
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let (graph, facts) = known.parts();
    // A row whose vertex is NULL leads nowhere.
    let starts = rows.iter().enumerate().filter_map(|(row, held)| {
        let walk = Walk::at(Element::node(held.get(hop.from))?);
        Some(Taking { row, walk })
    });
    let starts: Vec<_> = starts.collect();
    let near: BTreeSet<_> = starts.iter().map(|start| start.walk.end().vgp()).collect();
    let taken = match &hop.reach {
        Reach::One if let Some((to, label)) = straight(hop) => {
            across((graph, facts), (rows, to), label, starts).await?
        }
        Reach::One => longer((graph, facts), hop, Repeats::Kept, &starts).await?,
        Reach::Many(many) => walks((graph, facts), hop, many, starts).await?,
    };
    let landed = taken.into_iter().filter_map(|taking| {
        let row = rows.get(taking.row)?;
        landed(hop, row, taking.walk)
    });
    let landed: Vec<_> = landed.collect();
    if landed.is_empty() && facts.may_go_by_another(&hop.taken) {
        let marks = marks(graph, near).await?;
        known.meet(marks);
    }
    Ok(landed)
}

/// The newest mark of `partitions`, of those that are there.
async fn marks<G: Graph>(
    graph: &G,
    partitions: BTreeSet<Vgp>,
) -> Result<Option<Mark>, Broken<G::Error>> {
    let old = partitions.into_iter().filter(|vgp| !is_nowhere(*vgp));
    let pages: Vec<_> = old.map(Page::nothing).collect();
    let pages = graph.paged(&pages).await.map_err(Broken::Unread)?;
    Ok(pages.iter().map(|page| page.mark).max())
}

/// A row for each way that `hop` takes `edge`, of `row` with the vertex that it
/// sets out from then.
pub(super) fn by_edge(hop: &Hop, row: &Row, edge: Edge) -> impl Iterator<Item = Row> {
    let ends = match hop.along {
        Along::Out => [Some(edge.from()), None],
        Along::In => [None, Some(edge.to())],
        Along::Either => [
            Some(edge.from()),
            Some(edge.to()).filter(|to| *to != edge.from()),
        ],
        Along::Neither => [None, None],
    };
    let rows = ends.map(|start| {
        let start = start?;
        let row = row.with(hop.from, Element::Node(start).into_value());
        landed(hop, &row, Walk::at(start).along(edge))
    });
    rows.into_iter().flatten()
}

/// The place of the vertex that `hop` leads to and the label of its edges, if
/// it wants only those that leave the one it sets out from for that.
const fn straight(hop: &Hop) -> Option<(Slot, EdgeLabel)> {
    match (hop.to, hop.along, &hop.taken) {
        (Landing::Meet(to), Along::Out, Taken::Of(label)) => Some((to, *label)),
        _ => None,
    }
}

/// `starts`, each longer by every edge of `label` to the vertex in the place
/// `to` of its row.
async fn across<G: Graph>(
    (graph, facts): (&G, &Facts),
    (rows, to): (&[Row], Slot),
    label: EdgeLabel,
    starts: Vec<Taking>,
) -> Result<Vec<Taking>, Broken<G::Error>> {
    let aims = starts.into_iter().filter_map(|taking| {
        let to = Element::node(rows.get(taking.row)?.get(to))?;
        Some((Ends::new(taking.walk.end(), label, to), taking))
    });
    let aims: Vec<_> = aims.collect();
    let asked = aims.iter().map(|(ends, _)| *ends).collect();
    let edges = facts.between(graph, &asked).await?;
    let mut longer = Vec::new();
    for (ends, Taking { row, walk }) in aims {
        let edges = edges.get(&ends).into_iter().flatten();
        longer.extend(edges.map(|edge| Taking {
            row,
            walk: walk.along(*edge),
        }));
        longer = within_bounds(longer)?;
    }
    Ok(longer)
}

/// The walks of `many` that go on from `starts`.
async fn walks<G: Graph>(
    (graph, facts): (&G, &Facts),
    hop: &Hop,
    many: &Walks,
    starts: Vec<Taking>,
) -> Result<Vec<Taking>, Broken<G::Error>> {
    let mut found = Vec::new();
    let mut ahead = starts;
    let mut length = 0;
    while !ahead.is_empty() {
        let further = if many.most.is_none_or(|most| length < most) {
            longer((graph, facts), hop, many.edges, &ahead).await?
        } else {
            Vec::new()
        };
        if length >= many.least {
            found.append(&mut ahead);
        }
        found = within_bounds(found)?;
        ahead = further;
        length = length.saturating_add(1);
    }
    Ok(found)
}

/// `walks`, each longer by every edge that `hop` takes from its end, but
/// for those it took if they are not to come again.
async fn longer<G: Graph>(
    (graph, facts): (&G, &Facts),
    hop: &Hop,
    repeats: Repeats,
    walks: &[Taking],
) -> Result<Vec<Taking>, Broken<G::Error>> {
    let ends: BTreeSet<_> = walks.iter().map(|taking| taking.walk.end()).collect();
    let edges = facts.edges(graph, &ends, hop.along, &hop.taken).await?;
    let mut longer = Vec::new();
    for Taking { row, walk } in walks {
        let ahead = edges.get(&walk.end()).into_iter().flatten();
        let is_open = |edge| repeats == Repeats::Kept || walk.edges().all(|taken| taken != edge);
        longer.extend(ahead.filter(|edge| is_open(**edge)).map(|edge| Taking {
            row: *row,
            walk: walk.along(*edge),
        }));
        longer = within_bounds(longer)?;
    }
    Ok(longer)
}

/// `row` and what `walk`, which `hop` took from it, brings; `None` when it
/// does not lead where the row wants.
fn landed(hop: &Hop, row: &Row, walk: Walk) -> Option<Row> {
    let mut out = row.clone();
    let mut land = |landing: Landing, value: Value| match landing {
        Landing::Fill(slot) => {
            out.put(slot, value);
            true
        }
        Landing::Meet(slot) => *out.get(slot) == value,
    };
    let edges = || walk.edges().map(|edge| Element::Edge(edge).into_value());
    let is_there = land(hop.to, Element::Node(walk.end()).into_value());
    let is_taken = match (hop.edge, &hop.reach) {
        (None, _) => true,
        (Some(landing), Reach::One) => land(landing, edges().next()?),
        (Some(landing), Reach::Many(_)) => land(landing, Value::List(edges().collect())),
    };
    if !(is_there && is_taken) {
        return None;
    }
    if let Reach::Many(walks) = &hop.reach {
        let nodes: Vec<_> = walk
            .vertices()
            .map(|vertex| Element::Node(vertex).into_value())
            .collect();
        let near = nodes.iter().take(walk.len()).cloned().collect();
        let far = nodes.into_iter().skip(1).collect();
        for (slot, group) in [(walks.near, near), (walks.far, far)] {
            if let Some(slot) = slot {
                out.put(slot, Value::List(group));
            }
        }
        if let Some(slot) = walks.walk {
            out.put(slot, Element::Walk(Arc::new(walk)).into_value());
        }
    }
    Some(out)
}
