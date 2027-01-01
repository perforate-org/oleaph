//! What a statement does with the tables of the connection that it comes by.

use std::collections::BTreeSet;

use leaph_gql::ast::Enumeration;
use leaph_sql::catalog::Namespace;
use leaph_sql::{Fed, Naming, OnCommit, Parsed, Place, Placed, View, Views};
use oleaph_query::{Catalog, Name, Room, TEMPORARY, Text, Unfit};

use crate::refusal::{Refusal, State};

/// What stands for the schema of what says none: where that is, whoever has it knows. No
/// schema can be called so.
const UNSAID: &str = "";

/// The schema of whatever the space has where nothing else is said.
const PUBLIC: &str = "public";

/// Something that a statement names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::connection) struct Named {
    /// `None` where it says none.
    schema: Option<String>,
    own: String,
}

impl Named {
    /// The one that [`Mine`] called `label`.
    pub(in crate::connection) fn of(label: &str) -> Self {
        let (schema, own) = label.split_once('.').unwrap_or((PUBLIC, label));
        Self {
            schema: Some(schema.to_owned()).filter(|schema| schema != UNSAID),
            own: own.to_owned(),
        }
    }

    /// Whether it is of the connection.
    fn is_own(&self) -> bool {
        self.schema.as_deref() == Some(TEMPORARY)
    }

    /// Its schema as SQL writes it, if that is not the usual one.
    pub(in crate::connection) fn schema(&self) -> Option<String> {
        let schema = self.schema.as_ref().filter(|schema| *schema != PUBLIC);
        schema.map(|schema| quoted(schema))
    }

    /// It, as SQL writes it.
    pub(in crate::connection) fn spelt(&self) -> String {
        let schema = self.schema.iter();
        let parts = schema.chain([&self.own]).map(|part| quoted(part));
        parts.collect::<Vec<_>>().join(".")
    }

    /// What it is called as a whole by whoever is told of it as of something that is not
    /// there: one that says no schema is found before all others.
    pub(in crate::connection) fn whole(&self) -> Option<Name> {
        let schema = self.schema.as_deref().unwrap_or(TEMPORARY);
        let whole = if schema == PUBLIC {
            Name::new(&self.own)
        } else {
            Name::new(&format!("{schema}.{}", self.own))
        };
        whole.ok()
    }
}

/// `name` in quotes.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Whose tables a statement changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::connection) enum Side {
    /// Those of the space, if any.
    Shared,
    /// Those of the connection.
    Own,
    /// Some of either.
    Both,
}

/// What a statement says of tables, as far as that tells where it is to be done.
#[derive(Debug)]
pub(in crate::connection) struct Looked {
    side: Side,
    /// The tables that it reads and does not change.
    read: BTreeSet<Named>,
    types: BTreeSet<Named>,
    /// The tables of the connection that it changes or makes.
    own: Vec<Named>,
    ends: Option<OnCommit>,
    fed: Option<Fed>,
}

impl Looked {
    /// What `text` says over a connection whose own tables are in `catalog`, if it has any;
    /// `None` when it has nothing to do with them, or means nothing.
    ///
    /// # Errors
    ///
    /// When there is no room to read it, of what `room` takes its own of.
    pub(in crate::connection) fn of(
        text: &Text,
        catalog: Option<&Catalog>,
        room: &Room,
    ) -> Result<Option<Self>, Unfit> {
        let words = text.as_str();
        if catalog.is_none() && !words.to_ascii_lowercase().contains("temp") {
            return Ok(None);
        }
        let room = room.another();
        let _lease = room.take(text.weight())?;
        let parsed = Parsed::with_views(words, &Mine(catalog)).ok();
        Ok(parsed.as_ref().and_then(Self::aiming))
    }

