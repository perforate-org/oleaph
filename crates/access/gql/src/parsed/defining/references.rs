//! How the rows of a table are declared to name rows of tables.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql_eval::store::store;
use leaph_sql::schema::{Action as Acted, Checked as When, Constraint, Reference as Written, Rule};

use super::column::has_documents;
use super::conditions::binds;
use super::free;
use super::keys::column;
use super::{Unmade, name, plain, refused};
use crate::catalog::Catalog;
use crate::catalog::index::by::{By, Sorted};
use crate::catalog::name::Name;
use crate::catalog::table::constraint::condition::Condition;
use crate::catalog::table::constraint::key::{Key, Rank};
use crate::catalog::table::constraint::reference::{Action, Actions, Checked, Reference};
use crate::catalog::table::preset::Filling;
use crate::catalog::table::{Column, Rows, Table, Undeclared};
use crate::plan::lower;

/// Someone who declares how the rows of a table name others.
pub(super) struct Referring<'c> {
    catalog: &'c Catalog,
    rows: Rows,
    /// The columns that the table has or is to have.
    columns: &'c [Column],
    /// The keys that it is to have as well.
    keys: &'c [Key],
    /// The names that are taken.
    taken: Vec<Name>,
}

impl<'c> Referring<'c> {
    /// One of the table of `rows`, which is to have `columns`, and `keys` as
    /// well as what `held` has.
    pub(super) fn new(
        catalog: &'c Catalog,
        rows: Rows,
        (columns, keys): (&'c [Column], &'c [Key]),
        held: Option<&Table>,
    ) -> Self {
        let there = held.into_iter().flat_map(Table::keys);
        let names = there.chain(keys).map(Key::name);
        let others = held.into_iter().flat_map(Table::references);
        let names = names.chain(others.map(Reference::name));
        let conditions = held.into_iter().flat_map(Table::conditions);
        let names = names.chain(conditions.map(Condition::name));
        let names = names.map(|name| plain(name, catalog));
        Self {
            catalog,
            rows,
            columns,
            keys,
            taken: names.collect(),
        }
    }

    /// What `constraints` declare, but for keys.
    pub(super) fn all(mut self, constraints: &[Constraint]) -> Result<Vec<Reference>, Unmade> {
        let mut references = Vec::new();
        for constraint in constraints {
            if let Rule::References(written) = constraint.rule() {
                let reference = self.one(constraint, written)?;
                self.taken.push(reference.name().clone());
                references.push(reference);
            }
        }
        Ok(references)
    }

