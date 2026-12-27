//! What statements say of what is declared.

use leaph_sql::schema::{Comment, Commented};

use super::{TableChange, Unmade, name, refused};
use crate::catalog::Catalog;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::{Rows, Undeclared};

/// What `comment` says, and of what.
pub(super) fn made(comment: &Comment, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let subject = match comment.on() {
        Commented::Table(table) => Subject::Table(rows(table, catalog)?),
        Commented::Column { table, column } => {
            let column = name(column)?;
            let of = catalog.column_called(&name(table)?, &column);
            let Some((rows, property)) = of else {
                let _rows = rows(table, catalog)?;
                return Err(Undeclared::NoColumn(column).into());
            };
            Subject::Column(rows, property)
        }
        Commented::Constraint { table, name: rule } => {
            let (rows, rule) = (rows(table, catalog)?, name(rule)?);
            let is_there = catalog.table(rows).is_some_and(|of| of.keeps(&rule));
            if !is_there {
                return Err(Undeclared::NoKey(rule).into());
            }
            Subject::Rule(rows, rule)
        }
        Commented::Index(index) => {
            let index = name(index)?;
            let id = catalog.index_called(&index, None);
            Subject::Index(id.ok_or(Undeclared::NoIndex(index))?)
        }
        Commented::Sequence(sequence) => {
            let of = catalog.sequence(sequence);
            let called = of.and_then(|of| catalog.sequence_called(of));
            let Some(called) = called else {
                return Err(Undeclared::NoSequence(name(sequence)?).into());
            };
            Subject::Sequence(name(&called)?)
        }
        Commented::View(view) => {
            let view = name(view)?;
            let called = catalog.view(&view).map(|(called, _)| called.clone());
            Subject::View(called.ok_or(Undeclared::NoView(view))?)
        }
        Commented::Type(of) => {
            let of = name(of)?;
            let called = catalog.enumerated(&of).map(|(called, _)| called.clone());
            Subject::Type(called.ok_or(Undeclared::NoType(of))?)
        }
        _ => return Err(refused("a comment on this").into()),
    };
    let text = comment.text().map(Into::into);
    Ok(TableChange::Remark(subject, text))
}

/// The rows of the table called `table`.
fn rows(table: &str, catalog: &Catalog) -> Result<Rows, Unmade> {
    let table = name(table)?;
    let rows = catalog.rows_called(&table);
    Ok(rows.ok_or(Undeclared::Missing(table))?)
}
