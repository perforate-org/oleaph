//! What a query takes and gives, before it is asked.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::Type;
use leaph_sql::Column;

use super::text::Text;
use crate::catalog::Catalog;
use crate::catalog::name::Name;

/// What a statement takes and gives, by the tables that there are.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Shape {
    /// The type that each parameter is used as, by its name.
    pub parameters: BTreeMap<String, Type>,
    /// Each column that it returns.
    pub columns: Vec<Column>,
    /// The version of the catalog since which each enumerated type that these are of is
    /// there, by its name.
    pub labelled: BTreeMap<String, u64>,
    /// The columns of the tables that it names, and not a view, which are worked out from
    /// others.
    pub computed: BTreeSet<String>,
    /// What it may ask that neither the parameters nor the data say.
    pub asks: Asks,
}

/// Whether a statement may ask about the session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Asks {
    /// It does not.
    #[default]
    Nothing,
    /// It may, as with `version()`, also by a view: then it needs a
    /// [`USER`](crate::USER), and what `leaph_sql::Setting` names.
    Session,
}

impl Asks {
    /// What `text` may ask that says so itself.
    #[must_use]
    pub fn of(text: &Text) -> Self {
        if text.may_ask_the_session() {
            Self::Session
        } else {
            Self::Nothing
        }
    }
}

impl Shape {
    /// `shape` by what `catalog` declares, of what may ask that.
    pub(super) fn new(shape: leaph_sql::Shape, catalog: &Catalog, asks: Asks) -> Self {
        let columns = shape.columns.iter().map(|column| &column.value_type);
        let names = columns.chain(shape.parameters.values()).filter_map(labels);
        let labelled = names.filter_map(|of| {
            let (_, there) = catalog.enumerated(&Name::new(of).ok()?)?;
            Some((of.to_owned(), there.since()))
        });
        Self {
            labelled: labelled.collect(),
            parameters: shape.parameters,
            columns: shape.columns,
            computed: BTreeSet::new(),
            asks,
        }
    }
}

/// The name of the enumerated type that values of `ty` are of, or arrays of those.
#[must_use]
pub fn labels(ty: &Type) -> Option<&str> {
    match ty {
        Type::NonNull(inner) | Type::TypedList(inner) => labels(inner),
        Type::Scalar(ValueType::Enumerated(of)) => Some(of.name()),
        Type::Scalar(_)
        | Type::Record(_)
        | Type::Path(_)
        | Type::Node(_)
        | Type::Edge(_)
        | Type::Union(_)
        | Type::Unknown
        | Type::Never => None,
    }
}
