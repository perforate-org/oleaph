//! What statements say of what is declared.

use leaph_sql::schema::{Comment, Commented};

use super::{TableChange, Unmade, name, refused};
use crate::catalog::Catalog;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::{Rows, Undeclared};

/// What `comment` says, and of what.
pub(super) fn made(comment: &Comment, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let subject = found(comment.on(), catalog)?;
    let text = comment.text().map(Into::into);
    Ok(TableChange::Remark(subject, text))
}

/// What `of` is in `catalog`.
pub(super) fn found(of: &Commented, catalog: &Catalog) -> Result<Subject, Unmade> {
    Ok(match of {
        Commented::Table(table) => Subject::Table(rows(table, catalog)?),
        Commented::Column { table, column } => {
            let column = name(column)?;
            let called = catalog.column_called(&name(table)?, &column);
            let Some((rows, property)) = called else {
                let _rows = rows(table, catalog)?;
                return Err(Undeclared::NoColumn(column).into());
            };
            Subject::Column(rows, property)
        }
        Commented::Constraint { table, name: rule } => {
            let (rows, rule) = (rows(table, catalog)?, name(rule)?);
            let is_there = catalog.table(rows).is_some_and(|kept| kept.keeps(&rule));
            if !is_there {
                return Err(Undeclared::NoKey(rule).into());
            }
            Subject::Rule(rows, rule)
        }
        Commented::Index(index) => {
            let index = name(index)?;
            let id = catalog.index_told(&index);
            Subject::Index(id.ok_or(Undeclared::NoIndex(index))?)
        }
        Commented::Sequence(sequence) => {
            let there = catalog.sequence(sequence);
            let called = there.and_then(|there| catalog.sequence_called(there));
            let Some(called) = called else {
                return Err(Undeclared::NoSequence(name(sequence)?).into());
            };
            Subject::Sequence(called.clone())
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
        _ => return Err(refused("something of this kind").into()),
    })
}

/// The rows of the table called `table`.
fn rows(table: &str, catalog: &Catalog) -> Result<Rows, Unmade> {
    let table = name(table)?;
    let rows = catalog.rows_called(&table);
    Ok(rows.ok_or(Undeclared::Missing(table))?)
}
