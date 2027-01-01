//! The names of the system's tables, and who knows what is in them.
//!
//! `PostgreSQL` tells of itself in tables, `pg_catalog` and
//! `information_schema`, which its tools read to learn what tables there are.
//! No graph has any of it. Whoever can tell ([`Lore`]) makes the rows of those
//! that a query reads, and they are vertices to it like any others.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::LazyLock;

use lara_graph::NodeLabel;
use leaph_gql::Value;
use leaph_gql::postgres::CatalogFunction;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_sql::catalog::{SystemTable, tables};
use oleaph_data::PropertyId;

use super::index::entry::Stretch;
use super::index::{Carriers, Phase, Sharing};
use super::name::Name;
use super::{Catalog, Named};

/// The columns by which queries join the tables with one another or look for
/// one object.
const SOUGHT: [&str; 21] = [
    "oid",
    "relname",
    "relnamespace",
    "nspname",
    "attrelid",
    "attnum",
    "adrelid",
    "conrelid",
    "confrelid",
    "conindid",
    "indrelid",
    "indexrelid",
    "typname",
    "typrelid",
    "seqrelid",
    "datname",
    "rolname",
    "name",
    "table_name",
    "constraint_name",
    "tablename",
];

/// Who knows what the tables of the system have in them.
pub trait Lore: Debug + Send + Sync {
    /// The rows of `table`.
    fn rows(&self, table: &SystemTable) -> Sheet;

    /// What `function` is for `arguments`.
    ///
    /// # Errors
    ///
    /// [`Untold`].
    fn tell(&self, function: CatalogFunction, arguments: &[Value]) -> Result<Value, Untold>;
}

/// Why nothing is told.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Untold {
    /// The function does not take such arguments.
    #[error("{0}")]
    Value(ExprEvaluationError),
    /// There is no such thing of the name.
    #[error("{}", .0.told(.1))]
    Missing(Missed, String),
    /// Only a query in SQL has the system to ask.
    #[error("only SQL can ask the system for this")]
    Elsewhere,
}

/// What there may be none of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "each is told by a code of its own")]
pub enum Missed {
    /// A table, an index or a sequence.
    Relation,
    /// A type.
    Type,
    /// A schema.
    Schema,
    /// A function.
    Function,
    /// One function, as several have the name.
    Among,
    /// What begins the types of what a function takes.
    Opening,
    /// What ends them.
    Closing,
    /// Something that is set for a connection.
    Setting,
}

impl Missed {
    /// That there is none called `name`.
    fn told(self, name: &str) -> String {
        let what = match self {
            Self::Relation => "relation",
            Self::Type => "type",
            Self::Schema => "schema",
            Self::Function => "function",
            Self::Among => return format!("more than one function named \"{name}\""),
            Self::Opening => return "expected a left parenthesis".to_owned(),
            Self::Closing => return "expected a right parenthesis".to_owned(),
            Self::Setting => return format!("unrecognized configuration parameter \"{name}\""),
        };
        format!("{what} \"{name}\" does not exist")
    }
}

impl From<ExprEvaluationError> for Untold {
    fn from(error: ExprEvaluationError) -> Self {
        Self::Value(error)
    }
}

/// Rows of a table of the system: what each has in some of its columns. In the
/// others it has NULL.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sheet(Vec<Vec<(&'static str, Value)>>);

impl Sheet {
    /// The rows, each by the columns that it has something in.
    pub fn rows(&self) -> impl Iterator<Item = &[(&'static str, Value)]> {
        self.0.iter().map(Vec::as_slice)
    }

    /// The rows as a value: a list of records.
    pub(crate) fn into_value(self) -> Value {
        let record = |row: Vec<(&'static str, Value)>| {
            let fields = row.into_iter();
            Value::Record(
                fields
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            )
        };
        Value::List(self.0.into_iter().map(record).collect())
    }
}

impl<R: IntoIterator<Item = (&'static str, Value)>> FromIterator<R> for Sheet {
    fn from_iter<S: IntoIterator<Item = R>>(iter: S) -> Self {
        let rows = iter.into_iter();
        Self(rows.map(|row| row.into_iter().collect()).collect())
    }
}

/// How a query finds the tables of the system.
#[derive(Debug)]
pub(crate) struct System {
    /// Each table by the label of its rows.
    tables: BTreeMap<NodeLabel, &'static SystemTable>,
    /// The table whose index has its entries from each key on.
    shelves: BTreeMap<Vec<u8>, NodeLabel>,
}

/// The names of the tables and of their columns, and the indexes.
static NAMES: LazyLock<Catalog> = LazyLock::new(named);

/// The one there is.
static SYSTEM: LazyLock<System> = LazyLock::new(System::new);

/// The names by which a query of the system goes.
pub(crate) fn names() -> &'static Catalog {
    &NAMES
}

