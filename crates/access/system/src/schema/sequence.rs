//! What gives numbers, as a rule to the rows of a table.

use leaph_sql::schema::Steps;
use oleaph_gql::Value;

use crate::cell::{Cell as _, NO};
use crate::kind::Kind;
use crate::object::Oid;

/// A sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sequence {
    kind: Kind,
    steps: Steps,
    /// The column that it goes with: its table, and which it is there.
    of: Option<((Oid, i16), Tie)>,
}

/// How a sequence belongs to its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tie {
    /// It goes when the column does.
    Loose,
    /// It is part of the column.
    Fast,
}

impl Sequence {
    /// One of numbers of `kind` by these `steps`, which goes with the column
    /// that is `of`.
    pub(crate) const fn new(kind: Kind, steps: Steps, of: Option<((Oid, i16), Tie)>) -> Self {
        Self { kind, steps, of }
    }

    /// The column that it goes with.
    pub(crate) fn of(&self) -> Option<(Oid, i16)> {
        self.of.map(|(of, _)| of)
    }

    /// Its row of `pg_sequence`, where it is known by `id`.
    pub(crate) fn row(&self, id: Oid) -> [(&'static str, Value); 8] {
        [
            ("seqrelid", id.cell()),
            ("seqtypid", self.kind.oid().cell()),
            ("seqstart", self.steps.start().cell()),
            ("seqincrement", self.steps.by().cell()),
            ("seqmax", self.steps.most().cell()),
            ("seqmin", self.steps.least().cell()),
            ("seqcache", 1_i64.cell()),
            ("seqcycle", false.cell()),
        ]
    }

    /// Its row of `pg_sequences`, but for its name.
    pub(crate) fn told(&self) -> [(&'static str, Value); 7] {
        [
            ("data_type", self.kind.oid().cell()),
            ("start_value", self.steps.start().cell()),
            ("min_value", self.steps.least().cell()),
            ("max_value", self.steps.most().cell()),
            ("increment_by", self.steps.by().cell()),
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
            ("start_value", self.steps.start().to_string().cell()),
            ("minimum_value", self.steps.least().to_string().cell()),
            ("maximum_value", self.steps.most().to_string().cell()),
            ("increment", self.steps.by().to_string().cell()),
            ("cycle_option", NO.cell()),
        ]
    }

    /// Its row of `pg_depend`, where it is known by `id` and tables are in
    /// the one known by `tables`; `None` when it goes with nothing.
    pub(crate) fn dependency(&self, id: Oid, tables: Oid) -> Option<[(&'static str, Value); 7]> {
        let ((table, number), tie) = self.of?;
        let kind = match tie {
            Tie::Loose => 'a',
            Tie::Fast => 'i',
        };
        Some([
            ("classid", tables.cell()),
            ("objid", id.cell()),
            ("objsubid", 0_i32.cell()),
            ("refclassid", tables.cell()),
            ("refobjid", table.cell()),
            ("refobjsubid", i32::from(number).cell()),
            ("deptype", kind.cell()),
        ])
    }
}
