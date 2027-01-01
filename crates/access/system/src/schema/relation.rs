//! What has columns: tables, and what `PostgreSQL` keeps along with them.

use oleaph_gql::{Openness, Value};

use super::Method;
use super::column::Column;
use super::index::Index;
use super::sequence::Sequence;
use super::view::View;
use crate::cell::{Cell as _, NO, YES};
use crate::home::{Home, Placed};
use crate::object::Oid;

/// A table, or something of the kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Relation {
    id: Oid,
    placed: Placed,
    columns: Vec<Column>,
    shape: Shape,
}

/// What a relation is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shape {
    /// A table, with the type of its rows and that of arrays of them.
    Table(Oid, Oid),
    /// The rows of a query.
    View(View),
    /// Those that one had when it was asked last, as a table has them, and whether it was.
    Kept(Oid, Oid, View, Openness),
    Index(Box<Index>),
    Sequence(Sequence),
}

/// What there is to a table besides itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Company {
    /// Some of these.
    Some,
    None,
}

impl Company {
    /// Whether there are any `others`.
    pub(crate) fn of<T>(mut others: impl Iterator<Item = T>) -> Self {
        if others.next().is_some() {
            Self::Some
        } else {
            Self::None
        }
    }

    pub(crate) fn cell(self) -> Value {
        (self == Self::Some).cell()
    }
}

impl Relation {
    /// The one known by `id`, which is `placed` so.
    pub(crate) fn new((id, placed): (Oid, Placed), columns: Vec<Column>, shape: Shape) -> Self {
        Self {
            id,
            placed,
            columns,
            shape,
        }
    }

    /// What it is known by.
    pub(crate) const fn id(&self) -> Oid {
        self.id
    }

    /// Its name.
    pub(crate) fn name(&self) -> &str {
        self.placed.name()
    }

    /// The schema that it is in.
    pub(crate) const fn home(&self) -> &Home {
        self.placed.home()
    }

    /// That and its name.
    pub(crate) const fn placed(&self) -> &Placed {
        &self.placed
    }

    /// Its columns.
    pub(crate) fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// What it is.
    pub(crate) const fn shape(&self) -> &Shape {
        &self.shape
    }

    /// The type of its rows and that of arrays of them, if it has rows of its own.
    pub(crate) const fn types(&self) -> Option<(Oid, Oid)> {
        match self.shape {
            Shape::Table(row, rows) | Shape::Kept(row, rows, ..) => Some((row, rows)),
            Shape::View(_) | Shape::Index(_) | Shape::Sequence(_) => None,
        }
    }

    /// The query that its rows are of, if there is one.
    pub(crate) const fn view(&self) -> Option<&View> {
        match &self.shape {
            Shape::View(view) | Shape::Kept(_, _, view, _) => Some(view),
            Shape::Table(..) | Shape::Index(_) | Shape::Sequence(_) => None,
        }
    }

    /// Has its rows be those that `view` had, if `openness` says that it was asked.
    pub(crate) fn keep(&mut self, view: View, openness: Openness) {
        if let Shape::Table(row, rows) = self.shape {
            self.shape = Shape::Kept(row, rows, view, openness);
        }
    }

    /// Its row of `pg_class`, where it belongs to `owner` and has `indexes`,
    /// `ties` to other tables or triggers, and so many `checks`.
    pub(crate) fn row(
        &self,
        owner: Oid,
        indexes: Company,
        (ties, checks): (Company, i16),
    ) -> [(&'static str, Value); 29] {
        let (kind, method, replica) = match &self.shape {
            Shape::Table(..) if self.home().is_open() => ('r', Method::Heap.oid(), 'd'),
            Shape::Table(..) => ('r', Method::Heap.oid(), 'n'),
            Shape::View(_) => ('v', Oid::NONE, 'n'),
            Shape::Kept(..) => ('m', Method::Heap.oid(), 'd'),
            Shape::Index(index) => ('i', index.method().oid(), 'n'),
            Shape::Sequence(_) => ('S', Oid::NONE, 'n'),
        };
        let row = self.types().map_or(Oid::NONE, |(row, _)| row);
        let is_blank = matches!(self.shape, Shape::Kept(_, _, _, Openness::Blank));
        let columns = i16::try_from(self.columns.len()).unwrap_or(i16::MAX);
        [
            ("oid", self.id.cell()),
            ("relname", self.name().cell()),
            ("relnamespace", self.home().oid().cell()),
            ("reltype", row.cell()),
            ("reloftype", Oid::NONE.cell()),
            ("relowner", owner.cell()),
            ("relam", method.cell()),
            ("relfilenode", self.id.cell()),
            ("reltablespace", Oid::NONE.cell()),
            ("relpages", 0_i32.cell()),
            // Nobody counted them.
            ("reltuples", (-1.0_f32).cell()),
            ("relallvisible", 0_i32.cell()),
            ("reltoastrelid", Oid::NONE.cell()),
            ("relhasindex", indexes.cell()),
            ("relisshared", false.cell()),
            ("relpersistence", 'p'.cell()),
            ("relkind", kind.cell()),
            ("relnatts", columns.cell()),
            ("relchecks", checks.cell()),
            ("relhasrules", self.view().is_some().cell()),
            ("relhastriggers", ties.cell()),
            ("relhassubclass", false.cell()),
            ("relforcerowsecurity", false.cell()),
            ("relispopulated", (!is_blank).cell()),
            ("relreplident", replica.cell()),
            ("relispartition", false.cell()),
            ("relrewrite", Oid::NONE.cell()),
            ("relfrozenxid", Oid::NONE.cell()),
            ("relminmxid", Oid::NONE.cell()),
        ]
    }

    /// Whether `information_schema` tells of it as a table, and what it calls
    /// it.
    pub(crate) const fn table(&self) -> Option<&'static str> {
        match self.shape {
            Shape::Table(..) => Some("BASE TABLE"),
            Shape::View(_) => Some("VIEW"),
            // The standard has no such thing.
            Shape::Kept(..) | Shape::Index(_) | Shape::Sequence(_) => None,
        }
    }

    /// Its row of `information_schema.tables`, if it is one.
    pub(crate) fn information(&self, database: &str) -> Option<[(&'static str, Value); 6]> {
        let kind = self.table()?;
        let [catalog, schema, name] = self.place(database);
        Some([
            catalog,
            schema,
            name,
            ("table_type", kind.cell()),
            (
                "is_insertable_into",
                if self.home().is_open() && matches!(self.shape, Shape::Table(..)) {
                    YES
                } else {
                    NO
                }
                .cell(),
            ),
            ("is_typed", NO.cell()),
        ])
    }

    /// Where it is, as `information_schema` says it of a table.
    pub(crate) fn place(&self, database: &str) -> [(&'static str, Value); 3] {
        [
            ("table_catalog", database.cell()),
            ("table_schema", self.home().name().cell()),
            ("table_name", self.name().cell()),
        ]
    }
}
