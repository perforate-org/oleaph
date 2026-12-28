//! The graph as the tables that SQL reads.
//!
//! A label of vertices is a table of them, and a label of edges one of
//! those, with `id`, `src` and `dst` beside its properties. Nothing has to
//! declare one: a label is a table once anything carries it. One that is
//! declared has the columns that it says.

use leaph_gql::ast::{Keyword, StatementBlock, ValueType};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::{
    PhysicalPlan, PlannerError, build_block_plan_with_schema, build_statement_plan_with_schema,
};
use leaph_sql::catalog::SystemSchema;
use leaph_sql::{Lowered, Shape, Source, SqlError};

use super::Unfit;
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::{Rows, Table};

/// SQL that has a plan.
#[derive(Debug)]
pub(super) struct Planned {
    /// The GQL that does the same.
    pub block: StatementBlock,
    pub plan: PhysicalPlan,
    /// What SQL calls each column of the answer: some the same, which the
    /// plan names apart.
    pub columns: Vec<String>,
    /// Whose tables it reads.
    pub source: Source,
}

/// The plan of `sql` over the tables that `catalog` names, or the system's.
pub(super) fn plan(sql: &leaph_sql::Parsed, catalog: &Catalog) -> Result<Planned, Unfit> {
    let tables = &Named(catalog);
    let Lowered::Gql {
        statement,
        columns,
        source,
    } = sql.lower(tables)?
    else {
        return Err(SqlError::SchemaStatement.into());
    };
    let plan = match source {
        Source::Own => build_statement_plan_with_schema(&statement, None, tables),
        Source::System => build_statement_plan_with_schema(&statement, None, &SystemSchema),
    }?;
    Ok(Planned {
        block: StatementBlock {
            span: Span::DUMMY,
            first: statement,
            next: Vec::new(),
        },
        plan,
        columns,
        source,
    })
}

/// The plan of `block`, which is GQL, where `catalog` says what is unique. As
/// for any GQL, nothing else that it declares is told to the planner.
pub(super) fn keyed(
    block: &StatementBlock,
    catalog: &Catalog,
) -> Result<PhysicalPlan, PlannerError> {
    build_block_plan_with_schema(block, None, &Keyed(Named(catalog)))
}

/// What `sql` takes and gives over the tables that `catalog` names.
pub(super) fn shape(sql: &leaph_sql::Parsed, catalog: &Catalog) -> Result<Shape, SqlError> {
    sql.shape(&Named(catalog))
}

/// The tables that a catalog names, with the columns that it declares.
///
/// A query may read the graph as it was before a table was declared, so
/// this never says what holds of every row: not that a column has a value,
/// and defaults are for [`lower`](crate::plan::lower) to add in every
/// language.
pub(super) struct Named<'catalog>(&'catalog Catalog);

impl<'catalog> Named<'catalog> {
    /// Those that `catalog` names.
    pub(super) const fn new(catalog: &'catalog Catalog) -> Self {
        Self(catalog)
    }

    /// The columns of the table of `rows`.
    fn columns(&self, rows: Rows) -> impl Iterator<Item = (String, ValueType, bool)> {
        let table = self.0.table(rows);
        let columns = table.into_iter().flat_map(Table::columns);
        columns.filter_map(|column| {
            let name = self.0.property_name(column.property())?;
            Some((name.to_string(), column.kind().clone(), false))
        })
    }

    /// The table of the vertices that carry `label`.
    fn nodes(&self, label: &str) -> Option<Rows> {
        let label = Name::new(label).ok()?;
        self.0.node_label(&label).map(Rows::Nodes)
    }

    /// The declared table of the edges that carry `label`.
    fn edges(&self, label: &str) -> Option<(Rows, &Table)> {
        let label = Name::new(label).ok()?;
        let rows = self.0.edge_label(&label).map(Rows::Edges)?;
        Some((rows, self.0.table(rows)?))
    }
}

