//! What someone sees of a catalog.

use std::sync::Arc;

use oleaph_data::PropertyId;

use super::visible::Visible;
use super::writable::Writable;
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::Column;
use crate::catalog::table::comment::Subject;

/// As [`Catalog::seen`], of `held`.
pub(in crate::catalog) fn seen(
    held: &Catalog,
    visible: &Visible,
    writable: Option<&Writable>,
) -> Catalog {
    let tables = held.tables.seen(visible, writable);
    let mut told = writable.map(Writable::named).unwrap_or_default();
    if writable.is_some() {
        let columns = tables.iter().flat_map(|(_, table)| table.columns());
        told.extend(columns.map(Column::property));
    }
    let nodes = held.node_labels().filter(|(label, _)| {
        let names = |by: &Writable| by.names_nodes(*label);
        visible.has_nodes(*label) || writable.is_some_and(names)
    });
    let edges = held.edge_labels().filter(|(label, _)| {
        let names = |by: &Writable| by.names_edges(*label);
        visible.has_edges(*label) || writable.is_some_and(names)
    });
    let properties = held.properties.iter().filter(|(number, _)| {
        let property = PropertyId::new(*number);
        visible.shows_somewhere(property) || told.contains(&property)
    });
    let nodes = nodes.map(|(_, name)| name.clone()).collect();
    let edges = edges.map(|(_, name)| name.clone()).collect();
    let properties = properties.map(|(_, name)| name.clone()).collect();
    let seen = Catalog {
        version: held.version,
        node_labels: Arc::new(held.node_labels.only(&nodes)),
        edge_labels: Arc::new(held.edge_labels.only(&edges)),
        properties: Arc::new(held.properties.only(&properties)),
        indexes: Arc::new(held.indexes.seen(visible)),
        layouts: Arc::new(held.layouts.seen(
            |label| visible.has_edges(label),
            |label, property| visible.edge_shows(label, property),
        )),
        tables: Arc::new(tables),
        comments: Arc::clone(&held.comments),
        views: Arc::clone(&held.views),
        schemas: Arc::clone(&held.schemas),
    };
    // One of whose rows something is hidden is nobody's to know of, whoever may
    // change them.
    let is_there = |table: &Name, column: Option<&Name>| {
        let whole = || Some((seen.rows_called(table)?, None));
        let of = |(rows, property)| (rows, Some(property));
        let read = column.map_or_else(whole, |column| seen.column_called(table, column).map(of));
        read.is_some_and(|(rows, property)| rows.are_told(visible, property))
    };
    let is_hidden = |table: &Name, column: Option<&Name>| {
        let is_kept = column.map_or_else(
            || held.rows_called(table).is_some(),
            |column| held.column_called(table, column).is_some(),
        );
        is_kept && !is_there(table, column)
    };
    let is_type = |name: &Name| seen.has_type(name);
    let views = Arc::new(seen.views.only(is_there, is_hidden, is_type));
    let seen = Catalog { views, ..seen };
    let schemas = seen.schemas.only(|schema| {
        let all = seen.node_labels().map(|(_, name)| name);
        let mut labels = all.chain(seen.edge_labels().map(|(_, name)| name));
        labels.any(|name| schema.has_within(name)) || seen.within(schema).next().is_some()
    });
    let schemas = Arc::new(schemas);
    Catalog { schemas, ..seen }.remarked(|subject| match subject {
        Subject::Table(rows) => rows.are_told(visible, None),
        Subject::Column(rows, property) => rows.are_told(visible, Some(*property)),
        Subject::Rule(..)
        | Subject::Index(_)
        | Subject::Sequence(_)
        | Subject::View(_)
        | Subject::Type(_)
        | Subject::Schema(_)
        | Subject::Function(_) => true,
    })
}
