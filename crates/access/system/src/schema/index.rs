//! The indexes of a table.

use oleaph_gql::{Phase, Sharing, Value};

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
    columns: Vec<Column>,
    sharing: Sharing,
    role: Role,
    phase: Phase,
}

/// What an index does for its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// It is of the key.
    Primary,
    /// It is of a column that no two rows have the same in.
    Unique,
    /// It lets queries find rows.
    Finds,
}

impl Index {
    /// One of `columns` of the table that is `of`.
    pub(crate) const fn new(
        of: (Oid, String),
        columns: Vec<Column>,
        sharing: Sharing,
        role: Role,
        phase: Phase,
    ) -> Self {
        Self {
            of,
            columns,
            sharing,
            role,
            phase,
        }
    }

    /// The table.
    pub(crate) const fn table(&self) -> Oid {
        self.of.0
    }

    /// The columns of the table that it is of.
    pub(crate) fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// The statement that makes it, where it is called `name`.
    pub(crate) fn definition(&self, name: &str) -> String {
        let unique = match self.sharing {
            Sharing::One => "UNIQUE ",
            Sharing::Many => "",
        };
        format!(
            "CREATE {unique}INDEX {} ON public.{} USING btree ({})",
            quoted(name),
            quoted(&self.of.1),
            super::listed(&self.columns)
        )
    }

    /// Its row of `pg_index`, where it is known by `id`.
    pub(crate) fn row(&self, id: Oid) -> [(&'static str, Value); 19] {
        let columns = i16::try_from(self.columns.len()).unwrap_or(i16::MAX);
        let each = |of: fn(&Column) -> Value| Value::List(self.columns.iter().map(of).collect());
        [
            ("indexrelid", id.cell()),
            ("indrelid", self.of.0.cell()),
            ("indnatts", columns.cell()),
            ("indnkeyatts", columns.cell()),
            ("indisunique", (self.sharing == Sharing::One).cell()),
            ("indnullsnotdistinct", false.cell()),
            ("indisprimary", (self.role == Role::Primary).cell()),
            ("indisexclusion", false.cell()),
            ("indimmediate", true.cell()),
            ("indisclustered", false.cell()),
            ("indisvalid", (self.phase == Phase::Ready).cell()),
            ("indcheckxmin", false.cell()),
            ("indisready", true.cell()),
            ("indislive", true.cell()),
            ("indisreplident", false.cell()),
            ("indkey", each(|column| column.number().cell())),
            ("indcollation", each(|column| column.collation().1)),
            ("indclass", each(|column| class::of(column.kind()).cell())),
            ("indoption", each(|_| 0_i16.cell())),
        ]
    }
}
