//! Hops from the vertices of rows.

mod cheapest;
mod shortest;
mod walks;

use std::collections::BTreeSet;

use lara_graph::EdgeLabel;
use leaph_gql_planner::plan::PathEnds;
use oleaph_graph::{Ends, GlobalVertexId, Vgp};
use oleaph_paths::parted;

use self::cheapest::cheapest;
use self::shortest::shortest;
use self::walks::walks;
use crate::catalog::mark::Mark;
use crate::plan::{Along, Chosen, Hop, Landing, Measure, Once, Reach, Slot, Taken};
use crate::row::element::{Edge, Element};
use crate::row::{Held, Row};
use crate::run::eval::known::Known;
use crate::run::facts::Facts;
use crate::run::facts::changed::is_nowhere;
use crate::run::graph::{Graph, Page};
use crate::run::group::multiplied;
use crate::run::lookup::closing::Closed;
use crate::run::{Broken, is_met};

/// Which paths a search is to choose, as `chosen` says.
pub(super) const fn chosen(chosen: Chosen) -> parted::Chosen {
    match chosen {
        Chosen::All => parted::Chosen::Lengths(usize::MAX),
        Chosen::Paths(most) => parted::Chosen::Ways(most),
        Chosen::Lengths(most) => parted::Chosen::Lengths(most),
    }
}

/// What a searched path may come to once, as `once` says.
pub(super) const fn once(once: Once) -> parted::Once {
    match once {
        Once::Nothing => parted::Once::Nothing,
        Once::Edges => parted::Once::Edges,
        Once::Vertices(PathEnds::MayMeet) => parted::Once::Inner,
        Once::Vertices(PathEnds::Apart) => parted::Once::Vertices,
    }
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
            if let Measure::Cost(price) = &many.measure {
                cheapest(known, (hop, many, price), &starts).await?
            } else if many.are_shortest() {
                shortest((graph, facts), (hop, many), &starts).await?
            } else {
                walks(known, (hop, many), starts).await?
            }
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
    let mut found = facts.gather();
    for (row, start) in starts {
        let ends = closed.from(row);
        let edges = edges.get(&start).into_iter().flatten();
        let edges = edges.filter_map(|edge| Some((*edge, end(hop.along, start, *edge)?)));
        let edges = edges.filter(|(_, end)| ends.have(*end));
        found.add(edges.filter_map(|edge| landed(hop, row, edge)))?;
    }
    Ok(found.done())
}

/// The vertex that `edge` leads to from `start` along `along`; `None` when it
/// does not lead from there.
fn end(along: Along, start: GlobalVertexId, edge: Edge) -> Option<GlobalVertexId> {
    let mut ways = along.ways((edge.from(), edge.to()));
    ways.find(|(from, _)| *from == start).map(|(_, end)| end)
}

/// A row for each way that `hop` takes `edge`, of `row` with the vertex that it
/// sets out from then.
pub(super) fn by_edge(hop: &Hop, row: &Row, edge: Edge) -> impl Iterator<Item = Row> {
    hop.along
        .ways((edge.from(), edge.to()))
        .filter_map(move |(start, end)| {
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
    let mut found = facts.gather();
    for (row, ends) in aims {
        let edges = edges.get(&ends).into_iter().flatten();
        found.add(edges.filter_map(|edge| {
            let end = end(hop.along, ends.from(), *edge)?;
            landed(hop, row, (*edge, end))
        }))?;
    }
    Ok(found.done())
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
