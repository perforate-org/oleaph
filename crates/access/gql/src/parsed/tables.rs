//! The graph as the tables that SQL reads.
//!
//! A label of vertices is a table of them, and a label of edges one of
//! those, with `id`, `src` and `dst` beside its properties. Nothing has to
//! declare one: a label is a table once anything carries it.

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::{PhysicalPlan, build_statement_plan_with_schema};
use leaph_sql::{Lowered, SqlError};

use super::Unfit;
use crate::catalog::Catalog;

/// The plan of `sql` over the tables that `catalog` names, and what SQL calls
/// each column of its answer: some the same, which the plan names apart.
pub(super) fn plan(
    sql: &leaph_sql::Parsed,
    catalog: &Catalog,
) -> Result<(PhysicalPlan, Vec<String>), Unfit> {
    let tables = &Tables(catalog);
    let Lowered::Gql { statement, columns } = sql.lower(tables)? else {
        return Err(SqlError::SchemaStatement.into());
    };
    let plan = build_statement_plan_with_schema(&statement, None, tables)?;
    Ok((plan, columns))
}

/// The tables that a catalog names, whose columns nothing declares.
struct Tables<'catalog>(&'catalog Catalog);

impl PropertySchema for Tables<'_> {
    fn node_labels(&self) -> Vec<String> {
        let labels = self.0.node_labels();
        labels.map(|(_, name)| name.to_string()).collect()
    }

    fn edge_labels(&self) -> Vec<String> {
        let labels = self.0.edge_labels();
        labels.map(|(_, name)| name.to_string()).collect()
    }

    fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}
