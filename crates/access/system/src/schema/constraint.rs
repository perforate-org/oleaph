//! What the rows of a table keep to.

use oleaph_gql::{Orphan, Value};

use super::column::Column;
use crate::cell::{Cell as _, NO, YES};
use crate::object::Oid;
use crate::said::quoted;

/// A constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Constraint {
    id: Oid,
    name: String,
    /// The table, by its name too.
    of: (Oid, String),
    column: Column,
    /// The index that sees to it, of the other table where it refers to one.
    index: Oid,
    rule: Rule,
}

/// What a constraint says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rule {
    /// The column tells rows apart.
    Primary,
    /// No two rows have the same in the column.
    Unique,
    /// The column has the key of a row of another table.
    Refers {
        /// That table, by its name too.
        to: (Oid, String),
        /// The key.
        key: Column,
        /// The name of the constraint that has it be one.
        by: String,
        orphan: Orphan,
    },
}

impl Rule {
    /// How `pg_constraint` and `information_schema` call one like it.
    const fn called(&self) -> (char, &'static str) {
        match self {
            Self::Primary => ('p', "PRIMARY KEY"),
            Self::Unique => ('u', "UNIQUE"),
            Self::Refers { .. } => ('f', "FOREIGN KEY"),
        }
    }
}

impl Constraint {
    /// The one known by `id` and called `name`, that says `rule` of `column`
    /// of the table that is `of`.
    pub(crate) fn new(
        (id, name): (Oid, String),
        of: (Oid, String),
        column: Column,
        (index, rule): (Oid, Rule),
    ) -> Self {
        Self {
            id,
            name,
            of,
            column,
            index,
            rule,
        }
    }

    /// What it is known by.
    pub(crate) const fn id(&self) -> Oid {
        self.id
    }

    /// Whether it has rows of `table` be referred to, or refer to others.
    pub(crate) fn ties(&self, table: Oid) -> bool {
        match &self.rule {
            Rule::Refers { to, .. } => to.0 == table || self.of.0 == table,
            Rule::Primary | Rule::Unique => false,
        }
    }

    /// What a statement says that declares it.
    pub(crate) fn definition(&self) -> String {
        let column = quoted(self.column.name());
        match &self.rule {
            Rule::Primary => format!("PRIMARY KEY ({column})"),
            Rule::Unique => format!("UNIQUE ({column})"),
            Rule::Refers {
                to, key, orphan, ..
            } => {
                let goes = match orphan {
                    Orphan::Holds => "",
                    Orphan::Goes => " ON DELETE CASCADE",
                };
                let (table, key) = (quoted(&to.1), quoted(key.name()));
                format!("FOREIGN KEY ({column}) REFERENCES {table}({key}){goes}")
            }
        }
    }

    /// Its row of `pg_constraint`.
    pub(crate) fn row(&self) -> [(&'static str, Value); 20] {
        let (refers, key, on) = match &self.rule {
            Rule::Refers {
                to, key, orphan, ..
            } => {
                let on = match orphan {
                    Orphan::Holds => ('a', 'a', 's'),
                    Orphan::Goes => ('a', 'c', 's'),
                };
                (to.0, Some(vec![key.number()]), on)
            }
            Rule::Primary | Rule::Unique => (Oid::NONE, None, (' ', ' ', ' ')),
        };
        [
            ("oid", self.id.cell()),
            ("conname", self.name.as_str().cell()),
            ("connamespace", super::Home::Public.oid().cell()),
            ("contype", self.rule.called().0.cell()),
            ("condeferrable", false.cell()),
            ("condeferred", false.cell()),
            ("convalidated", true.cell()),
            ("conrelid", self.of.0.cell()),
            ("contypid", Oid::NONE.cell()),
            ("conindid", self.index.cell()),
            ("conparentid", Oid::NONE.cell()),
            ("confrelid", refers.cell()),
            ("confupdtype", on.0.cell()),
            ("confdeltype", on.1.cell()),
            ("confmatchtype", on.2.cell()),
            ("conislocal", true.cell()),
            ("coninhcount", 0_i16.cell()),
            ("connoinherit", true.cell()),
            ("conkey", vec![self.column.number()].cell()),
            ("confkey", key.cell()),
        ]
    }

    /// Its name, as `information_schema` says it.
    fn called(&self, database: &str) -> [(&'static str, Value); 3] {
        [
            ("constraint_catalog", database.cell()),
            ("constraint_schema", super::Home::Public.name().cell()),
            ("constraint_name", self.name.as_str().cell()),
        ]
    }

    /// The same, with that of its table.
    fn place(&self, database: &str) -> impl Iterator<Item = (&'static str, Value)> + use<> {
        self.called(database).into_iter().chain([
            ("table_catalog", database.cell()),
            ("table_schema", super::Home::Public.name().cell()),
            ("table_name", self.of.1.as_str().cell()),
        ])
    }

    /// Its row of `information_schema.table_constraints`.
    pub(crate) fn information(
        &self,
        database: &str,
    ) -> impl Iterator<Item = (&'static str, Value)> + use<> {
        let distinct = (self.rule == Rule::Unique).then_some(YES);
        let place = self.place(database);
        place.chain([
            ("constraint_type", self.rule.called().1.cell()),
            ("is_deferrable", NO.cell()),
            ("initially_deferred", NO.cell()),
            ("enforced", YES.cell()),
            ("nulls_distinct", distinct.cell()),
        ])
    }

    /// Its row of `information_schema.key_column_usage`.
    pub(crate) fn key(
        &self,
        database: &str,
    ) -> impl Iterator<Item = (&'static str, Value)> + use<> {
        let refers = matches!(self.rule, Rule::Refers { .. });
        let place = self.place(database);
        place.chain([
            ("column_name", self.column.name().cell()),
            ("ordinal_position", 1_i32.cell()),
            (
                "position_in_unique_constraint",
                refers.then_some(1_i32).cell(),
            ),
        ])
    }

    /// Its row of `information_schema.constraint_column_usage`: the column
    /// that it is about, which is the key where it refers to one.
    pub(crate) fn usage(&self, database: &str) -> [(&'static str, Value); 7] {
        let (table, column) = match &self.rule {
            Rule::Refers { to, key, .. } => (&to.1, key),
            Rule::Primary | Rule::Unique => (&self.of.1, &self.column),
        };
        let [catalog, schema, name] = self.called(database);
        [
            catalog,
            schema,
            name,
            ("table_catalog", database.cell()),
            ("table_schema", super::Home::Public.name().cell()),
            ("table_name", table.as_str().cell()),
            ("column_name", column.name().cell()),
        ]
    }

    /// Its row of `information_schema.referential_constraints`, if it refers
    /// to another table.
    pub(crate) fn reference(&self, database: &str) -> Option<[(&'static str, Value); 9]> {
        let Rule::Refers { by, orphan, .. } = &self.rule else {
            return None;
        };
        let [catalog, schema, name] = self.called(database);
        let goes = match orphan {
            Orphan::Holds => "NO ACTION",
            Orphan::Goes => "CASCADE",
        };
        Some([
            catalog,
            schema,
            name,
            ("unique_constraint_catalog", database.cell()),
            (
                "unique_constraint_schema",
                super::Home::Public.name().cell(),
            ),
            ("unique_constraint_name", by.as_str().cell()),
            ("match_option", "NONE".cell()),
            ("update_rule", "NO ACTION".cell()),
            ("delete_rule", goes.cell()),
        ])
    }
}
