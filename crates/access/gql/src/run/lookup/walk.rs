//! Hops from the vertices of rows.

use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::EdgeLabel;
use leaph_gql::Value;
use oleaph_graph::{Ends, GlobalVertexId, Vgp};

use crate::catalog::mark::Mark;
use crate::plan::{Along, Hop, Landing, Reach, Repeats, Slot, Taken, Walks};
use crate::row::element::{Edge, Element, Walk};
use crate::row::{Held, Row};
use crate::run::eval::known::Known;
use crate::run::facts::Facts;
use crate::run::facts::changed::is_nowhere;
use crate::run::graph::{Graph, Page};
use crate::run::group::multiplied;
use crate::run::lookup::closing::Closed;
use crate::run::{Broken, within_bounds};

/// A walk that a row takes.
struct Taking<'r> {
    row: &'r Row,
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
    let starts = rows
        .iter()
        .filter_map(|row| Some((row, row.held(hop.from).vertex()?)));
    let starts: Vec<_> = starts.collect();
    let near: BTreeSet<_> = starts.iter().map(|(_, start)| start.vgp()).collect();
    let landed = match &hop.reach {
        Reach::One => {
            if let Some((to, label)) = straight(hop, &starts) {
                across((graph, facts), (hop, to), label, starts).await?
            } else {
                onward((graph, facts), hop, starts).await?
            }
        }
        Reach::Many(many) => {
            let starts = starts.into_iter().map(|(row, start)| Taking {
                row,
                walk: Walk::at(start),
            });
            let taken = walks((graph, facts), hop, many, starts.collect()).await?;
            let landed = taken
                .into_iter()
                .filter_map(|taking| walked(hop, many, taking.row, &taking.walk));
            landed.collect()
        }
    };
    if landed.is_empty() {
        look_for_another(known, hop, near).await?;
    }
    Ok(landed)
}

/// Those of `rows` that `hop` leads anywhere, of a graph that nothing changes.
/// Each stands for so many times as many rows, with how many that is in
/// `times`; or there is a row for each place, where the graph may not know
/// that those are all seen.
pub(in crate::run) async fn tally<G: Graph>(
    known: &mut Known<'_, G>,
    (hop, times): (&Hop, Slot),
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let (graph, _) = known.parts();
    if !graph.sees_every_end() {
        return self::hop(known, hop, rows).await;
    }
    let starts = rows
        .iter()
        .filter_map(|row| Some((row, row.held(hop.from).vertex()?)));
    let starts: Vec<_> = starts.collect();
    let from = starts.iter().map(|(_, start)| *start).collect();
    let degrees = Facts::degrees(graph, &from, hop.along, &hop.taken).await?;
    let degree = |start| degrees.get(&start).copied().unwrap_or_default();
    let counted = starts.iter().map(|(row, start)| (*row, degree(*start)));
    let landed = multiplied(times, counted);
    if landed.is_empty() {
        let near = from.iter().map(|start| start.vgp()).collect();
        look_for_another(known, hop, near).await?;
    }
    Ok(landed)
}

