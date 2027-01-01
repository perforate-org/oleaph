//! What is said of what is declared.

use oleaph_gql::Value;

use crate::cell::Cell as _;
use crate::home::Home;
use crate::object::Oid;

/// The tables of the system that tell of what is known by a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shelf {
    /// `pg_class`
    Relations,
    /// `pg_constraint`
    Constraints,
    /// `pg_rewrite`
    Rules,
    /// `pg_type`
    Types,
    /// `pg_namespace`
    Homes,
    /// `pg_attrdef`
    Fillings,
    /// `pg_proc`
    Routines,
}

impl Shelf {
    /// Its name.
    const fn name(self) -> &'static str {
        match self {
            Self::Relations => "pg_class",
            Self::Constraints => "pg_constraint",
            Self::Rules => "pg_rewrite",
            Self::Types => "pg_type",
            Self::Homes => "pg_namespace",
            Self::Fillings => "pg_attrdef",
            Self::Routines => "pg_proc",
        }
    }

    /// What it is known by.
    pub(crate) const fn oid(self) -> Oid {
        Oid::new(match self {
            Self::Relations => 1259,
            Self::Constraints => 2606,
            Self::Rules => 2618,
            Self::Types => 1247,
            Self::Homes => 2615,
            Self::Fillings => 2604,
            Self::Routines => 1255,
        })
    }
}

/// A comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Comment {
    shelf: Shelf,
    /// What it is on, and which column of that, from one, if it is on one.
    on: (Oid, i16),
    text: String,
}

impl Comment {
    /// The one that `PostgreSQL` has on the schema `public` of itself.
    pub(crate) fn standing() -> Self {
        let on = (Home::Public.oid(), 0);
        Self::new(Shelf::Homes, on, "standard public schema")
    }

    /// The one that says `text` of the column of this number, or 0, of what is
    /// known by this number in `shelf`.
    pub(crate) fn new(shelf: Shelf, on: (Oid, i16), text: &str) -> Self {
        let text = text.to_owned();
        Self { shelf, on, text }
    }

    /// What it is on, and which column of that, or 0.
    pub(crate) const fn on(&self) -> (Oid, i16) {
        self.on
    }

    /// What it says, if it is on this column, or 0, of what is known by this
    /// number in the table called `among`, or in any without one.
    pub(crate) fn says(&self, on: (Oid, i64), among: Option<&str>) -> Option<&str> {
        let (id, column) = self.on;
        let is_there = among.is_none_or(|among| among == self.shelf.name());
        let is_it = is_there && on == (id, i64::from(column));
        is_it.then_some(&self.text)
    }

    /// Its row of `pg_description`.
    pub(crate) fn row(&self) -> [(&'static str, Value); 4] {
        let (id, column) = self.on;
        [
            ("objoid", id.cell()),
            ("classoid", self.shelf.oid().cell()),
            ("objsubid", i32::from(column).cell()),
            ("description", self.text.as_str().cell()),
        ]
    }
}
