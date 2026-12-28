//! Which tables to follow.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::table::View;
use crate::wire::address::{Address, BadAddress};

/// A table of a database, and what of it to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    address: Address,
    table: String,
    view: View,
    publication: Option<String>,
}

/// Why a text names no [`Source`]s.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BadSources {
    /// It is laid out otherwise.
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    /// The address of one is none.
    #[error("{index}: {error}")]
    Address {
        /// The index it is for.
        index: String,
        /// What is wrong with it.
        error: BadAddress,
    },
}

/// A source as it is written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    postgres: String,
    table: String,
    columns: Option<Vec<String>>,
    #[serde(rename = "where")]
    condition: Option<String>,
    publication: Option<String>,
}

impl Source {
    /// The sources that `json` names, each by the index it is for:
    ///
    /// ```
    /// let sources = oleaph_follow::Source::read_all(r#"{
    ///     "goods": {
    ///         "postgres": "postgres://reader:secret@db.example/shop",
    ///         "table": "public.goods",
    ///         "columns": ["name", "price"],
    ///         "where": "NOT hidden"
    ///     }
    /// }"#)?;
    /// assert_eq!(sources["goods"].table(), "public.goods");
    /// # Ok::<_, oleaph_follow::BadSources>(())
    /// ```
    ///
    /// With `publication`, a publication that is there is used, and none is
    /// made.
    ///
    /// # Errors
    ///
    /// When it is laid out otherwise.
    pub fn read_all(json: &str) -> Result<BTreeMap<String, Self>, BadSources> {
        let written: BTreeMap<String, Written> = serde_json::from_str(json)?;
        let sources = written
            .into_iter()
            .map(|(index, written)| match written.postgres.parse() {
                Ok(address) => Ok((index, Self::new(address, written))),
                Err(error) => Err(BadSources::Address { index, error }),
            });
        sources.collect()
    }

    fn new(address: Address, written: Written) -> Self {
        Self {
            address,
            table: written.table,
            view: View {
                columns: written.columns,
                condition: written.condition,
            },
            publication: written.publication,
        }
    }

    /// The database it is in.
    #[must_use]
    pub const fn address(&self) -> &Address {
        &self.address
    }

    /// What it is called there.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    pub(crate) const fn view(&self) -> &View {
        &self.view
    }

    pub(crate) fn publication(&self) -> Option<&str> {
        self.publication.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::Source;

    #[test]
    fn a_source_reads_as_it_is_written() {
        let text = r#"{"a": {"postgres": "postgres://u@h", "table": "t", "columns": ["x"],
            "where": "x > 1", "publication": "p"}, "b": {"postgres": "postgres://u@h", "table": "s"}}"#;
        let sources = Source::read_all(text).unwrap();
        let (a, b) = (&sources["a"], &sources["b"]);
        assert_eq!((a.table(), a.publication()), ("t", Some("p")));
        assert_eq!(a.view().columns, Some(vec!["x".to_owned()]));
        assert_eq!(a.view().condition.as_deref(), Some("x > 1"));
        assert_eq!((b.table(), b.publication()), ("s", None));
        assert_eq!(b.address().to_string(), "u@h:5432/u");
    }

    #[test]
    fn what_is_written_otherwise_is_told() {
        let refused = |text: &str| Source::read_all(text).unwrap_err().to_string();
        let typo = refused(r#"{"a": {"postgres": "postgres://u@h", "table": "t", "wher": ""}}"#);
        assert!(typo.contains("wher"), "{typo}");
        let address = refused(r#"{"a": {"postgres": "postgres://h", "table": "t"}}"#);
        assert_eq!(address, "a: the address names no user");
    }
}
