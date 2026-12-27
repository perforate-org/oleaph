//! The indexes of a table.

use oleaph_gql::{Direction, Finds, Index as Made, Nulls, Phase, Sharing, Value};

use super::Method;
use super::class;
use super::column::Column;
use crate::cell::Cell as _;
use crate::object::Oid;
use crate::said::quoted;

/// An index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Index {
    /// The table, by its name in SQL too.
    of: (Oid, String),
    columns: Vec<Along>,
    /// What it keeps besides.
    beside: Vec<Column>,
    role: Role,
    made: Made,
}

/// A column that an index goes by, and how.
pub(crate) type Along = (Column, Direction, Nulls);

/// What an index does for its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// It is of the key.
    Primary,
    /// It is of anything else.
    Other,
}

/// How a statement names a table that is found without its schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Naming {
    /// With it all the same.
    Whole,
    Short,
}

impl Index {
    /// One of `columns` of the table that is `of`, with those `beside`.
    pub(crate) fn new(
        of: (Oid, String),
        (columns, beside): (Vec<Along>, Vec<Column>),
        role: Role,
        made: Made,
    ) -> Self {
        Self {
            of,
            columns,
            beside,
            role,
            made,
        }
    }

    /// The table.
    pub(crate) const fn table(&self) -> Oid {
        self.of.0
    }

    /// How it is kept.
    pub(super) const fn method(&self) -> Method {
        match self.made.finds() {
            Finds::Values(_) => Method::Btree,
            Finds::Words => Method::Words,
        }
    }

    /// The `nth` of the columns that it is of, as a statement has it.
    pub(crate) fn column(&self, nth: usize) -> Option<String> {
        self.each().nth(nth).map(|column| quoted(column.name()))
    }

    /// The columns that it goes by, and those besides.
    fn each(&self) -> impl Iterator<Item = &Column> {
        let along = self.columns.iter().map(|(column, ..)| column);
        along.chain(&self.beside)
    }

    /// The statement that makes it, where it is called `name`.
    pub(crate) fn definition(&self, name: &str, naming: Naming) -> String {
        let unique = match self.made.sharing() {
            Sharing::One => "UNIQUE ",
            Sharing::Many => "",
        };
        let home = match naming {
            Naming::Whole => "public.",
            Naming::Short => "",
        };
        let columns: Vec<_> = self.columns.iter().map(said).collect();
        let beside: Vec<_> = self.beside.iter().map(|one| quoted(one.name())).collect();
        let beside = if beside.is_empty() {
            String::new()
        } else {
            format!(" INCLUDE ({})", beside.join(", "))
        };
        format!(
            "CREATE {unique}INDEX {} ON {home}{} USING {} ({}){beside}",
            quoted(name),
            quoted(&self.of.1),
            self.method().name(),
            columns.join(", ")
        )
    }

    /// Its row of `pg_index`, where it is known by `id`.
    pub(crate) fn row(&self, id: Oid) -> [(&'static str, Value); 19] {
        let count = |all: usize| i16::try_from(all).unwrap_or(i16::MAX).cell();
        let numbers = self.each().map(|column| column.number().cell());
        let each = |of: fn(&Along) -> Value| Value::List(self.columns.iter().map(of).collect());
        [
            ("indexrelid", id.cell()),
            ("indrelid", self.of.0.cell()),
            ("indnatts", count(self.each().count())),
            ("indnkeyatts", count(self.columns.len())),
            ("indisunique", (self.made.sharing() == Sharing::One).cell()),
            ("indnullsnotdistinct", false.cell()),
            ("indisprimary", (self.role == Role::Primary).cell()),
            ("indisexclusion", false.cell()),
            ("indimmediate", true.cell()),
            ("indisclustered", false.cell()),
            ("indisvalid", (self.made.phase() == Phase::Ready).cell()),
            ("indcheckxmin", false.cell()),
            ("indisready", true.cell()),
            ("indislive", true.cell()),
            ("indisreplident", false.cell()),
            ("indkey", Value::List(numbers.collect())),
            ("indcollation", each(|(column, ..)| column.collation().1)),
            (
                "indclass",
                each(|(column, ..)| class::of(column.kind()).cell()),
            ),
            (
                "indoption",
                each(|(_, direction, nulls)| option(*direction, *nulls).cell()),
            ),
        ]
    }
}

/// How a statement says a column that an index goes by: what goes without
/// saying it leaves out.
fn said((column, direction, nulls): &Along) -> String {
    let goes = match (direction, nulls) {
        (Direction::Ascending, Nulls::Last) => "",
        (Direction::Ascending, Nulls::First) => " NULLS FIRST",
        (Direction::Descending, Nulls::First) => " DESC",
        (Direction::Descending, Nulls::Last) => " DESC NULLS LAST",
    };
    format!("{}{goes}", quoted(column.name()))
}

/// The same, as a number of `pg_index.indoption`.
const fn option(direction: Direction, nulls: Nulls) -> i16 {
    match (direction, nulls) {
        (Direction::Ascending, Nulls::Last) => 0,
        (Direction::Descending, Nulls::Last) => 1,
        (Direction::Ascending, Nulls::First) => 2,
        (Direction::Descending, Nulls::First) => 3,
    }
}
