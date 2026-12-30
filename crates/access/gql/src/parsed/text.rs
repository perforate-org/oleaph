//! What someone asks, as they wrote it.

mod typed;

use std::collections::BTreeMap;
use std::io;

use super::kept::Key;
use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use oleaph_codec::{DecodeError, Reader, put_bytes};

use self::typed::Types;
use super::said;
use crate::catalog::name::Path;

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
    words: String,
    path: Path,
    types: Types,
}

impl Key for Text {
    fn length(&self) -> usize {
        self.words.len()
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
/// What is added to the language of a text whose names are looked for elsewhere.
const ELSEWHERE: u8 = 0x80;
/// The same of one whose parameters have types that are said.
const TYPED: u8 = 0x40;

impl Text {
    /// `text`, which is GQL.
    #[must_use]
    pub fn gql(text: impl Into<String>) -> Self {
        Self {
            language: Language::Gql,
            words: text.into(),
            path: Path::default(),
            types: Types::default(),
        }
    }

    /// `text`, which is SQL.
    #[must_use]
    pub fn sql(text: impl Into<String>) -> Self {
        Self {
            language: Language::Sql,
            words: text.into(),
            path: Path::default(),
            types: Types::default(),
        }
    }

    /// `text`, which is SQL, and whose [`Answer`](crate::Answer) is to
    /// [count](crate::Answer::count) the rows of the table that it changes.
    #[must_use]
    pub fn counted(text: impl Into<String>) -> Self {
        Self {
            language: Language::Counted,
            words: text.into(),
            path: Path::default(),
            types: Types::default(),
        }
    }

    /// It, whose names are looked for in the schemas of `path` where they do not
    /// say theirs: in GQL a name is whole as it is.
    #[must_use]
    pub fn within(self, path: Path) -> Self {
        let path = if self.is_sql() { path } else { self.path };
        Self { path, ..self }
    }

    /// It, whose parameter `$1` is of the first of `types`, `$2` of the second and
    /// so on, where the client says one: in SQL what is asked may go by them. That one
    /// is a text says nothing.
    #[must_use]
    pub fn typed(self, types: impl IntoIterator<Item = Option<ValueType>>) -> Self {
        let types = if self.is_sql() {
            Types::new(types)
        } else {
            self.types
        };
        Self { types, ..self }
    }

    /// It, whose parameters are of the types of these `values`, unless some are
    /// said already.
    #[must_use]
    pub fn typed_by(self, values: &BTreeMap<String, Value>) -> Self {
        let types = if self.is_sql() && self.types.is_empty() {
            Types::of(values)
        } else {
            self.types
        };
        Self { types, ..self }
    }

    /// `words` in its language, whose names and parameters are as its own.
    pub(crate) fn saying(&self, words: impl Into<String>) -> Self {
        Self {
            language: self.language,
            words: words.into(),
            path: self.path.clone(),
            types: self.types.clone(),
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
    /// needs no [`USER`](crate::USER), nor what `leaph_sql::Setting` names: of
    /// these, that of the schema is where names are looked for, as `search_path`
    /// says it.
    #[must_use]
    pub fn may_ask_the_session(&self) -> bool {
        self.path != Path::default() || said::asks_the_session(&self.words)
    }

    /// It without its language.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.words
    }

    /// Where its names are looked for that do not say their schema.
    pub(crate) const fn path(&self) -> &Path {
        &self.path
    }

    /// The type of the parameter `name`, without its `$`, if that is said.
    pub(crate) fn type_of(&self, name: &str) -> Option<ValueType> {
        self.types.get(name)
    }

    /// The language.
    pub(crate) const fn language(&self) -> Language {
        self.language
    }

    /// Appends it: `language u8 | text | path | types`, 1 for GQL, 2 for SQL and 3 for
    /// SQL whose rows are counted. The path is there only when it is not the usual one,
    /// and 128 is added to the language then. So are the types of its parameters only
    /// when some are said, and 64 is added.
    ///
    /// # Errors
    ///
    /// When it is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let language = match self.language {
            Language::Gql => GQL,
            Language::Sql => SQL,
            Language::Counted => COUNTED,
        };
        let path = Some(&self.path).filter(|path| **path != Path::default());
        let types = Some(&self.types).filter(|types| !types.is_empty());
        let elsewhere = path.map_or(0, |_| ELSEWHERE);
        out.push(language | elsewhere | types.map_or(0, |_| TYPED));
        put_bytes(out, self.words.as_bytes())?;
        if let Some(path) = path {
            path.encode(out)?;
        }
        types.map_or(Ok(()), |types| types.encode(out))
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// [`DecodeError`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let make: fn(String) -> Self = match (tag & !(ELSEWHERE | TYPED), tag) {
            (GQL, GQL) => Self::gql,
            (SQL, _) => Self::sql,
            (COUNTED, _) => Self::counted,
            _ => return Err(DecodeError::Tag(tag)),
        };
        let text = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        let mut text = make(text.to_owned());
        if tag & ELSEWHERE != 0 {
            text.path = Path::decode(reader)?;
        }
        if tag & TYPED != 0 {
            text.types = Types::decode(reader)?;
        }
        Ok(text)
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
    use leaph_gql::ast::ValueType;
    use oleaph_codec::{DecodeError, Reader};

    use leaph_gql::Value;

    use super::{Text, numbered};
    use crate::catalog::name::Path;

    #[test]
    fn a_text_comes_back_in_its_language() {
        let sql = Text::sql("SELECT 1");
        assert_ne!(sql, Text::counted("SELECT 1"));
        let within = |text: Text| text.within(Path::of("shop"));
        assert_ne!(sql, within(sql.clone()));
        assert_eq!(within(Text::gql("RETURN 1")), Text::gql("RETURN 1"));
        let typed = |text: Text| text.typed([None, Some(ValueType::Date)]);
        assert_ne!(sql, typed(sql.clone()));
        assert_eq!(typed(sql.clone()).type_of("2"), Some(ValueType::Date));
        assert_eq!(typed(Text::gql("RETURN 1")), Text::gql("RETURN 1"));
        for text in [
            Text::gql("RETURN 1"),
            typed(sql.clone()),
            typed(within(Text::counted(""))),
            within(sql.clone()),
            within(Text::counted("")),
            sql,
            Text::sql(""),
            Text::counted(""),
        ] {
            let mut bytes = Vec::new();
            text.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Text::decode(&mut reader), Ok(text.clone()));
            assert_eq!(text.is_sql(), text.as_str() != "RETURN 1");
            reader.finish().unwrap();
        }
        let read = |bytes: &[u8]| Text::decode(&mut Reader::new(bytes));
        assert_eq!(read(&[4, 0, 0, 0, 0]), Err(DecodeError::Tag(4)));
        for tag in [0x81, 0x41] {
            assert_eq!(read(&[tag, 0, 0, 0, 0]), Err(DecodeError::Tag(tag)));
        }
        let broken = [1, 1, 0, 0, 0, 255];
        assert_eq!(read(&broken), Err(DecodeError::Invalid), "no UTF-8");
    }

    #[test]
    fn the_types_that_are_said_come_before_those_of_the_values() {
        let values = numbered([Value::Bool(true)]);
        let sql = || Text::sql("SELECT $1");
        let of = |text: Text| text.typed_by(&values).type_of("1");
        assert!(matches!(of(sql()), Some(ValueType::Bool { .. })));
        assert_eq!(
            of(sql().typed([Some(ValueType::Date)])),
            Some(ValueType::Date)
        );
        assert_eq!(of(Text::gql("RETURN $1")), None);
    }

    #[test]
    fn a_text_whose_path_is_not_the_usual_one_asks_what_it_is() {
        let plain = Text::sql("SELECT 1");
        assert!(!plain.may_ask_the_session());
        assert!(plain.within(Path::of("shop")).may_ask_the_session());
        assert!(Text::sql("SELECT version()").may_ask_the_session());
    }
}
