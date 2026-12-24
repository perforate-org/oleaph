//! Vertices found by what an index tells of them.

use std::collections::BTreeSet;

use futures_util::future::try_join;
use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use super::function;
use super::graph::Graph;
use super::known::Known;
use super::{Broken, within_bounds};
use crate::catalog::index::entry::{Sought, Stretch};
use crate::plan::{Lookup, Slot};
use crate::row::Row;
use crate::row::element::Element;

/// Where the vertices for a row are looked for.
enum Where {
    /// Nowhere: nothing compares with a NULL.
    Nowhere,
    /// Among the entries of an index in a stretch.
    There(Stretch),
    /// Among all that have the label.
    Everywhere,
}

impl Where {
    /// Where `index` tells of what compares with `values` as `lookup` says.
    fn of(lookup: &Lookup, values: Vec<Value>) -> Self {
        if values.contains(&Value::Null) {
            return Self::Nowhere;
        }
        let ops = lookup.by.iter().map(|(op, _)| *op);
        let sought = ops.zip(values);
        let sought: Vec<_> = sought
            .map(|(op, value)| Sought::Compared(op, value))
            .collect();
        match lookup.index.stretch(&sought) {
            Some(stretch) if stretch.is_empty() => Self::Nowhere,
            Some(stretch) => Self::There(stretch),
            None => Self::Everywhere,
        }
    }
}

/// A row for each vertex that `lookup` finds for one of `rows`, and maybe
/// others with its label.
pub(super) async fn lookup<G: Graph>(
    known: &mut Known<'_, G>,
    slot: Slot,
    lookup: &Lookup,
    rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let values = known.settle(|sight| {
        let of = |row| {
            let values = lookup.by.iter().map(|(_, value)| sight.eval(value, row));
            let values: Vec<_> = values.collect::<Result<_, _>>()?;
            function::known(&values)?;
            Ok(values)
        };
        rows.iter().map(of).collect::<Result<Vec<_>, _>>()
    });
    let values = values.await?.into_iter();
    let mut wanted: Vec<_> = values.map(|values| Where::of(lookup, values)).collect();
    let stretches: BTreeSet<_> = wanted
        .iter()
        .filter_map(|wanted| match wanted {
            Where::There(stretch) => Some(stretch.clone()),
            Where::Nowhere | Where::Everywhere => None,
        })
        .collect();
    let stretches: Vec<_> = stretches.into_iter().collect();
    let label = lookup.index.label();
    let mut told = Vec::new();
    if !stretches.is_empty() {
        let (graph, _) = known.parts();
        let listing = graph.listing(&stretches).await.map_err(Broken::Unread)?;
        match known.facts_mut().told_by(&lookup.index, &listing) {
            Some(all) => told = all,
            None => wanted.fill_with(|| Where::Everywhere),
        }
    }
    let all = if wanted.iter().any(|it| matches!(it, Where::Everywhere)) {
        vertices(known, Some(label)).await?
    } else {
        Vec::new()
    };
    let mut found = Vec::new();
    for (row, place) in rows.iter().zip(&wanted) {
        let some = match place {
            Where::Nowhere => &[],
            Where::Everywhere => all.as_slice(),
            Where::There(stretch) => {
                let at = stretches.binary_search(stretch).ok();
                at.and_then(|at| told.get(at))
                    .map_or(&[][..], Vec::as_slice)
            }
        };
        let some = some.iter();
        found.extend(some.map(|vertex| row.with(slot, Element::Node(*vertex).into_value())));
        found = within_bounds(found)?;
    }
    Ok(found)
}

/// The vertices with `label`, or all of them without one. It has the graph
/// say what indexes there are, for a query that knows of none of the label.
pub(super) async fn vertices<G: Graph>(
    known: &mut Known<'_, G>,
    label: Option<NodeLabel>,
) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
    let (graph, facts) = known.parts();
    if let Some(one) = label.filter(|_| facts.mark().is_none()) {
        let both = try_join(graph.vertices(label), graph.listing(&[])).await;
        let (listed, listing) = both.map_err(Broken::Unread)?;
        return Ok(known.facts_mut().listed(one, listed, &listing));
    }
    let listed = graph.vertices(label).await.map_err(Broken::Unread)?;
    Ok(known.facts().vertices(label, listed))
}
