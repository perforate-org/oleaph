//! Rows of a table as JSON documents.

pub(crate) mod key;
pub(crate) mod value;

use serde_json::value::RawValue;

use self::value::Kind;
use crate::trouble::Trouble;
use crate::wire::change::Cell;

/// The field that names a document.
const ID: &str = "id";

/// The columns of a row that a document shows, each with its value, or with
/// none where it did not change and is not told.
#[derive(Debug, Clone, Default)]
pub(crate) struct Row(Vec<(String, Option<Box<RawValue>>)>);

/// Whether a row tells all of its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Told {
    Whole,
    InPart,
}

impl Row {
    /// The row of `cells`, laid out as `columns`.
    pub(crate) fn new(columns: &[(String, Kind)], cells: &[Cell]) -> Self {
        let shown = columns
            .iter()
            .zip(cells)
            .filter(|((_, kind), _)| *kind != Kind::Hidden);
        let shown = shown.map(|((name, kind), cell)| {
            let value = match cell {
                Cell::Null => Some(RawValue::NULL.to_owned()),
                Cell::Unchanged => None,
                Cell::Text(text) => Some(kind.json(text)),
            };
            (name.clone(), value)
        });
        Self(shown.collect())
    }

    pub(crate) fn told(&self) -> Told {
        if self.0.iter().all(|(_, value)| value.is_some()) {
            Told::Whole
        } else {
            Told::InPart
        }
    }

    /// Takes from `before`, a row or a document that it was, what it does
    /// not tell itself.
    pub(crate) fn fill(&mut self, before: &Self) {
        for (name, value) in &mut self.0 {
            if value.is_none() {
                let same = before.0.iter().find(|(other, _)| other == name);
                *value = same.and_then(|(_, known)| known.clone());
            }
        }
    }

    /// The row that the document `json` was made of, but for what no
    /// document shows; none if it is no document.
    pub(crate) fn read(json: &str) -> Option<Self> {
        let fields: std::collections::BTreeMap<String, Box<RawValue>> =
            serde_json::from_str(json).ok()?;
        let fields = fields.into_iter().map(|(name, value)| (name, Some(value)));
        Some(Self(fields.collect()))
    }

    /// The document called `id` of this row. It has the row's columns, and an
    /// `id` where no column is called so.
    pub(crate) fn document(&self, id: &str) -> Result<String, Trouble> {
        let mut fields = Vec::new();
        if self.0.iter().all(|(name, _)| name != ID) {
            fields.push(format!("\"{ID}\":{}", serde_json::to_string(id)?));
        }
        for (name, value) in &self.0 {
            let value = value.as_ref().map_or("null", |value| value.get());
            fields.push(format!("{}:{value}", serde_json::to_string(name)?));
        }
        Ok(format!("{{{}}}", fields.join(",")))
    }
}

#[cfg(test)]
mod tests {
    use super::{Cell, Kind, Row, Told};

    fn columns(named: &[(&str, Kind)]) -> Vec<(String, Kind)> {
        named
            .iter()
            .map(|(name, kind)| ((*name).to_owned(), kind.clone()))
            .collect()
    }

    fn text(text: &str) -> Cell {
        Cell::Text(text.to_owned())
    }

    #[test]
    fn a_document_has_the_columns_that_show() {
        let columns = columns(&[
            ("n", Kind::Number),
            ("a\"b", Kind::Text),
            ("raw", Kind::Hidden),
            ("none", Kind::Text),
        ]);
        let cells = [text("1.50"), text("x"), text("\\x00"), Cell::Null];
        let row = Row::new(&columns, &cells);
        assert_eq!(row.told(), Told::Whole);
        assert_eq!(
            row.document("k\"").unwrap(),
            r#"{"id":"k\"","n":1.50,"a\"b":"x","none":null}"#
        );
    }

    #[test]
    fn a_column_called_id_is_the_id() {
        let row = Row::new(&columns(&[("id", Kind::Number)]), &[text("7")]);
        assert_eq!(row.document("7").unwrap(), r#"{"id":7}"#);
        assert_eq!(Row::default().document("7").unwrap(), r#"{"id":"7"}"#);
    }

    #[test]
    fn what_is_not_told_is_as_it_was() {
        let columns = columns(&[("a", Kind::Number), ("b", Kind::Text)]);
        let mut row = Row::new(&columns, &[text("2"), Cell::Unchanged]);
        assert_eq!(row.told(), Told::InPart);
        row.fill(&Row::read(r#"{"a":1}"#).unwrap());
        assert_eq!(row.told(), Told::InPart, "nor was it known");
        row.fill(&Row::read(r#"{"id":"x","a":1,"b":"long"}"#).unwrap());
        assert_eq!(row.told(), Told::Whole);
        assert_eq!(row.document("x").unwrap(), r#"{"id":"x","a":2,"b":"long"}"#);
        assert!(Row::read("[1]").is_none());
    }
}
