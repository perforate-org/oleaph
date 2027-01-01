//! What a function gives.

use leaph_sql::{Returns, Row, Rows};
use oleaph_gql::{Name, Value};

use super::{listed, spoken, value};
use crate::cell::Cell as _;
use crate::home::Home;
use crate::object::{Oid, Sort};
use crate::schema::column::Column;
use crate::schema::made::{Ground, Source};
use crate::schema::typed::Typed;

/// What a row is of those that a function gives.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Each {
    Value(Column),
    /// These columns, which the function says itself.
    Columns(Vec<Column>),
    /// What a row is of a table, by the type of those.
    Table(Typed),
    /// What a trigger makes of the row that it is for.
    Trigger,
}

/// What a function gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Gives {
    each: Each,
    rows: Rows,
}

impl Gives {
    /// What `returns` says by the catalog of `ground`, of a function that takes so many
    /// values; `None` when its table is not there.
    pub(super) fn new(returns: &Returns, takes: usize, ground: Ground<'_>) -> Option<Self> {
        let each = match returns.row() {
            Row::Value(of) => Each::Value(value(0, "", of, ground)),
            Row::Columns(columns) => {
                let first = i16::try_from(takes).ok()?.checked_add(1)?;
                let columns = (first..).zip(columns);
                let columns = columns.map(|(number, (name, of))| value(number, name, of, ground));
                Each::Columns(columns.collect())
            }
            Row::Table(name) => {
                let name = Name::new(name).ok()?;
                let rows = ground.catalog.rows_called(&name)?;
                let source = Source::of(ground, rows)?;
                let placed = source.placed();
                let spoken = ground.searched.spoken(&placed);
                Each::Table(Typed::new(Oid::of(Sort::Row, rows, 0)?, placed, spoken))
            }
            Row::Trigger => Each::Trigger,
        };
        let rows = returns.rows();
        Some(Self { each, rows })
    }

    /// The columns that the function says.
    pub(super) fn columns(&self) -> &[Column] {
        match &self.each {
            Each::Columns(columns) => columns,
            Each::Value(_) | Each::Table(_) | Each::Trigger => &[],
        }
    }

    /// The same as a statement has it.
    pub(super) fn spoken(&self) -> String {
        let one = match &self.each {
            Each::Columns(columns) => {
                return format!("TABLE({})", listed(columns, |_| String::new()));
            }
            Each::Value(value) => spoken(value),
            Each::Table(typed) => typed.spoken().to_owned(),
            Each::Trigger => "trigger".to_owned(),
        };
        match self.rows {
            Rows::First => one,
            Rows::All => format!("SETOF {one}"),
        }
    }

    /// Whether it may be several rows.
    pub(super) const fn is_set(&self) -> bool {
        matches!(self.rows, Rows::All)
    }

    /// The value that a row is, if it is no more than that.
    fn only(&self) -> Option<&Column> {
        match &self.each {
            Each::Value(value) => Some(value),
            Each::Columns(columns) => match columns.as_slice() {
                [only] => Some(only),
                _ => None,
            },
            Each::Table(_) | Each::Trigger => None,
        }
    }

    /// What the type of a row is known by.
    pub(super) fn type_id(&self) -> Oid {
        match &self.each {
            Each::Table(typed) => typed.oid(),
            Each::Trigger => Oid::TRIGGER,
            Each::Value(_) | Each::Columns(_) => {
                self.only().map_or(Oid::RECORD, |one| one.type_id().0)
            }
        }
    }

    /// The types that are declared and that it goes by.
    pub(super) fn declared(&self) -> impl Iterator<Item = Oid> {
        let (own, table) = match &self.each {
            Each::Value(value) => (Some(value), None),
            Each::Table(typed) => (None, Some(typed.oid())),
            Each::Columns(_) | Each::Trigger => (None, None),
        };
        let own = own.into_iter().chain(self.columns());
        let own = own.filter_map(|value| Some(value.of_declared()?.oid()));
        own.chain(table)
    }

    /// What `information_schema.routines` says of the type of a row, in `database`.
    pub(super) fn information(&self, database: &str) -> Vec<(&'static str, Value)> {
        let told = |spoken: &str, home: &Home, name: &str| {
            vec![
                ("data_type", spoken.cell()),
                ("type_udt_catalog", database.cell()),
                ("type_udt_schema", home.name().cell()),
                ("type_udt_name", name.cell()),
            ]
        };
        if let Each::Table(typed) = &self.each {
            return told("USER-DEFINED", typed.home(), typed.name());
        }
        if self.each == Each::Trigger {
            return told("trigger", &Home::System, "trigger");
        }
        let Some(one) = self.only() else {
            return told("record", &Home::System, "record");
        };
        let says = one.says(database).into_iter();
        let says = says.filter_map(|(what, value)| {
            let what = match what {
                "data_type" => what,
                "udt_catalog" => "type_udt_catalog",
                "udt_schema" => "type_udt_schema",
                "udt_name" => "type_udt_name",
                // Nobody is told how the type is made more precise.
                _ => return None,
            };
            Some((what, value))
        });
        says.collect()
    }
}
