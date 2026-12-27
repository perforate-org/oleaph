//! What numbers the rows of a table.

use oleaph_gql::Value;

use super::column::most;
use crate::cell::{Cell as _, NO};
use crate::kind::Kind;
use crate::object::Oid;

/// A sequence, which counts from 1 on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sequence {
    /// The column whose numbers it gives: its table, and which it is there.
    of: (Oid, i16),
    kind: Kind,
    tie: Tie,
}

/// How a sequence belongs to its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tie {
    /// The column has the next number where a row says none.
    Loose,
    /// It is part of the column.
    Fast,
}

impl Sequence {
    /// That of the column that is `of`, which has values of `kind`.
    pub(crate) const fn new(of: (Oid, i16), kind: Kind, tie: Tie) -> Self {
        Self { of, kind, tie }
    }

    /// The column whose numbers it gives.
    pub(crate) const fn of(&self) -> (Oid, i16) {
        self.of
    }

    /// Its row of `pg_sequence`, where it is known by `id`.
    pub(crate) fn row(&self, id: Oid) -> [(&'static str, Value); 8] {
        [
            ("seqrelid", id.cell()),
            ("seqtypid", self.kind.oid().cell()),
            ("seqstart", 1_i64.cell()),
            ("seqincrement", 1_i64.cell()),
            ("seqmax", most(self.kind).cell()),
            ("seqmin", 1_i64.cell()),
            ("seqcache", 1_i64.cell()),
            ("seqcycle", false.cell()),
        ]
    }

    /// Its row of `pg_sequences`, but for its name.
    pub(crate) fn told(&self) -> [(&'static str, Value); 7] {
        [
            ("data_type", self.kind.oid().cell()),
            ("start_value", 1_i64.cell()),
            ("min_value", 1_i64.cell()),
            ("max_value", most(self.kind).cell()),
            ("increment_by", 1_i64.cell()),
            ("cycle", false.cell()),
            ("cache_size", 1_i64.cell()),
        ]
    }

    /// Its row of `information_schema.sequences`, but for its name.
    pub(crate) fn information(&self) -> [(&'static str, Value); 9] {
        let bits = i32::from(self.kind.size()).saturating_mul(8);
        [
            ("data_type", self.kind.spoken().cell()),
            ("numeric_precision", bits.cell()),
            ("numeric_precision_radix", 2_i32.cell()),
            ("numeric_scale", 0_i32.cell()),
            ("start_value", "1".cell()),
            ("minimum_value", "1".cell()),
            ("maximum_value", most(self.kind).to_string().cell()),
            ("increment", "1".cell()),
            ("cycle_option", NO.cell()),
        ]
    }

    /// Its row of `pg_depend`, where it is known by `id` and tables are in
    /// the one known by `tables`.
    pub(crate) fn dependency(&self, id: Oid, tables: Oid) -> [(&'static str, Value); 7] {
        let (table, number) = self.of;
        [
            ("classid", tables.cell()),
            ("objid", id.cell()),
            ("objsubid", 0_i32.cell()),
            ("refclassid", tables.cell()),
            ("refobjid", table.cell()),
            ("refobjsubid", i32::from(number).cell()),
            (
                "deptype",
                match self.tie {
                    Tie::Loose => 'a',
                    Tie::Fast => 'i',
                }
                .cell(),
            ),
        ]
    }
}