/// The tables, each by the label that `catalog` has for its rows.
fn labeled(catalog: &Catalog) -> impl Iterator<Item = (NodeLabel, &'static SystemTable)> {
    tables().iter().filter_map(|table| {
        let label = Name::new(&table.label()).ok()?;
        Some((catalog.node_label(&label)?, table))
    })
}

fn named() -> Catalog {
    let mut names = Vec::new();
    for table in tables() {
        names.extend(Name::new(&table.label()).map(Named::NodeLabel));
        let columns = table.columns().iter();
        names.extend(columns.filter_map(|(name, _)| Name::new(name).ok().map(Named::Property)));
    }
    let mut catalog = Catalog::default().learn(&names).unwrap_or_default();
    let labeled: Vec<_> = labeled(&catalog).collect();
    for (label, table) in labeled {
        let columns = table.columns().iter().map(|(name, _)| *name);
        for column in columns.filter(|name| SOUGHT.contains(name)) {
            // One that has none is looked for among all rows.
            if let Some(indexed) = indexed(&catalog, (label, table), column) {
                catalog = indexed;
            }
        }
    }
    catalog
}

/// `catalog`, where an index finds the rows of a table by `column`.
fn indexed(
    catalog: &Catalog,
    (label, table): (NodeLabel, &SystemTable),
    column: &str,
) -> Option<Catalog> {
    let name = Name::new(&format!("{}.{column}", table.label())).ok()?;
    let property = catalog.property(&Name::new(column).ok()?)?;
    let made = catalog.index(&name, (label, property), Sharing::Many);
    let (after, id) = made.ok()?;
    after.advance(id, Phase::Ready).ok()
}

impl System {
    /// The one there is.
    pub(crate) fn get() -> &'static Self {
        &SYSTEM
    }

    fn new() -> Self {
        let names = names();
        let mut shelves = BTreeMap::new();
        for (id, index) in names.each_index() {
            let Carriers::Nodes(label) = index.carriers() else {
                continue;
            };
            for (_, stretch) in names.stretches(id, &[]) {
                let _none = shelves.insert(stretch.start, label);
            }
        }
        Self {
            tables: labeled(names).collect(),
            shelves,
        }
    }

    /// The table whose rows carry `label`.
    pub(crate) fn table(&self, label: NodeLabel) -> Option<&'static SystemTable> {
        self.tables.get(&label).copied()
    }

    /// The labels of the rows of the tables.
    pub(crate) fn labels(&self) -> impl Iterator<Item = NodeLabel> {
        self.tables.keys().copied()
    }

    /// The label whose index has the entries in `stretch`.
    pub(crate) fn indexed_in(&self, stretch: &Stretch) -> Option<NodeLabel> {
        let mut before = self.shelves.range(..=stretch.start.clone());
        before.next_back().map(|(_, label)| *label)
    }
}

/// What the column `name` is kept under.
pub(crate) fn property(name: &str) -> Option<PropertyId> {
    names().property(&Name::new(name).ok()?)
}

#[cfg(test)]
mod tests {
    use leaph_sql::catalog::tables;

    use super::{SOUGHT, System, property};

    #[test]
    fn every_table_and_column_has_a_number() {
        let system = System::get();
        assert_eq!(system.labels().count(), tables().len());
        for label in system.labels() {
            let table = system.table(label).unwrap();
            let mut columns = table.columns().iter();
            assert!(
                columns.all(|(name, _)| property(name).is_some()),
                "{table:?}"
            );
        }
    }

    #[test]
    fn what_queries_join_by_has_an_index() {
        let system = System::get();
        let of = |column: &str| {
            let has =
                |table: &&leaph_sql::catalog::SystemTable| table.column_type(column).is_some();
            tables().iter().filter(has).count()
        };
        let wanted: usize = SOUGHT.into_iter().map(of).sum();
        assert_eq!(system.shelves.len(), wanted);
        assert!(SOUGHT.into_iter().all(|column| of(column) > 0));
    }
}