    /// The same of what is `parsed` already.
    fn aiming(parsed: &Parsed) -> Option<Self> {
        let aims = parsed.aims();
        let changed: BTreeSet<_> = aims.names().map(Named::of).collect();
        let tables = parsed.mentions().tables().map(Named::of);
        let read: BTreeSet<_> = tables.filter(|named| !changed.contains(named)).collect();
        let (own, shared): (Vec<_>, Vec<_>) = changed.iter().partition(|named| named.is_own());
        let side = match (own.as_slice(), shared.as_slice()) {
            ([], _) if !read.iter().any(Named::is_own) => return None,
            ([], _) => Side::Shared,
            (_, []) => Side::Own,
            _ => Side::Both,
        };
        Some(Self {
            side,
            read,
            types: parsed.mentions().types().map(Named::of).collect(),
            own: own.into_iter().cloned().collect(),
            ends: aims.temporary(),
            fed: aims.fed().cloned(),
        })
    }

    /// Whose tables it changes.
    pub(in crate::connection) const fn side(&self) -> Side {
        self.side
    }

    /// The tables that it reads of the others, which whoever does it is to be shown.
    pub(in crate::connection) fn shown(&self) -> impl Iterator<Item = &Named> {
        let read = self.read.iter();
        read.filter(move |named| match self.side {
            Side::Own => !named.is_own(),
            Side::Shared | Side::Both => named.is_own(),
        })
    }

    /// The enumerated types that it names.
    pub(in crate::connection) fn types(&self) -> impl Iterator<Item = &Named> {
        self.types.iter()
    }

    /// Nothing, unless it changes tables of either side.
    ///
    /// # Errors
    ///
    /// Why that is not done.
    pub(in crate::connection) fn is_of_one_side(&self) -> Result<(), Refusal> {
        let (state, said) = match (self.side, self.ends) {
            (Side::Shared | Side::Own, _) => return Ok(()),
            (Side::Both, Some(_)) => (
                State::InvalidTable,
                "constraints on temporary tables may reference only temporary tables",
            ),
            (Side::Both, None) => (
                State::Unsupported,
                "one statement does not change temporary tables and others",
            ),
        };
        Err(Refusal::new(state, said))
    }

    /// The tables of the connection that it changes or makes.
    pub(in crate::connection) fn own(&self) -> &[Named] {
        &self.own
    }

    /// What becomes of the table that it makes, if it makes one for the connection.
    pub(in crate::connection) const fn ends(&self) -> Option<OnCommit> {
        self.ends
    }

    /// The query whose rows it adds, if it is an `INSERT` of those.
    pub(in crate::connection) const fn adds(&self) -> Option<&Fed> {
        self.fed.as_ref()
    }

    /// The same, if that is to be asked of the space.
    pub(in crate::connection) fn fed(&self) -> Option<&Fed> {
        let is_apart = self.read.iter().any(|named| !named.is_own());
        // Whoever says the schema of a table of the system names nothing of the space.
        let is_of_the_system = |fed: &Fed| {
            let query = fed.query().to_ascii_lowercase();
            let mut schemas = [Namespace::System, Namespace::Information].into_iter();
            schemas.any(|schema| query.contains(schema.name()))
        };
        let fed = self.fed.as_ref();
        fed.filter(|fed| is_apart || is_of_the_system(fed))
    }
}

/// The names of what a connection has for itself, if it has anything, before all others.
struct Mine<'a>(Option<&'a Catalog>);

impl Mine<'_> {
    fn has(&self, own: &str) -> bool {
        let name = Name::new(&format!("{TEMPORARY}.{own}"));
        self.0
            .is_some_and(|catalog| name.is_ok_and(|name| catalog.has_declared(&name)))
    }
}

impl Views for Mine<'_> {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        Some(Enumeration::new(name.to_owned(), Vec::new()))
    }

    fn placed(&self, schema: Option<&str>, name: &str, naming: Naming) -> Place {
        let schema = match (schema, naming) {
            (None | Some(TEMPORARY), Naming::Temporary) => TEMPORARY,
            (Some(_), Naming::Temporary) => return Place::Nowhere,
            (Some(PUBLIC), _) => return Place::Host(Placed::own(name)),
            (Some(schema), _) => schema,
            (None, Naming::There) if self.has(name) => TEMPORARY,
            (None, _) => UNSAID,
        };
        Place::Host(Placed::within(schema, name))
    }
}

#[cfg(test)]
mod tests {
    use leaph_sql::OnCommit;
    use oleaph_query::{Catalog, Room, Text};

    use super::{Looked, Named, Side};