    /// What `constraint` declares, which says `written`.
    fn one(&self, constraint: &Constraint, written: &Written) -> Result<Reference, Unmade> {
        if matches!(self.rows, Rows::Edges(_)) {
            return Err(refused("a foreign key of edges, which name their ends").into());
        }
        let table = name(written.table())?;
        let to = self.catalog.node_label(&table);
        let Some(to) = to.filter(|to| self.is_there(Rows::Nodes(*to))) else {
            let edges = self.catalog.edge_label(&table).map(Rows::Edges);
            if edges.is_some_and(|edges| self.is_there(edges)) {
                return Err(refused("a foreign key to edges").into());
            }
            return Err(Undeclared::Missing(table).into());
        };
        let by = self.by(self.columns, written.columns())?;
        let there = self.catalog.table(Rows::Nodes(to));
        let is_own = Rows::Nodes(to) == self.rows;
        let columns = if is_own { self.columns } else { &[] };
        let targets = columns
            .iter()
            .chain(there.into_iter().flat_map(Table::columns));
        let targets: Vec<_> = targets.cloned().collect();
        let keys = if is_own { self.keys } else { &[] };
        let mut keys = keys.iter().chain(there.into_iter().flat_map(Table::keys));
        let key = if written.keys().is_empty() {
            let primary = keys.find(|key| key.rank() == Rank::Primary);
            let primary = primary.map(|key| key.by().clone());
            primary.ok_or_else(|| refused("a foreign key to a table without a primary key"))?
        } else {
            self.by(&targets, written.keys())?
        };
        if by.sorted().len() != key.sorted().len() {
            return Err(refused("a foreign key of more or fewer columns than the key").into());
        }
        let actions = Actions {
            on_delete: action(written.on_delete())?,
            on_update: action(written.on_update())?,
        };
        for (from, onto) in by.properties().zip(key.properties()) {
            let from = self.columns.iter().find(|column| column.property() == from);
            let onto = targets.iter().find(|column| column.property() == onto);
            let Some((from, onto)) = from.zip(onto) else {
                continue;
            };
            if !are_alike(from.kind(), onto.kind()) {
                return Err(refused("a foreign key to a column of another type").into());
            }
            let writes = |action| matches!(action, Action::Null | Action::Default);
            let is_written = writes(actions.on_delete)
                || writes(actions.on_update)
                || actions.on_update == Action::Cascade;
            if from.computed().is_some() && is_written {
                return Err(refused("a foreign key that writes a column that is computed").into());
            }
            if [actions.on_delete, actions.on_update].contains(&Action::Default) {
                self.is_known(from)?;
            }
        }
        let called = if let Some(called) = constraint.name() {
            name(called)?
        } else {
            let own = plain(&self.catalog.called(self.rows), self.catalog);
            let parts = [own.as_str(), &written.columns().join("_"), "fkey"];
            free(&parts, |name| self.taken.contains(name))?
        };
        if self.taken.contains(&called) {
            return Err(Undeclared::KeyExists(called).into());
        }
        let checked = match constraint.checked() {
            When::Each => Checked::Each,
            When::EachUnlessDeferred => Checked::EachUnlessDeferred,
            When::Commit => Checked::Commit,
            _ => return Err(refused("this time to check a foreign key").into()),
        };
        let rest = (actions, checked, binds(constraint)?);
        Ok(Reference::new(called, by, (to, key), rest))
    }

    /// Whether `rows` are of a table, or are to be.
    fn is_there(&self, rows: Rows) -> bool {
        rows == self.rows || self.catalog.table(rows).is_some()
    }

    /// Those of `columns` that have `names`.
    fn by(&self, columns: &[Column], names: &[String]) -> Result<By, Unmade> {
        let mut sorted = Vec::new();
        for named in names {
            let called = name(named)?;
            let Some(column) = column(columns, &called, self.catalog) else {
                return Err(Undeclared::NoColumn(called).into());
            };
            if has_documents(column.kind()) {
                return Err(refused("a foreign key of this type").into());
            }
            sorted.push(Sorted::from(column.property()));
        }
        By::new(sorted).map_err(|error| refused(&error.to_string()).into())
    }

    /// Nothing, if a row can have the default of `column` that it did not have
    /// from the beginning.
    fn is_known(&self, column: &Column) -> Result<(), Unmade> {
        let is_known = match column.filling() {
            None => true,
            Some(Filling::Written(preset, _)) => {
                lower::preset(preset, self.catalog, &BTreeMap::new()).is_ok()
            }
            Some(
                Filling::Number(_) | Filling::Next(_) | Filling::Uuid(_) | Filling::Computed(_),
            ) => false,
        };
        if is_known {
            Ok(())
        } else {
            Err(refused("a foreign key that sets a default that is another each time").into())
        }
    }
}

fn action(acted: Acted) -> Result<Action, Unmade> {
    match acted {
        Acted::Refuse => Ok(Action::Refuse),
        Acted::Restrict => Ok(Action::Restrict),
        Acted::Cascade => Ok(Action::Cascade),
        Acted::Null => Ok(Action::Null),
        Acted::Default => Ok(Action::Default),
        _ => Err(refused("this action of a foreign key").into()),
    }
}

/// Whether a value of `one` type can be the same as one of `other`.
fn are_alike(one: &ValueType, other: &ValueType) -> bool {
    let some = [Value::Int64(0), Value::Text("a".to_owned())];
    let are_both = |value: Value| {
        let kinds = [one, other];
        kinds.iter().all(|kind| store(value.clone(), kind).is_ok())
    };
    bare(one) == bare(other) || some.into_iter().any(are_both)
}

/// `kind`, whether or not a value has to be there.
fn bare(kind: &ValueType) -> &ValueType {
    if let ValueType::NotNull(inner) = kind {
        bare(inner)
    } else {
        kind
    }
}
