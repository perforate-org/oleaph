//! The graph as the tables that SQL reads.
//!
//! A label of vertices is a table of them, and a label of edges one of
//! those, with `id`, `src` and `dst` beside its properties. Nothing has to
//! declare one: a label is a table once anything carries it. One that is
//! declared has the columns that it says.

use std::collections::BTreeSet;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, Keyword, ObjectName, StatementBlock, ValueType};
use leaph_gql::postgres::Drawn;
use leaph_gql::token::Span;
use leaph_gql::type_check::{Arbiter, PropertySchema};
use leaph_gql_planner::{
    PhysicalPlan, PlannerError, build_block_plan_with_schema, build_statement_plan_with_schema,
};
use leaph_sql::catalog::SystemSchema;
use leaph_sql::schema::{Timing, TriggerEvent};
use leaph_sql::{Lowered, Shape, Source, SqlError};

use super::{Knowing, Unfit};
use crate::catalog::Catalog;
use crate::catalog::index::Index;
use crate::catalog::index::by::By;
use crate::catalog::index::part::Part;
use crate::catalog::name::Name;
use crate::catalog::source::Clause;
use crate::catalog::source::Source as Spelled;
use crate::catalog::table::preset::{Filling, Uuids};
use crate::catalog::table::sequence::Sequence;
use crate::catalog::table::{Rows, Table};
use crate::plan::access::implied::is_implied;
use crate::plan::lower::clause as clause_of;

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
    let Lowered::Gql {
        statement,
        columns,
        source,
    } = sql.lower(&Named::with_defaults(catalog))?
    else {
        return Err(SqlError::SchemaStatement.into());
    };
    let plan = match &source {
        Source::Own | Source::Both(_) => {
            build_statement_plan_with_schema(&statement, None, &Named::new(catalog))
        }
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

/// The plan of `block`, which is GQL, where `catalog` says what is unique. Unless it
/// was SQL, nothing else that it declares is told to the planner.
pub(super) fn keyed(
    (block, knowing): (&StatementBlock, Knowing),
    catalog: &Catalog,
) -> Result<PhysicalPlan, PlannerError> {
    let named = Named::new(catalog);
    match knowing {
        Knowing::Keys => build_block_plan_with_schema(block, None, &Keyed(named)),
        Knowing::Tables => build_block_plan_with_schema(block, None, &named),
    }
}

/// What `sql` takes and gives over the tables that `catalog` names.
pub(super) fn shape(sql: &leaph_sql::Parsed, catalog: &Catalog) -> Result<Shape, SqlError> {
    sql.shape(&Named::new(catalog))
}

/// The columns of the tables that `sql` names which `catalog` has worked out from others.
pub(super) fn computed(sql: &leaph_sql::Parsed, catalog: &Catalog) -> BTreeSet<String> {
    let names = sql.mentions();
    let names = names.tables().filter_map(|name| Name::new(name).ok());
    let rows = names.flat_map(|name| {
        let nodes = catalog.node_label(&name).map(Rows::Nodes);
        nodes
            .into_iter()
            .chain(catalog.edge_label(&name).map(Rows::Edges))
    });
    let columns = rows
        .filter_map(|rows| catalog.table(rows))
        .flat_map(Table::columns);
    let computed = columns.filter(|column| matches!(column.filling(), Some(Filling::Computed(_))));
    let called = computed.filter_map(|column| catalog.property_name(column.property()));
    called.map(ToString::to_string).collect()
}

/// The tables that a catalog names, with the columns that it declares.
///
/// A query may read the graph as it was before a table was declared, so
/// this never says what holds of every row, such as that a column has a value.
pub(super) struct Named<'catalog>(&'catalog Catalog, Defaults);

/// Whether the defaults of columns are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Defaults {
    /// To what puts one where SQL says `DEFAULT`, or reads what was to be
    /// written.
    Told,
    /// Not to what would add them to a new row: that is for
    /// [`lower`](crate::plan::lower) to do, in every language.
    Untold,
}