impl PropertySchema for Named<'_> {
    fn node_labels(&self) -> Vec<String> {
        let labels = self.0.node_labels();
        labels.map(|(_, name)| name.to_string()).collect()
    }

    fn edge_labels(&self) -> Vec<String> {
        let labels = self.0.edge_labels();
        labels.map(|(_, name)| name.to_string()).collect()
    }

    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let rows = labels.iter().filter_map(|label| self.nodes(label));
        rows.flat_map(|rows| self.columns(rows)).collect()
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        let table = self.edges(label).into_iter();
        table.flat_map(|(rows, _)| self.columns(rows)).collect()
    }

    fn edge_is_undirected(&self, label: &str) -> Option<bool> {
        self.edges(label).map(|_| false)
    }

    fn edge_endpoint_types(&self, label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        let table = self.edges(label).into_iter();
        let ends = table.flat_map(|(_, table)| table.ends());
        let name = |end| vec![self.0.called(Rows::Nodes(end)).to_string()];
        ends.map(|(from, to)| (name(*from), name(*to))).collect()
    }

    /// An id leaves the upper 16 of its 64 bits, so that a signed integer has
    /// room for it, which is all that SQL has.
    fn element_id_type(&self) -> ValueType {
        ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }
    }

    fn node_key(&self, label: &str) -> Option<String> {
        let table = self.0.table(self.nodes(label)?)?;
        let key = table.primary().filter(|_| table.is_settled())?;
        self.0
            .property_name(key.by().alone()?)
            .map(ToString::to_string)
    }

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        let Some(rows) = self.nodes(label) else {
            return Vec::new();
        };
        let unique = self.0.unique(rows.carriers());
        let name = |property| Some(self.0.property_name(property)?.to_string());
        unique
            .filter_map(|by| by.properties().map(name).collect())
            .collect()
    }
}

/// The same tables, of which no more is told than what is unique.
struct Keyed<'catalog>(Named<'catalog>);

impl PropertySchema for Keyed<'_> {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        self.0.node_unique_keys(label)
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::ast::ValueType;

    use super::{Named, PropertySchema};
    use crate::catalog::Catalog;
    use crate::catalog::table::tests::done;
    use crate::parsed::Parsed;
    use crate::{Text, Verb};

    #[test]
    fn sql_is_told_what_is_declared() {
        let declare = |catalog: &Catalog, sql: &str| done(catalog, sql).0;
        let person = declare(
            &Catalog::default(),
            "CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT)",
        );
        let knows = "CREATE EDGE TABLE knows (FROM person TO person, since DATE)";
        let both = declare(&person, knows);
        let named = Named::new(&both);
        let label = || "person".to_owned();
        assert_eq!(PropertySchema::node_labels(&named), [label()]);
        assert_eq!(PropertySchema::edge_labels(&named), ["knows"]);
        let columns = named.node_property_types(&[label()]);
        let columns: Vec<_> = columns.iter().map(|(name, ..)| name.as_str()).collect();
        assert_eq!(columns, ["id", "name"]);
        let since = ("since".to_owned(), ValueType::Date, false);
        assert_eq!(named.edge_property_types("knows"), [since]);
        assert_eq!(named.edge_property_types("person"), []);
        assert_eq!(named.edge_is_undirected("knows"), Some(false));
        assert_eq!(named.edge_is_undirected("likes"), None);
        let ends = (vec![label()], vec![label()]);
        assert_eq!(named.edge_endpoint_types("knows"), [ends]);
        assert_eq!(named.node_key("person").as_deref(), Some("id"));
        assert_eq!(named.node_key("knows"), None);
    }

    #[test]
    fn a_statement_tells_what_it_is() {
        let (catalog, _) = done(&Catalog::default(), "CREATE TABLE person (id INTEGER)");
        for (sql, verb, is_edit) in [
            ("SELECT id FROM person", Verb::Select, false),
            ("DELETE FROM person", Verb::Delete, true),
        ] {
            let parsed = Parsed::of(&Text::sql(sql)).unwrap();
            assert_eq!(parsed.verb(), Some(verb), "{sql}");
            assert_eq!(parsed.is_edit(), is_edit, "{sql}");
            let shape = parsed.shape(&catalog).unwrap();
            assert_eq!(shape.columns.is_empty(), is_edit, "{sql}");
        }
        let gql = Parsed::of(&Text::gql("MATCH (p:person) RETURN p.id")).unwrap();
        assert_eq!((gql.verb(), gql.is_edit()), (None, false));
    }
}
