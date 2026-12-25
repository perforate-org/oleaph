//! The names of the system's tables, and who knows what is in them.
//!
//! `PostgreSQL` tells of itself in tables, `pg_catalog` and
//! `information_schema`, which its tools read to learn what tables there are.
//! No graph has any of it. Whoever can tell ([`Lore`]) makes the rows of those
//! that a query reads, and they are vertices to it like any others.

use std::collections::BTreeMap;
use std::fmt::{self, Debug};
use std::sync::LazyLock;

use lara_graph::NodeLabel;
use leaph_gql::Value;
use leaph_gql::postgres::CatalogFunction;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_sql::catalog::{SystemTable, tables};
use oleaph_data::PropertyId;

use super::index::entry::Stretch;
use super::index::{Phase, Sharing};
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
    #[error("{0} \"{1}\" does not exist")]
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
    /// Something that is set for a connection.
    Setting,
}

impl fmt::Display for Missed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Relation => "relation",
            Self::Type => "type",
            Self::Schema => "schema",
            Self::Function => "function",
            Self::Setting => "configuration parameter",
        })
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
    catalog: Catalog,
    /// Each table by the label of its rows.
    tables: BTreeMap<NodeLabel, &'static SystemTable>,
    /// The table whose index has its entries from each key on.
    shelves: BTreeMap<Vec<u8>, NodeLabel>,
}

/// The one there is.
static SYSTEM: LazyLock<System> = LazyLock::new(System::new);

impl System {
    /// The one there is.
    pub(crate) fn get() -> &'static Self {
        &SYSTEM
    }

    fn new() -> Self {
        let mut names = Vec::new();
        for table in tables() {
            names.extend(Name::new(&table.label()).map(Named::NodeLabel));
            let columns = table.columns().iter();
            names.extend(columns.filter_map(|(name, _)| Name::new(name).ok().map(Named::Property)));
        }
        let catalog = Catalog::default().learn(&names).unwrap_or_default();
        let labeled = tables().iter().filter_map(|table| {
            let label = Name::new(&table.label()).ok()?;
            Some((catalog.node_label(&label)?, table))
        });
        let tables: BTreeMap<_, _> = labeled.collect();
        let mut system = Self {
            catalog,
            tables,
            shelves: BTreeMap::new(),
        };
        let sought: Vec<_> = system.sought().collect();
        for (label, property, name) in sought {
            // One that is not there is looked for among all rows.
            let _shelf = system.index(label, property, &name);
        }
        system
    }

    /// What is to have an index, and what that is called.
    fn sought(&self) -> impl Iterator<Item = (NodeLabel, PropertyId, Name)> {
        self.tables.iter().flat_map(|(label, table)| {
            let columns = table.columns().iter().map(|(name, _)| *name);
            let columns = columns.filter(|name| SOUGHT.contains(name));
            columns.filter_map(|column| {
                let index = Name::new(&format!("{}.{column}", table.label())).ok()?;
                Some((*label, self.property(column)?, index))
            })
        })
    }

    /// Has the rows of `label` found by `property`.
    fn index(&mut self, label: NodeLabel, property: PropertyId, name: &Name) -> Option<()> {
        let indexed = self.catalog.index(name, (label, property), Sharing::Many);
        let (catalog, id) = indexed.ok()?;
        let catalog = catalog.advance(id, Phase::Ready).ok()?;
        for (_, stretch) in catalog.stretches(id) {
            let _none = self.shelves.insert(stretch.start, label);
        }
        self.catalog = catalog;
        Some(())
    }

    /// The names.
    pub(crate) const fn catalog(&self) -> &Catalog {
        &self.catalog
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

    /// What the column `name` is kept under.
    pub(crate) fn property(&self, name: &str) -> Option<PropertyId> {
        self.catalog.property(&Name::new(name).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use leaph_sql::catalog::tables;

    use super::{SOUGHT, System};

    #[test]
    fn every_table_and_column_has_a_number() {
        let system = System::get();
        assert_eq!(system.labels().count(), tables().len());
        for label in system.labels() {
            let table = system.table(label).unwrap();
            let mut columns = table.columns().iter();
            assert!(
                columns.all(|(name, _)| system.property(name).is_some()),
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