impl<'catalog> Named<'catalog> {
    /// Those that `catalog` names.
    pub(super) const fn new(catalog: &'catalog Catalog) -> Self {
        Self(catalog, Defaults::Untold)
    }

    /// The same, with the defaults of their columns.
    const fn with_defaults(catalog: &'catalog Catalog) -> Self {
        Self(catalog, Defaults::Told)
    }

    /// What the columns of the table of `rows` are where a row says nothing of
    /// them, if that is told.
    fn defaults(&self, rows: Rows) -> Vec<(String, Expr)> {
        let table = self.0.table(rows).filter(|_| self.1 == Defaults::Told);
        let columns = table.into_iter().flat_map(Table::columns);
        let defaults = columns.filter_map(|column| {
            let property = column.property();
            let value = match column.filling()? {
                Filling::Written(value, _) => value.clone(),
                Filling::Uuid(Uuids::Random) => call(Drawn::RandomUuid, Vec::new()),
                Filling::Uuid(Uuids::Timely) => call(Drawn::TimelyUuid, Vec::new()),
                Filling::Next(sequence) => self.next(sequence)?,
                // The planner is told of it otherwise.
                Filling::Computed(_) => return None,
                Filling::Number(_) => self.next(self.0.sequence_of(rows, property)?)?,
            };
            Some((self.0.property_name(property)?.to_string(), value))
        });
        defaults.collect()
    }

