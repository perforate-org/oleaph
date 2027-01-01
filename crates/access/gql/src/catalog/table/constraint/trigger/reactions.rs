//! What the triggers of a catalog come to, as one expression each.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use leaph_gql::ast::Expr;
use leaph_sql::SqlError;
use leaph_sql::schema::{Firing, Reaction as Says, TriggerEvent, Version};
use oleaph_data::PropertyId;

use super::Trigger;
use crate::catalog::Catalog;
use crate::catalog::name::{Name, Schemas};
use crate::catalog::numbers::Numbers;
use crate::catalog::table::view::Virtuals;
use crate::catalog::table::{Column, Rows, Table, Tables};

/// Why a trigger does nothing that could be told: its function, or the table, is not any
/// more what it was declared for.
#[derive(Debug, Clone)]
pub struct Misfired {
    trigger: Name,
    why: Arc<SqlError>,
}

impl PartialEq for Misfired {
    fn eq(&self, other: &Self) -> bool {
        self.trigger == other.trigger && self.why.to_string() == other.why.to_string()
    }
}

impl Misfired {
    /// What the trigger is called.
    #[must_use]
    pub const fn trigger(&self) -> &Name {
        &self.trigger
    }

    /// What is wrong with what it is to do. It is said of no place in the statement that
    /// wrote the row.
    #[must_use]
    pub fn why(&self) -> &SqlError {
        &self.why
    }
}

/// What a trigger does to a row on one event.
#[derive(Debug, Clone)]
pub(crate) struct Reaction {
    event: TriggerEvent,
    /// The columns of which an update is to say something, or any if these are none.
    of: Vec<PropertyId>,
    does: Result<Arc<Does>, Misfired>,
}

/// One expression, and the columns that it is of.
#[derive(Debug)]
pub(crate) struct Does {
    /// Null, where nothing is to be done to the row, or a record of what it is to have in the
    /// columns that are another by that.
    value: Expr,
    /// The variable that each column is there which it reads, of what the row was or is to be.
    reads: Vec<(String, Version, PropertyId)>,
    /// The columns by what the record calls them.
    columns: BTreeMap<String, PropertyId>,
}

impl Does {
    /// The expression.
    pub(crate) const fn value(&self) -> &Expr {
        &self.value
    }

    /// The variable that each column is there which it reads, of what the row was or is to be.
    pub(crate) fn reads(&self) -> &[(String, Version, PropertyId)] {
        &self.reads
    }

    /// The column that the record calls `name`.
    pub(crate) fn column(&self, name: &str) -> Option<PropertyId> {
        self.columns.get(name).copied()
    }
}

impl Reaction {
    /// What `firing` is of a row of `table`, whose columns `named` says the names of.
    pub(crate) fn new(
        firing: &Firing,
        table: &Table,
        named: impl Fn(PropertyId) -> String,
    ) -> Self {
        let columns = table.columns().iter().map(Column::property);
        let columns: BTreeMap<_, _> = columns.map(|column| (named(column), column)).collect();
        let column = |name: &String| columns.get(name).copied();
        let reads = firing.does().reads().iter().filter_map(|(version, name)| {
            Some((Says::variable(*version, name), *version, column(name)?))
        });
        Self {
            event: firing.event(),
            of: firing.columns().iter().filter_map(column).collect(),
            does: Ok(Arc::new(Does {
                value: firing.does().value().clone(),
                reads: reads.collect(),
                columns,
            })),
        }
    }

    /// What `trigger` does on `event`, which is nothing for `why`.
    pub(crate) fn lost(trigger: &Trigger, event: TriggerEvent, why: Arc<SqlError>) -> Self {
        let named = trigger.name().clone();
        Self {
            event,
            of: trigger.of().to_vec(),
            does: Err(Misfired {
                trigger: named,
                why,
            }),
        }
    }

    /// Whether it is for a row that `event` is done to, which says something of the columns
    /// `written`.
    pub(crate) fn is_for(&self, event: TriggerEvent, written: impl Fn(PropertyId) -> bool) -> bool {
        let is_of = || self.of.is_empty() || self.of.iter().any(|column| written(*column));
        self.event == event && (event != TriggerEvent::Update || is_of())
    }

    /// Whether it reads a column that is none of those that `shows` says are seen.
    fn reads_hidden(&self, shows: impl Fn(PropertyId) -> bool) -> bool {
        let does = self.does.iter().flat_map(|does| does.reads.iter());
        let mut reads = does.map(|(.., column)| column).chain(&self.of);
        reads.any(|column| !shows(*column))
    }

