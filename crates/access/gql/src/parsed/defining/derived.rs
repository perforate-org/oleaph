//! Tables that begin with the rows of a query.

use leaph_sql::SqlError;
use leaph_sql::schema::{FillTable, OnExisting};

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::parsed::shape::Shape;
use crate::parsed::text::Text;

/// A statement that makes a table of the rows of a query, as `CREATE TABLE … AS`
/// does: it is to be done in [steps](Self::steps).
#[derive(Debug, Clone, Copy)]
pub struct Derived<'a> {
    text: &'a Text,
    table: &'a FillTable,
}

impl<'a> Derived<'a> {
    /// The one that `text` says as `table`.
    pub(super) const fn new(text: &'a Text, table: &'a FillTable) -> Self {
        Self { text, table }
    }

    /// Whether the query goes on to say what the table has once it is made.
    #[must_use]
    pub const fn is_view(&self) -> bool {
        self.table.view().is_some()
    }

    /// The query, which takes what the statement does.
    #[must_use]
    pub fn query(&self) -> Text {
        self.text.saying(self.table.query())
    }

    /// The statements that together do as it says by the names in `catalog`, one
    /// after the other at one moment, where the query is of `shape`: the last says how
    /// many rows there are. There are none where the table is there, if that is to
    /// do.
    ///
    /// # Errors
    ///
    /// [`SqlError`], for a query that has something which no column can hold.
    pub fn steps(&self, shape: &Shape, catalog: &Catalog) -> Result<Vec<Text>, SqlError> {
        let name = Name::new(self.table.name()).ok();
        let is_there = name.is_some_and(|name| catalog.rows_called(&name).is_some());
        if is_there && self.table.existing() == OnExisting::Keep {
            return Ok(Vec::new());
        }
        let declaring = self.table.declaring(&shape.columns)?;
        let filling = self.table.filling(&shape.columns);
        let steps = [Some(declaring), filling].into_iter().flatten();
        Ok(steps.map(|step| self.text.saying(step)).collect())
    }
}
