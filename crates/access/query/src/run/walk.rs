//! Hops from the vertices of rows.

use std::collections::BTreeSet;
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_client::{Shards, Snapshot};

use super::{Broken, MOST_ROWS, Row, facts};
use crate::element::{Element, Walk};
use crate::plan::{Hop, Landing, Reach, Repeats, Walks};

/// A walk that a row takes.
struct Taking {
    /// The row, by its place.
    row: usize,
    walk: Walk,
}

/// A row for each place that `hop` leads each of `rows` to.
pub(super) async fn hop<S: Shards>(
    graph: &Snapshot<'_, S>,
    hop: &Hop,
    rows: &[Row],
) -> Result<Vec<Row>, Broken> {
    // A row whose vertex is NULL leads nowhere.
    let starts = rows.iter().enumerate().filter_map(|(row, held)| {
        let walk = Walk::at(Element::node(held.get(hop.from))?);
        Some(Taking { row, walk })
    });
    let starts: Vec<_> = starts.collect();
    let taken = match &hop.reach {
        Reach::One => longer(graph, hop, Repeats::Kept, &starts).await?,
        Reach::Many(many) => walks(graph, hop, many, starts).await?,
    };
    let landed = taken.into_iter().filter_map(|taking| {
        let row = rows.get(taking.row)?;
        landed(hop, row, taking.walk)
    });
    Ok(landed.collect())
}

/// The walks of `many` that go on from `starts`.
async fn walks<S: Shards>(
    graph: &Snapshot<'_, S>,
    hop: &Hop,
    many: &Walks,
    starts: Vec<Taking>,
) -> Result<Vec<Taking>, Broken> {
    let mut found = Vec::new();
    let mut ahead = starts;
    let mut length = 0;
    while !ahead.is_empty() {
        let further = if many.most.is_none_or(|most| length < most) {
            longer(graph, hop, many.edges, &ahead).await?
        } else {
            Vec::new()
        };
        if length >= many.least {
            found.append(&mut ahead);
        }
        if found.len().saturating_add(further.len()) > MOST_ROWS {
            return Err(Broken::TooMany);
        }
        ahead = further;
        length = length.saturating_add(1);
    }
    Ok(found)
}

/// `walks`, each longer by every edge that `hop` takes from its end, but
/// for those it took if they are not to come again.
async fn longer<S: Shards>(
    graph: &Snapshot<'_, S>,
    hop: &Hop,
    repeats: Repeats,
    walks: &[Taking],
) -> Result<Vec<Taking>, Broken> {
    let ends: BTreeSet<_> = walks.iter().map(|taking| taking.walk.end()).collect();
    let edges = facts::edges(graph, &ends, hop.along, &hop.taken).await?;
    let mut longer = Vec::new();
    for Taking { row, walk } in walks {
        let ahead = edges.get(&walk.end()).into_iter().flatten();
        let is_open = |edge| repeats == Repeats::Kept || walk.edges().all(|taken| taken != edge);
        longer.extend(ahead.filter(|edge| is_open(**edge)).map(|edge| Taking {
            row: *row,
            walk: walk.along(*edge),
        }));
        if longer.len() > MOST_ROWS {
            return Err(Broken::TooMany);
        }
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
