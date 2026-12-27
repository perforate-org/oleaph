//! What a query takes and gives, before it is asked.

use std::collections::BTreeMap;

use leaph_gql::type_check::Type;
use leaph_sql::Column;

use super::text::Text;

/// What a statement takes and gives, by the tables that there are.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Shape {
    /// The type that each parameter is used as, by its name.
    pub parameters: BTreeMap<String, Type>,
    /// Each column that it returns.
    pub columns: Vec<Column>,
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
    /// `shape`, of what may ask that.
    pub(super) fn new(shape: leaph_sql::Shape, asks: Asks) -> Self {
        Self {
            parameters: shape.parameters,
            columns: shape.columns,
            asks,
        }
    }
}
