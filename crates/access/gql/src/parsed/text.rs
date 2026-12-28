//! What someone asks, as they wrote it.

use std::collections::BTreeMap;
use std::io;

use crate::kept::Key;
use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::said;

/// The text of a query, and the language it is in.
///
/// ```
/// use oleaph_gql::Text;
///
/// let query = Text::gql("MATCH (p:Person) RETURN p.name");
/// assert_ne!(query, Text::sql(query.as_str()));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Text {
    language: Language,
    text: String,
}

impl Key for Text {
    fn length(&self) -> usize {
        self.text.len()
    }
}

/// A language that queries are in. All of them ask the same graph and may
/// ask the same of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Language {
    /// ISO GQL, with what Cypher adds to it.
    Gql,
    /// SQL as `PostgreSQL` writes it, over a table for each label.
    Sql,
    /// The same, where a change to a table is asked how many rows it changed.
    Counted,
}

const GQL: u8 = 1;
const SQL: u8 = 2;
const COUNTED: u8 = 3;

impl Text {
    /// `text`, which is GQL.
    #[must_use]
    pub fn gql(text: impl Into<String>) -> Self {
        Self {
            language: Language::Gql,
            text: text.into(),
        }
    }

    /// `text`, which is SQL.
    #[must_use]
    pub fn sql(text: impl Into<String>) -> Self {
        Self {
            language: Language::Sql,
            text: text.into(),
        }
    }

    /// `text`, which is SQL, and whose [`Answer`](crate::Answer) is to
    /// [count](crate::Answer::count) the rows of the table that it changes.
    #[must_use]
    pub fn counted(text: impl Into<String>) -> Self {
        Self {
            language: Language::Counted,
            text: text.into(),
        }
    }

    /// Whether it is SQL.
    #[must_use]
    pub const fn is_sql(&self) -> bool {
        match self.language {
            Language::Sql | Language::Counted => true,
            Language::Gql => false,
        }
    }

    /// Whether it may ask about the session, as with `version()`: if not, it
    /// needs no [`USER`](crate::USER), nor what `leaph_sql::Setting` names.
    #[must_use]
    pub fn may_ask_the_session(&self) -> bool {
        said::asks_the_session(&self.text)
    }

    /// It without its language.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The language.
    pub(crate) const fn language(&self) -> Language {
        self.language
    }

    /// Appends it: `1 | 2 | 3 u8, bytes(text)`, 1 for GQL, 2 for SQL
    /// and 3 for SQL whose rows are counted.
    ///
    /// # Errors
    ///
    /// When it is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(match self.language {
            Language::Gql => GQL,
            Language::Sql => SQL,
            Language::Counted => COUNTED,
        });
        put_bytes(out, self.text.as_bytes())
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// [`DecodeError`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let language = match reader.read::<u8>()? {
            GQL => Language::Gql,
            SQL => Language::Sql,
            COUNTED => Language::Counted,
            tag => return Err(DecodeError::Tag(tag)),
        };
        let text = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        Ok(Self {
            language,
            text: text.to_owned(),
        })
    }
}

/// `values` as the parameters of a query in SQL: `$1` is the first.
#[must_use]
pub fn numbered(values: impl IntoIterator<Item = Value>) -> BTreeMap<String, Value> {
    let numbers = (1_u64..).map(|number| number.to_string());
    numbers.zip(values).collect()
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::Text;

    #[test]
    fn a_text_comes_back_in_its_language() {
        let sql = Text::sql("SELECT 1");
        assert_ne!(sql, Text::counted("SELECT 1"));
        for text in [Text::gql("RETURN 1"), sql, Text::sql(""), Text::counted("")] {
            let mut bytes = Vec::new();
            text.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Text::decode(&mut reader), Ok(text.clone()));
            assert_eq!(text.is_sql(), text.as_str() != "RETURN 1");
            reader.finish().unwrap();
        }
        let read = |bytes: &[u8]| Text::decode(&mut Reader::new(bytes));
        assert_eq!(read(&[4, 0, 0, 0, 0]), Err(DecodeError::Tag(4)));
        let broken = [1, 1, 0, 0, 0, 255];
        assert_eq!(read(&broken), Err(DecodeError::Invalid), "no UTF-8");
    }
}
