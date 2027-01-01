//! What statements say of what is declared.

use leaph_sql::schema::{Comment, Commented};

use super::derived::refreshed;
use super::views::functions::meant;
use super::{TableChange, Unmade, name, refused, ruling};
use crate::catalog::Catalog;
use crate::catalog::name::PUBLIC;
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
            let rows = rows(table, catalog)?;
            let kept = catalog.table(rows);
            let found = kept.map(|kept| ruling((rows, kept), rule, catalog));
            let found = found.transpose()?;
            let found = found.filter(|called| kept.is_some_and(|kept| kept.keeps(called)));
            Subject::Rule(rows, found.ok_or(Undeclared::NoKey(name(rule)?))?)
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
        Commented::MaterializedView(view) => Subject::Table(refreshed::called(view, catalog)?),
        Commented::Type(of) => {
            let of = name(of)?;
            let called = catalog.enumerated(&of).map(|(called, _)| called.clone());
            Subject::Type(called.ok_or(Undeclared::NoType(of))?)
        }
        Commented::Domain(of) => {
            let of = name(of)?;
            let called = catalog.domains().get(&of).map(|(called, _)| called.clone());
            Subject::Type(called.ok_or(Undeclared::NoType(of))?)
        }
        Commented::Function(signature) => {
            let callee = meant(signature, catalog)??;
            if !catalog.functions().any(|(there, _)| *there == callee) {
                return Err(Undeclared::NoFunction(callee).into());
            }
            Subject::Function(callee)
        }
        Commented::Schema(schema) => {
            let schema = name(schema)?;
            if schema.as_str() == PUBLIC {
                return Ok(Subject::Schema(schema));
            }
            let called = catalog.schema(&schema).cloned();
            Subject::Schema(called.ok_or(Undeclared::NoSchema(schema))?)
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