    /// The call that draws the next number of `sequence`.
    fn next(&self, sequence: Sequence) -> Option<Expr> {
        let name = Value::Text(quoted(self.0.sequence_called(sequence)?.as_str()));
        let names = ExprKind::ListLiteral(vec![Expr::new(ExprKind::Literal(name))]);
        Some(call(Drawn::Next, vec![Expr::new(names)]))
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

    /// Whether `wanted`, if anything, is true of all rows of the table of `rows` for
    /// which `stated` is.
    fn is_among(&self, rows: Rows, stated: Option<&Expr>, wanted: Option<&Expr>) -> bool {
        let Some(wanted) = wanted else {
            return true;
        };
        let table = self.0.table(rows);
        let columns = table.into_iter().flat_map(Table::columns);
        let reads = columns.filter_map(|column| {
            let property = column.property();
            Some((self.0.property_name(property)?.clone(), property))
        });
        let reads: Vec<_> = reads.collect();
        let read = |expr: &Expr| {
            let clause = Clause::new(Spelled::new(expr)?, String::new(), reads.clone());
            clause_of(&clause).ok().map(|(says, _)| says)
        };
        let both = stated.and_then(read).zip(read(wanted));
        both.is_some_and(|(known, sought)| is_implied(&[known], &sought))
    }

    /// The names of what an index is `by`.
    fn names(&self, by: &By) -> Option<Vec<String>> {
        let name = |property| Some(self.0.property_name(property)?.to_string());
        by.properties().map(name).collect()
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

    fn node_property_defaults(&self, labels: &[String]) -> Vec<(String, Expr)> {
        let rows = labels.iter().filter_map(|label| self.nodes(label));
        rows.flat_map(|rows| self.defaults(rows)).collect()
    }

    fn node_steady_defaults(&self, labels: &[String]) -> Vec<(String, Expr)> {
        let rows = labels.iter().filter_map(|label| self.nodes(label));
        let tables = rows.filter_map(|rows| self.0.table(rows));
        let steady = tables.flat_map(Table::columns).filter_map(|column| {
            let Filling::Written(value, _) = column.filling()? else {
                return None;
            };
            let name = self.0.property_name(column.property())?;
            Some((name.to_string(), value.clone()))
        });
        steady.collect()
    }

    fn node_unfilled_properties(&self, label: &str) -> Vec<String> {
        let table = self.nodes(label).and_then(|rows| self.0.table(rows));
        let columns = table.into_iter().flat_map(Table::columns);
        let unfilled = columns
            .filter(|column| column.filling().is_none())
            .filter_map(|column| self.0.property_name(column.property()));
        unfilled.map(ToString::to_string).collect()
    }

    fn node_reacts_to_insert(&self, label: &str) -> bool {
        let table = self.nodes(label).and_then(|rows| self.0.table(rows));
        let mut triggers = table.into_iter().flat_map(Table::triggers);
        triggers.any(|trigger| {
            trigger.timing() == Timing::Before
                && trigger.events().any(|event| event == TriggerEvent::Insert)
        })
    }

    fn edge_property_defaults(&self, label: &str) -> Vec<(String, Expr)> {
        let table = self.edges(label);
        table.map_or_else(Vec::new, |(rows, _)| self.defaults(rows))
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
        unique.filter_map(|by| self.names(&by)).collect()
    }

    /// Only of a table of which each row was looked at.
    fn node_whole_keys(&self, label: &str) -> Vec<Vec<String>> {
        let nodes = self.nodes(label);
        let table = nodes.and_then(|rows| Some((rows, self.0.table(rows)?)));
        let Some((rows, table)) = table.filter(|(_, table)| table.is_settled()) else {
            return Vec::new();
        };
        let whole = self.0.unique(rows.carriers());
        let whole = whole.filter(|by| table.needs(by));
        whole.filter_map(|by| self.names(&by)).collect()
    }

    fn node_property_formulas(&self, label: &str) -> Vec<(String, Expr)> {
        let table = self.nodes(label).and_then(|rows| self.0.table(rows));
        let columns = table.into_iter().flat_map(Table::columns);
        let computed = columns.filter_map(|column| {
            let name = self.0.property_name(column.property())?;
            Some((name.to_string(), said(column.computed()?)))
        });
        computed.collect()
    }

    fn node_arbiters(&self, label: &str) -> Vec<Arbiter> {
        let Some(rows) = self.nodes(label) else {
            return Vec::new();
        };
        let arbiters = self.0.arbiters(rows.carriers());
        let arbiter = |index: &Index| {
            let parts = index.by().parts().map(|part| match part {
                Part::Property(property) => {
                    let name = self.0.property_name(*property)?;
                    Some(Expr::new(ExprKind::Variable(name.to_string())))
                }
                Part::Computed(clause) => Some(said(clause)),
            });
            Some(Arbiter {
                name: index.name().to_string(),
                parts: parts.collect::<Option<_>>()?,
                among: index.among(said),
            })
        };
        arbiters.filter_map(arbiter).collect()
    }

    fn node_arbiter(&self, label: &str, parts: &[Expr], among: Option<&Expr>) -> Option<Arbiter> {
        let rows = self.nodes(label)?;
        self.node_arbiters(label).into_iter().find(|arbiter| {
            arbiter.parts.iter().all(|part| parts.contains(part))
                && parts.iter().all(|part| arbiter.parts.contains(part))
                && self.is_among(rows, among, arbiter.among.as_ref())
        })
    }

    fn node_constraint(&self, label: &str, name: &str) -> Option<Vec<String>> {
        let table = self.0.table(self.nodes(label)?)?;
        // A key is called as its index is, which is in the schema of the table.
        let whole = self.0.beside(&Name::new(label).ok()?, name).ok()?;
        self.names(table.key(&whole)?.by())
    }
}

/// What `clause` says of a row, in which each column is a variable of its name now.
fn said(clause: &Clause) -> Expr {
    let (says, _) = clause.over(|_| ());
    says.clone()
}

/// `name`, as `nextval` reads the name of a sequence.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The call that draws a value of `drawn` for a row.
fn call(drawn: Drawn, args: Vec<Expr>) -> Expr {
    Expr::new(ExprKind::FunctionCall {
        name: ObjectName::simple(drawn.name()),
        args,
        distinct: false,
    })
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
    use crate::catalog::table::alteration::tests::done;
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