    /// What `sql` has to do with tables of a connection that has made none.
    fn looked(sql: &str) -> Option<Looked> {
        Looked::of(&Text::sql(sql), Some(&Catalog::default()), &Room::default()).unwrap()
    }

    fn spelt<'a>(named: impl Iterator<Item = &'a Named>) -> Vec<String> {
        named.map(Named::spelt).collect()
    }

    #[test]
    fn what_a_name_says_is_told_apart() {
        for (label, spelt, schema, whole) in [
            ("t", r#""public"."t""#, None, "t"),
            ("shop.t", r#""shop"."t""#, Some(r#""shop""#), "shop.t"),
            (".t", r#""t""#, None, "pg_temp.t"),
            (r#".a"b"#, r#""a""b""#, None, r#"pg_temp.a"b"#),
        ] {
            let named = Named::of(label);
            assert_eq!(named.spelt(), spelt);
            assert_eq!(named.schema().as_deref(), schema);
            assert_eq!(named.whole().unwrap().as_str(), whole);
        }
        assert_eq!(
            Named::of(&format!(".{}", "x".repeat(1 << 16))).whole(),
            None
        );
    }

    #[test]
    fn a_statement_is_done_where_the_tables_that_it_changes_are() {
        for (sql, side, shown) in [
            ("SELECT * FROM t", None, &[][..]),
            ("INSERT INTO t VALUES (1)", None, &[]),
            ("CREATE TABLE t (a INT)", None, &[]),
            ("SELECT FROM WHERE", None, &[]),
            (
                "SELECT * FROM pg_temp.t, u, pg_class",
                Some(Side::Shared),
                &[r#""pg_temp"."t""#],
            ),
            (
                "UPDATE shop.u SET a = 1 FROM pg_temp.t",
                Some(Side::Shared),
                &[r#""pg_temp"."t""#],
            ),
            (
                "UPDATE pg_temp.t SET a = 1 FROM shop.u, pg_catalog.pg_class",
                Some(Side::Own),
                &[r#""shop"."u""#],
            ),
            (
                "WITH d AS (DELETE FROM u RETURNING a) INSERT INTO pg_temp.t SELECT a FROM d",
                Some(Side::Both),
                &[],
            ),
        ] {
            let looked = looked(sql);
            assert_eq!(looked.as_ref().map(Looked::side), side, "{sql}");
            let named = looked.iter().flat_map(Looked::shown);
            assert_eq!(spelt(named), shown, "{sql}");
        }
    }

    #[test]
    fn nothing_is_looked_up_before_a_table_is_made() {
        let of = |sql: &str| Looked::of(&Text::sql(sql), None, &Room::default()).unwrap();
        assert!(of("SELECT * FROM t").is_none());
        let made = of("CREATE TEMP TABLE t (a INT, m mood) ON COMMIT DROP").unwrap();
        assert_eq!(made.side(), Side::Own);
        assert_eq!(made.ends(), Some(OnCommit::Drop));
        assert_eq!(spelt(made.own().iter()), [r#""pg_temp"."t""#]);
        assert_eq!(spelt(made.types()), [r#""mood""#]);
        assert!(made.is_of_one_side().is_ok());
    }

    #[test]
    fn a_statement_that_changes_both_is_not_done() {
        let referring = looked("CREATE TEMP TABLE t (a INT REFERENCES u)").unwrap();
        let emptied = looked("TRUNCATE pg_temp.t, u").unwrap();
        let states = [referring, emptied].map(|looked| {
            let refused = looked.is_of_one_side().unwrap_err();
            refused.code().to_owned()
        });
        assert_eq!(states, ["42P16", "0A000"]);
    }

    #[test]
    fn a_query_that_reads_the_space_is_asked_of_it() {
        for (query, is_apart) in [
            ("VALUES (1)", false),
            ("SELECT a FROM pg_temp.u", false),
            ("SELECT a FROM u", true),
            ("SELECT relname FROM pg_catalog.pg_class", true),
            ("SELECT relname FROM pg_class", true),
        ] {
            let looked = looked(&format!("INSERT INTO pg_temp.t {query}")).unwrap();
            assert!(looked.adds().is_some(), "{query}");
            assert_eq!(looked.fed().is_some(), is_apart, "{query}");
        }
    }
}
