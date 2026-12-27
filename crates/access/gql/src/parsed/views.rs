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
        self.0.view(&name).map(|(_, view)| told(view))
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

/// Whether what `parsed` means is for the enumerated types of a catalog to say.
pub(super) fn is_typed(parsed: &Parsed) -> bool {
    parsed.mentions().types().next().is_some()
}

/// What `text`, which [reads](read) as `parsed`, means by the views and the
/// enumerated types of `catalog`; `None` when it names none of them.
pub(super) fn opened(
    text: &Text,
    parsed: &Parsed,
    catalog: &Catalog,
) -> Result<Option<Parsed>, SqlError> {
    let sources = sources(parsed);
    let is_there = |name| catalog.view(name).is_some();
    if !is_typed(parsed) && !sources.iter().any(is_there) {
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