/// Learns of newer names from the partitions `near`, where `hop` led nowhere
/// from them, if its edges may go by another number there.
pub(in crate::run) async fn look_for_another<G: Graph>(
    known: &mut Known<'_, G>,
    hop: &Hop,
    near: BTreeSet<Vgp>,
) -> Result<(), Broken<G::Error>> {
    let (graph, facts) = known.parts();
    if facts.may_go_by_another(&hop.taken) {
        let marks = marks(graph, near).await?;
        known.meet(marks);
    }
    Ok(())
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

/// A row for each edge that `hop` takes from one of `starts`, a vertex that
/// the row beside it sets out from.
async fn onward<G: Graph>(
    (graph, facts): (&G, &Facts),
    hop: &Hop,
    starts: Vec<(&Row, GlobalVertexId)>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let from = starts.iter().map(|(_, start)| *start).collect();
    let edges = facts.edges(graph, &from, hop.along, &hop.taken).await?;
    let places = |start| edges.get(start).map_or(0, Vec::len);
    let led = starts.iter().map(|(row, start)| (*row, places(start)));
    let closed = Closed::of((graph, facts), hop, led).await?;
    let mut found = Vec::new();
    for (row, start) in starts {
        let ends = closed.from(row);
        let edges = edges.get(&start).into_iter().flatten();
        let edges = edges.filter_map(|edge| Some((*edge, end(hop.along, start, *edge)?)));
        let edges = edges.filter(|(_, end)| ends.have(*end));
        found.extend(edges.filter_map(|edge| landed(hop, row, edge)));
        found = within_bounds(found)?;
    }
    Ok(found)
}

/// The vertex that `edge` leads to from `start` along `along`; `None` when it
/// does not lead from there.
fn end(along: Along, start: GlobalVertexId, edge: Edge) -> Option<GlobalVertexId> {
    let mut ways = ways(along, edge);
    ways.find(|(from, _)| *from == start).map(|(_, end)| end)
}

/// The ways to take `edge` along `along`: the vertex that each sets out from
/// and the one that it leads to. A loop is taken once.
fn ways(along: Along, edge: Edge) -> impl Iterator<Item = (GlobalVertexId, GlobalVertexId)> {
    let (from, to) = (edge.from(), edge.to());
    let ways = match along {
        Along::Out => [Some((from, to)), None],
        Along::In => [None, Some((to, from))],
        Along::Either => [Some((from, to)), (to != from).then_some((to, from))],
        Along::Neither => [None, None],
    };
    ways.into_iter().flatten()
}

/// A row for each way that `hop` takes `edge`, of `row` with the vertex that it
/// sets out from then.
pub(super) fn by_edge(hop: &Hop, row: &Row, edge: Edge) -> impl Iterator<Item = Row> {
    ways(hop.along, edge).filter_map(move |(start, end)| {
        let row = row.with([(hop.from, Element::Node(start))]);
        landed(hop, &row, (edge, end))
    })
}

/// The place of the vertex that `hop` leads to from `starts` and the label of its
/// edges, if it wants only those that leave the one it sets out from for that.
fn straight(hop: &Hop, starts: &[(&Row, GlobalVertexId)]) -> Option<(Slot, EdgeLabel)> {
    let (Along::Out, Taken::Of(label)) = (hop.along, &hop.taken) else {
        return None;
    };
    let is_known = |slot: &Slot| {
        let mut rows = starts.iter().map(|(row, _)| row);
        rows.all(|row| row.held(*slot).vertex().is_some())
    };
    let to = hop.to.met().or_else(|| hop.toward.filter(is_known))?;
    Some((to, *label))
}

/// As [`onward`], for the edges of `label` to the vertex in the place `to` of
/// each row.
async fn across<G: Graph>(
    (graph, facts): (&G, &Facts),
    (hop, to): (&Hop, Slot),
    label: EdgeLabel,
    starts: Vec<(&Row, GlobalVertexId)>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let aims = starts.into_iter().filter_map(|(row, start)| {
        let to = row.held(to).vertex()?;
        Some((row, Ends::new(start, label, to)))
    });
    let aims: Vec<_> = aims.collect();
    let asked = aims.iter().map(|(_, ends)| *ends).collect();
    let edges = facts.between(graph, &asked).await?;
    let mut found = Vec::new();
    for (row, ends) in aims {
        let edges = edges.get(&ends).into_iter().flatten();
        found.extend(edges.filter_map(|edge| {
            let end = end(hop.along, ends.from(), *edge)?;
            landed(hop, row, (*edge, end))
        }));
        found = within_bounds(found)?;
    }
    Ok(found)
}

/// The walks of `many` that go on from `starts`.
async fn walks<'r, G: Graph>(
    (graph, facts): (&G, &Facts),
    hop: &Hop,
    many: &Walks,
    starts: Vec<Taking<'r>>,
) -> Result<Vec<Taking<'r>>, Broken<G::Error>> {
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
async fn longer<'r, G: Graph>(
    (graph, facts): (&G, &Facts),
    hop: &Hop,
    repeats: Repeats,
    walks: &[Taking<'r>],
) -> Result<Vec<Taking<'r>>, Broken<G::Error>> {
    let ends: BTreeSet<_> = walks.iter().map(|taking| taking.walk.end()).collect();
    let edges = facts.edges(graph, &ends, hop.along, &hop.taken).await?;
    let mut longer = Vec::new();
    for Taking { row, walk } in walks {
        let ahead = edges.get(&walk.end()).into_iter().flatten();
        let is_open = |edge| repeats == Repeats::Kept || walk.edges().all(|taken| taken != edge);
        longer.extend(ahead.filter(|edge| is_open(**edge)).map(|edge| Taking {
            row,
            walk: walk.along(*edge),
        }));
        longer = within_bounds(longer)?;
    }
    Ok(longer)
}

/// Whether `row` may have `value` where `landing` says: it has that there, or
/// nothing yet.
fn is_met(row: &Row, landing: Landing, held: impl FnOnce() -> Held) -> bool {
    match landing {
        Landing::Fill(_) => true,
        Landing::Meet(slot) => *row.held(slot) == held(),
    }
}

/// `row` once `hop` took `edge` from it, to `end`; `None` when that is not
/// what the row wants.
fn landed(hop: &Hop, row: &Row, (edge, end): (Edge, GlobalVertexId)) -> Option<Row> {
    let node = || Held::from(Element::Node(end));
    let edge = || Held::from(Element::Edge(edge));
    let is_there = is_met(row, hop.to, node) && hop.edge.is_none_or(|to| is_met(row, to, edge));
    is_there.then(|| {
        let to = hop.to.filled().map(|slot| (slot, node()));
        let taken = hop.edge.and_then(Landing::filled);
        let values = [to, taken.map(|slot| (slot, edge()))];
        row.with(values.into_iter().flatten())
    })
}

/// `row` once `hop` took `walk`, one of `many`, from it; `None` when that is
/// not what the row wants.
fn walked(hop: &Hop, many: &Walks, row: &Row, walk: &Walk) -> Option<Row> {
    let node = || Held::from(Element::Node(walk.end()));
    let edges = || {
        let edges = walk.edges();
        let edges = edges.map(|edge| Element::Edge(edge).into_value());
        Held::from(Value::List(edges.collect()))
    };
    let is_there = is_met(row, hop.to, node) && hop.edge.is_none_or(|to| is_met(row, to, edges));
    if !is_there {
        return None;
    }
    let nodes = || {
        let vertices = walk.vertices();
        vertices.map(|vertex| Element::Node(vertex).into_value())
    };
    let near = || Value::List(nodes().take(walk.len()).collect());
    let far = || Value::List(nodes().skip(1).collect());
    let to = hop.to.filled().map(|slot| (slot, node()));
    let taken = hop.edge.and_then(Landing::filled);
    let values = [
        to,
        taken.map(|slot| (slot, edges())),
        many.near.map(|slot| (slot, near().into())),
        many.far.map(|slot| (slot, far().into())),
        many.walk
            .map(|slot| (slot, Element::Walk(Arc::new(walk.clone())).into())),
    ];
    Some(row.with(values.into_iter().flatten()))
}
