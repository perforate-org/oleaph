//! What shows the rows of a query.

use oleaph_gql::Value;

use super::comment::Shelf;
use crate::cell::Cell as _;
use crate::object::Oid;

/// A view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct View {
    /// Its query, where it is not one of the system's.
    query: Option<String>,
    /// What it reads: a table or a view, and which column of that, from one, or
    /// 0 where it reads none.
    reads: Vec<(Oid, i16)>,
}

impl View {
    /// The one that shows what `query` returns, which reads those.
    pub(crate) const fn new(query: String, reads: Vec<(Oid, i16)>) -> Self {
        let query = Some(query);
        Self { query, reads }
    }

    /// What a statement says after `AS` that makes it, if it was made by one:
    /// after a space, as `PostgreSQL` has it.
    pub(crate) fn definition(&self) -> Option<String> {
        self.query.as_ref().map(|query| format!(" {query};"))
    }

    /// Its row of `pg_rewrite`, where it is known by `id`: `PostgreSQL` has a
    /// view be a table that is read by a rule.
    pub(crate) fn rule(&self, id: Oid) -> [(&'static str, Value); 8] {
        [
            // No other rule has it.
            ("oid", id.cell()),
            ("rulename", "_RETURN".cell()),
            ("ev_class", id.cell()),
            ("ev_type", '1'.cell()),
            ("ev_enabled", 'O'.cell()),
            ("is_instead", true.cell()),
            ("ev_qual", "<>".cell()),
            ("ev_action", self.query.as_deref().cell()),
        ]
    }

    /// The rows of `pg_depend` that say what it needs, where it is known by `id`.
    pub(crate) fn needs(&self, id: Oid) -> Vec<[(&'static str, Value); 7]> {
        let itself = self.query.is_some().then_some(((id, 0), 'i'));
        let read = self.reads.iter().map(|read| (*read, 'n'));
        let needs = itself.into_iter().chain(read);
        let rows = needs.map(|((of, column), how)| {
            [
                ("classid", Shelf::Rules.oid().cell()),
                ("objid", id.cell()),
                ("objsubid", 0_i32.cell()),
                ("refclassid", Shelf::Relations.oid().cell()),
                ("refobjid", of.cell()),
                ("refobjsubid", i32::from(column).cell()),
                ("deptype", how.cell()),
            ]
        });
        rows.collect()
    }
}
