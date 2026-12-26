//! Having what a graph has already keep to a table that is declared of it.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::EdgeLabel;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{Ends, GlobalVertexId};

use super::kept;
use crate::catalog::Catalog;
use crate::catalog::index::entry::Seen;
use crate::catalog::table::{Rows, Table};
use crate::plan::lower;
use crate::plan::{Along, Taken};
use crate::row::element::Owner;
use crate::run::Broken;
use crate::run::changed::Changes;
use crate::run::eval::{Sight, constant};
use crate::run::facts::{Facts, Read, Want};
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::known::Known;

/// Some of what a table may be of.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Part<'a> {
    /// These vertices.
    Nodes(&'a [GlobalVertexId]),
    /// All edges between each two of these, by their label.
    Edges(&'a [Ends]),
}

/// What the columns of a table that have a default have by it.
type Presets = Vec<(PropertyId, Vec<u8>)>;

/// The changes that have each in `part` that is a row of the table of `rows`
/// in `catalog` keep to it, by what `graph` has.
///
/// Its values become ones of the types of the columns, and it gets the
/// defaults where it has nothing. There are none when the table is not there
/// any more, or goes.
///
/// # Errors
///
/// [`Broken`]: with [`Fault::Breach`] when one cannot keep to it.
pub async fn adapt<G: Graph>(
    graph: &G,
    (catalog, rows): (&Catalog, Rows),
    part: Part<'_>,
) -> Result<Changes, Broken<G::Error>> {
    if catalog.table(rows).is_none_or(Table::is_leaving) {
        return Ok(Changes::default());
    }
    let presets = presets(catalog, rows)?;
    let mut known = Known::with(graph, Facts::keeping(catalog));
    let owners = match part {
        Part::Nodes(vertices) => {
            let wants = vertices.iter().map(|vertex| Want::Vertex(*vertex));
            let read = Read::of(graph, wants.collect()).await?;
            known.facts_mut().learn(read)?;
            let owners = vertices.iter().copied().map(Owner::Node);
            owners.collect::<BTreeSet<_>>()
        }
        Part::Edges(ends) => {
            let ends = ends.iter().copied().collect();
            let edges = known.facts().between(graph, &ends).await?;
            edges.into_values().flatten().map(Owner::Edge).collect()
        }
    };
    let adapted = known.settle(|sight| {
        let all = owners
            .iter()
            .map(|owner| adapted(sight, *owner, (rows, &presets)));
        all.collect::<Result<Vec<_>, _>>()
    });
    for (owner, record) in adapted.await?.into_iter().flatten() {
        known.facts_mut().rewrite(owner, record);
    }
    Ok(known.facts().changes()?)
}

/// The two ends of each edge of `label` that leaves one of `vertices`, by
/// what `graph` has.
///
/// # Errors
///
/// [`Broken`].
pub async fn ends_from<G: Graph>(
    graph: &G,
    label: EdgeLabel,
    vertices: &[GlobalVertexId],
) -> Result<BTreeSet<Ends>, Broken<G::Error>> {
    let vertices = vertices.iter().copied().collect();
    let taken = Taken::Of(label);
    let facts = Facts::default();
    let edges = facts.edges(graph, &vertices, Along::Out, &taken).await?;
    let ends = edges.into_values().flatten();
    Ok(ends
        .map(|edge| Ends::new(edge.from(), label, edge.to()))
        .collect())
}

/// The defaults of the new columns of the table of `rows`, as `catalog` has
/// it: a row that has nothing in one of the others was to have nothing.
fn presets(catalog: &Catalog, rows: Rows) -> Result<Presets, Fault> {
    let table = catalog.table(rows);
    let (mut presets, nothing) = (Vec::new(), BTreeMap::new());
    let new = table.into_iter().flat_map(|table| {
        let columns = table.columns().iter();
        columns.filter(|column| table.is_new(column.property()))
    });
    for column in new {
        let preset = column.preset();
        // It could be computed as it was declared, unless it says what time
        // it is: that a row was there before says nothing of when.
        let preset = preset.and_then(|preset| lower::preset(preset, catalog, &nothing).ok());
        let value = preset.as_ref().map(constant).transpose()?;
        let bytes = value.as_ref().map(kept).transpose()?.flatten();
        presets.extend(bytes.map(|bytes| (column.property(), bytes)));
    }
    Ok(presets)
}

/// `owner` with what it is to keep, unless it is no row of the table of
/// `rows`, whose defaults are `presets`, or as it is to be.
fn adapted(
    sight: &Sight<'_>,
    owner: Owner,
    (rows, presets): (Rows, &Presets),
) -> Result<Option<(Owner, Record)>, Fault> {
    let facts = sight.facts();
    if let Owner::Node(vertex) = owner
        && facts.has(vertex) != Some(true)
    {
        return Ok(None);
    }
    sight.keep(owner)?;
    let Some((_, now)) = facts.shift(owner) else {
        return Ok(None);
    };
    let (Seen::Node(_, held) | Seen::Edge(_, held)) = now;
    let is_row = match (rows, now) {
        (Rows::Nodes(label), Seen::Node(labels, _)) => labels.contains(&label),
        (Rows::Edges(label), Seen::Edge(carried, _)) => label == carried,
        (Rows::Nodes(_), Seen::Edge(..)) | (Rows::Edges(_), Seen::Node(..)) => false,
    };
    if !is_row {
        return Ok(None);
    }
    let missing = presets.iter();
    let missing = missing.filter(|(property, _)| held.get(*property).is_none());
    let values = held
        .iter()
        .map(|(property, value)| (property, value.to_vec()));
    let whole = Record::of(values.chain(missing.cloned())).map_err(|_| Fault::NotKept)?;
    let whole = facts.adapted(rows, (now, whole))?;
    if let Owner::Edge(edge) = owner {
        super::conform::joins(sight, edge)??;
    }
    Ok((whole != *held).then_some((owner, whole)))
}