    /// It, where it sets none of the columns of which `is_hidden` says so.
    fn without(&self, is_hidden: impl Fn(PropertyId) -> bool) -> Self {
        let does = self.does.as_ref().map(|does| {
            let mut columns = does.columns.clone();
            columns.retain(|_, column| !is_hidden(*column));
            Arc::new(Does {
                value: does.value.clone(),
                reads: does.reads.clone(),
                columns,
            })
        });
        Self {
            event: self.event,
            of: self.of.clone(),
            does: does.map_err(Clone::clone),
        }
    }

    /// What it does.
    ///
    /// # Errors
    ///
    /// [`Misfired`].
    pub(crate) fn does(&self) -> Result<&Arc<Does>, &Misfired> {
        self.does.as_ref()
    }
}

/// What all the triggers of a catalog do, in the order in which they see a row, by the rows that
/// they are for.
#[derive(Debug, Clone, Default)]
pub(crate) struct Reactions(BTreeMap<Rows, Vec<Reaction>>);

impl Reactions {
    /// What `of` says that each table of `catalog` does which has a trigger.
    fn of(catalog: &Catalog, of: impl Fn(Rows, &Table) -> Vec<Reaction>) -> Self {
        let tables = catalog.each_table();
        let triggered = tables.filter(|(_, table)| !table.triggers().is_empty());
        Self(
            triggered
                .map(|(rows, table)| (rows, of(rows, table)))
                .collect(),
        )
    }

    /// Whether there are none.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Those of someone who sees of a table what `shows` says: one that reads what is hidden is
    /// not theirs, and nobody tells them of a hidden column that it sets.
    pub(crate) fn seen(&self, shows: impl Fn(Rows, PropertyId) -> bool) -> Self {
        let seen = self.iter().map(|(rows, all)| {
            let shown = all
                .iter()
                .filter(|one| !one.reads_hidden(|of| shows(rows, of)));
            let shown = shown.map(|one| one.without(|of| !shows(rows, of)));
            (rows, shown.collect())
        });
        Self(seen.collect())
    }

    /// Whether one of the table of `rows` reads a column that is none of those that `shows`
    /// says are seen.
    pub(crate) fn read_hidden(&self, rows: Rows, shows: impl Fn(PropertyId) -> bool) -> bool {
        let mut all = self.0.get(&rows).into_iter().flatten();
        all.any(|one| one.reads_hidden(&shows))
    }

    /// Those for each rows.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (Rows, &[Reaction])> {
        self.0.iter().map(|(rows, all)| (*rows, all.as_slice()))
    }
}

/// What of a catalog the reactions of it are made of. Whoever has the same has the same of them.
#[derive(Debug)]
struct Basis {
    names: [Arc<Numbers>; 3],
    tables: Arc<Tables>,
    views: Arc<Virtuals>,
    schemas: Arc<Schemas>,
}

impl Basis {
    /// That of `catalog`.
    fn of(catalog: &Catalog) -> Self {
        let names = [
            &catalog.node_labels,
            &catalog.edge_labels,
            &catalog.properties,
        ];
        Self {
            names: names.map(Arc::clone),
            tables: Arc::clone(&catalog.tables),
            views: Arc::clone(&catalog.views),
            schemas: Arc::clone(&catalog.schemas),
        }
    }

    /// Whether `other` shares all of it: what is told apart may still be the same.
    fn is(&self, other: &Self) -> bool {
        let mut names = self.names.iter().zip(&other.names);
        names.all(|(one, other)| Arc::ptr_eq(one, other))
            && Arc::ptr_eq(&self.tables, &other.tables)
            && Arc::ptr_eq(&self.views, &other.views)
            && Arc::ptr_eq(&self.schemas, &other.schemas)
    }
}

/// What was made last of the triggers of a catalog, which all that come of it share.
#[derive(Debug, Clone, Default)]
pub(in crate::catalog) struct Made(Arc<Mutex<Option<(Basis, Arc<Reactions>)>>>);

impl PartialEq for Made {
    /// It says nothing that the catalog does not.
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Made {}

/// What the triggers of `catalog` do, as `of` says of each table that has one, unless that was
/// asked before.
pub(crate) fn reactions(
    catalog: &Catalog,
    of: impl Fn(Rows, &Table) -> Vec<Reaction>,
) -> Arc<Reactions> {
    let mut tables = catalog.each_table();
    if tables.all(|(_, table)| table.triggers().is_empty()) {
        return Arc::default();
    }
    let basis = Basis::of(catalog);
    let mut made = catalog
        .made
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some((_, there)) = made.as_ref().filter(|(of, _)| of.is(&basis)) {
        return Arc::clone(there);
    }
    let reactions = Arc::new(Reactions::of(catalog, of));
    let _before = made.replace((basis, Arc::clone(&reactions)));
    reactions
}
