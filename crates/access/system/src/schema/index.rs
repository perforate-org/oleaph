//! The indexes of a table.

use oleaph_data::Reading;
use oleaph_gql::{Direction, Finds, Index as Made, Nulls, Phase, Sharing, Value};

use super::Method;
use super::class;
use super::column::Column;
use super::constraint::{bare, within};
use crate::cell::Cell as _;
use crate::home::{Placed, Searched};
use crate::object::Oid;
use crate::said::{Naming, quoted};

/// An index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Index {
    /// The table, by its name in SQL too.
    of: (Oid, Placed),
    columns: Vec<Along>,
    /// What it keeps besides.
    beside: Vec<Column>,
    /// The condition of what it has, in SQL, if it does not have all.
    only: Option<String>,
    role: Role,
    made: Made,
}

/// What an index goes by, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Along {
    /// A column of the table, or one of no number that is computed.
    column: Column,
    /// It in SQL.
    says: String,
    direction: Direction,
    nulls: Nulls,
}

impl Along {
    /// It by `column` of the table.
    pub(crate) fn kept(column: Column, (direction, nulls): (Direction, Nulls)) -> Self {
        Self {
            says: quoted(column.name()),
            column,
            direction,
            nulls,
        }
    }

    /// It by what `says` comes to, as `column` would have it.
    pub(crate) const fn computed(
        column: Column,
        says: String,
        (direction, nulls): (Direction, Nulls),
    ) -> Self {
        Self {
            column,
            says,
            direction,
            nulls,
        }
    }

    /// The column of the index that has it, the `nth`.
    pub(crate) fn elsewhere(&self, nth: i16) -> Column {
        self.column.elsewhere(nth, self.column.name().to_owned())
    }

    /// How a statement says it: what goes without saying it leaves out.
    fn said(&self) -> String {
        let goes = match (self.direction, self.nulls) {
            (Direction::Ascending, Nulls::Last) => "",
            (Direction::Ascending, Nulls::First) => " NULLS FIRST",
            (Direction::Descending, Nulls::First) => " DESC",
            (Direction::Descending, Nulls::Last) => " DESC NULLS LAST",
        };
        format!("{}{goes}", self.says)
    }
}

/// What an index does for its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// It is of the key.
    Primary,
    /// It is of anything else.
    Other,
}

impl Index {
    /// One by `columns` of the table that is `of`, with those `beside`, of the rows
    /// for which `only` is true.
    pub(crate) fn new(
        of: (Oid, Placed),
        (columns, beside, only): (Vec<Along>, Vec<Column>, Option<String>),
        role: Role,
        made: Made,
    ) -> Self {
        Self {
            of,
            columns,
            beside,
            only,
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
            Finds::Read(Reading::Words) => Method::Words,
            Finds::Read(Reading::Vector(_)) => Method::Nearest,
            Finds::Read(Reading::Meaning) => Method::Vector,
            Finds::Contents(_) => Method::Gin,
        }
    }

    /// The `nth` of the columns that it is of, as a statement has it.
    pub(crate) fn column(&self, nth: usize) -> Option<String> {
        let along = self.columns.iter().map(|along| along.says.clone());
        let beside = self.beside.iter().map(|one| quoted(one.name()));
        along.chain(beside).nth(nth)
    }

    /// The columns that it goes by, and those besides.
    fn each(&self) -> impl Iterator<Item = &Column> {
        let along = self.columns.iter().map(|along| &along.column);
        along.chain(&self.beside)
    }

    /// The statement that makes it, where it is called `name` and names are looked
    /// for where `searched` says.
    pub(crate) fn definition(&self, name: &str, naming: Naming, searched: &Searched) -> String {
        let unique = match self.made.sharing() {
            Sharing::One | Sharing::Alone => "UNIQUE ",
            Sharing::Many => "",
        };
        let alike = match self.made.sharing() {
            Sharing::Alone => " NULLS NOT DISTINCT",
            Sharing::One | Sharing::Many => "",
        };
        let columns = self.columns.iter().map(|along| {
            let class = class::said(along.column.kind(), self.made.finds());
            let class = class.map(|class| format!(" {class}"));
            along.said() + &class.unwrap_or_default()
        });
        let columns: Vec<_> = columns.collect();
        let beside: Vec<_> = self.beside.iter().map(|one| quoted(one.name())).collect();
        let beside = if beside.is_empty() {
            String::new()
        } else {
            format!(" INCLUDE ({})", beside.join(", "))
        };
        let only = match (&self.only, naming) {
            (None, _) => String::new(),
            (Some(only), Naming::Whole) => format!(" WHERE {}", within(only)),
            (Some(only), Naming::Short) => format!(" WHERE {}", bare(only.trim())),
        };
        format!(
            "CREATE {unique}INDEX {} ON {} USING {} ({}){beside}{alike}{only}",
            quoted(name),
            searched.worded(&self.of.1, naming),
            self.method().name(),
            columns.join(", ")
        )
    }

    /// Its row of `pg_index`, where it is known by `id`.
    pub(crate) fn row(&self, id: Oid) -> [(&'static str, Value); 21] {
        let count = |all: usize| i16::try_from(all).unwrap_or(i16::MAX).cell();
        let numbers = self.each().map(|column| column.number().cell());
        let each = |of: fn(&Along) -> Value| Value::List(self.columns.iter().map(of).collect());
        let classes = self.columns.iter();
        let classes = classes.map(|along| class::by(along.column.kind(), self.made.finds()).cell());
        let computed = self
            .columns
            .iter()
            .filter(|along| along.column.number() == 0);
        let computed: Vec<_> = computed.map(|along| along.says.as_str()).collect();
        let computed = (!computed.is_empty()).then(|| computed.join(", "));
        [
            ("indexrelid", id.cell()),
            ("indrelid", self.of.0.cell()),
            ("indnatts", count(self.each().count())),
            ("indnkeyatts", count(self.columns.len())),
            ("indisunique", (self.made.sharing() != Sharing::Many).cell()),
            (
                "indnullsnotdistinct",
                (self.made.sharing() == Sharing::Alone).cell(),
            ),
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
            ("indcollation", each(|along| along.column.collation().1)),
            ("indclass", Value::List(classes.collect())),
            (
                "indoption",
                each(|along| option(along.direction, along.nulls).cell()),
            ),
            ("indexprs", computed.cell()),
            ("indpred", self.only.as_deref().map(within).cell()),
        ]
    }
}

/// Which way round an index goes, as a number of `pg_index.indoption`.
const fn option(direction: Direction, nulls: Nulls) -> i16 {
    match (direction, nulls) {
        (Direction::Ascending, Nulls::Last) => 0,
        (Direction::Descending, Nulls::Last) => 1,
        (Direction::Ascending, Nulls::First) => 2,
        (Direction::Descending, Nulls::First) => 3,
    }
}
