//! What a statement in SQL means where some of the names in it are of views.

use std::collections::BTreeSet;

use leaph_gql::ast::Enumeration;
use leaph_sql::{Parsed, SqlError, View, Views};

use super::said;
use super::shape::Asks;
use super::text::{Language, Text};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::view::Virtual;

/// The views and the enumerated types of a catalog.
struct Named<'catalog>(&'catalog Catalog);

impl Views for Named<'_> {
    fn view(&self, name: &str) -> Option<View> {
        let name = Name::new(name).ok()?;
        let view = self.0.view(&name).map(|(_, view)| told(view));
        view.or_else(|| counted(&name, self.0))
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        let name = Name::new(name).ok()?;
        let found = self.0.enumerated(&name);
        found.map(|(_, of)| of.says().clone())
    }
}

/// Any enumerated type, and nothing of it.
struct Unknown;

impl Views for Unknown {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        Some(Enumeration::new(name.to_owned(), Vec::new()))
    }
}

/// What `text` says where nothing is known of the views and the enumerated types
/// that it names: what it means by a type is for [`by`] to say.
pub(crate) fn read(text: &str) -> Result<Parsed, SqlError> {
    Parsed::with_views(text, &Unknown)
}

/// `query`, which is SQL, where each table, view and enumerated type that it names
/// is said to be of the schema `public`.
#[must_use]
pub fn qualified(query: &str) -> String {
    let read = read(query);
    read.map_or_else(
        |_| query.to_owned(),
        |parsed| parsed.mentions().qualified(query),
    )
}

/// What `text` means by the views and the enumerated types of `catalog`.
pub(super) fn by(text: &str, catalog: &Catalog) -> Result<Parsed, SqlError> {
    Parsed::with_views(text, &Named(catalog))
}

/// `view` for whoever reads a statement.
fn told(view: &Virtual) -> View {
    let columns = view.columns().iter().map(ToString::to_string);
    let told = View::new(view.query().to_owned(), columns.collect());
    view.sources().fold(told, |told, (source, known)| {
        let known = known.iter().map(|(column, _)| column.to_string());
        told.knowing(source.to_string(), known)
    })
}

/// The one row that the sequence called `name` is to whoever reads it as a
/// table: its last number, and whether that was given or is the next one.
fn counted(name: &Name, catalog: &Catalog) -> Option<View> {
    if catalog.rows_called(name).is_some() {
        return None;
    }
    let steps = catalog.sequence(name.as_str())?.steps();
    let quoted = name.as_str().replace('"', "\"\"").replace('\'', "''");
    let (start, by) = (steps.start(), steps.by());
    // One that was set to begin with an end of its own has the one before as its
    // last, which it never gives.
    let is_given = format!("n BETWEEN {} AND {}", steps.least(), steps.most());
    let query = format!(
        "SELECT CASE WHEN n IS NULL THEN {start} WHEN {is_given} THEN n ELSE n + {by} END \
         AS last_value, 0::bigint AS log_cnt, coalesce({is_given}, false) AS is_called \
         FROM (SELECT pg_sequence_last_value('\"{quoted}\"') AS n) AS counted"
    );
    let columns = ["last_value", "log_cnt", "is_called"].map(str::to_owned);
    Some(View::new(query, columns.into()))
}

/// Whether `text`, which is SQL, has `label` in quotes.
pub(super) fn quotes(text: &str, label: &str) -> bool {
    let quoted = format!("'{}'", label.replace('\'', "''"));
    text.contains(&quoted)
}

/// What `parsed` names that may be a table or a view.
pub(crate) fn sources(parsed: &Parsed) -> BTreeSet<Name> {
    let tables = parsed.mentions().tables();
    tables.filter_map(|name| Name::new(name).ok()).collect()
}

/// What `parsed` names that is to be an enumerated type.
pub(crate) fn types(parsed: &Parsed) -> BTreeSet<Name> {
    let types = parsed.mentions().types();
    types.filter_map(|name| Name::new(name).ok()).collect()
}

/// What `text`, which [reads](read) as `parsed`, means by the views and the
/// enumerated types of `catalog`; `None` when it names none of them.
pub(super) fn opened(
    text: &Text,
    parsed: &Parsed,
    catalog: &Catalog,
) -> Result<Option<Parsed>, SqlError> {
    let sources = sources(parsed);
    let is_there = |name| catalog.view(name).is_some() || counted(name, catalog).is_some();
    let is_typed = parsed.mentions().types().next().is_some();
    if !is_typed && !sources.iter().any(is_there) {
        return Ok(None);
    }
    let opened = by(text.as_str(), catalog)?;
    Ok(Some(match text.language() {
        Language::Counted => opened.by_row(),
        Language::Gql | Language::Sql => opened,
    }))
}

/// What `text`, which reads as `parsed`, may ask, also by the views of `catalog`.
pub(super) fn asks(text: &Text, parsed: &Parsed, catalog: &Catalog) -> Asks {
    let views = catalog.views_read(sources(parsed));
    let mut texts = views.iter().map(|(_, view)| view.query());
    if texts.any(said::asks_the_session) {
        Asks::Session
    } else {
        Asks::of(text)
    }
}

#[cfg(test)]
mod tests {
    use super::{opened, qualified, read};
    use crate::Text;
    use crate::catalog::Catalog;
    use crate::catalog::table::tests::done;

    #[test]
    fn a_query_says_the_schema_of_what_it_names() {
        let query = "SELECT o.k FROM t AS o WHERE o.m = 'ok'::mood";
        let whole = "SELECT o.k FROM public.t AS o WHERE o.m = 'ok'::public.mood";
        assert_eq!(qualified(query), whole);
        assert_eq!(qualified("SELECT FROM WHERE"), "SELECT FROM WHERE");
    }

    #[test]
    fn a_sequence_is_opened_as_a_table_of_one_row() {
        let (catalog, _) = done(&Catalog::default(), "CREATE TABLE t (no SERIAL)");
        let is_opened = |table: &str| {
            let text = Text::sql(format!("SELECT * FROM {table}"));
            let parsed = read(text.as_str()).unwrap();
            opened(&text, &parsed, &catalog).unwrap().is_some()
        };
        assert!(is_opened("t_no_seq"));
        assert!(!is_opened("t"));
        assert!(!is_opened("other"));
    }
}
