//! What a statement in SQL means where some of the names in it are of views.

use std::collections::BTreeSet;

use leaph_sql::{Parsed, SqlError, View, Views};

use super::said;
use super::shape::Asks;
use super::text::{Language, Text};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::view::Virtual;

/// The views of a catalog.
struct Named<'catalog>(&'catalog Catalog);

impl Views for Named<'_> {
    fn view(&self, name: &str) -> Option<View> {
        let name = Name::new(name).ok()?;
        self.0.view(&name).map(|(_, view)| told(view))
    }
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

/// What `parsed` names that may be a table or a view.
pub(crate) fn sources(parsed: &Parsed) -> BTreeSet<Name> {
    let tables = parsed.mentions().tables();
    tables.filter_map(|name| Name::new(name).ok()).collect()
}

/// What `text`, which reads as `parsed` where there are no views, means by those of
/// `catalog`; `None` when it reads none of them.
pub(super) fn opened(
    text: &Text,
    parsed: &Parsed,
    catalog: &Catalog,
) -> Result<Option<Parsed>, SqlError> {
    let sources = sources(parsed);
    if !sources.iter().any(|name| catalog.view(name).is_some()) {
        return Ok(None);
    }
    let opened = Parsed::with_views(text.as_str(), &Named(catalog))?;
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
