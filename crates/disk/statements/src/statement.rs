//! What was asked, without the values in it.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::Language;
use crate::shape::shape;

/// A statement that was asked of a space, without the values in it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Statement {
    space: u64,
    language: Language,
    text: Box<str>,
}

impl Statement {
    /// What stands for all statements that there is no room for.
    pub(crate) const OTHERS: &'static str = "(others)";

    /// `text`, in `language`, that was asked of the space with the id `space`.
    pub(crate) fn of(space: u64, language: Language, text: &str) -> Self {
        Self {
            space,
            language,
            text: shape(language, text).into(),
        }
    }

    /// All in the language of this and of its space that there is no room for.
    pub(crate) fn others(&self) -> Self {
        Self {
            text: Self::OTHERS.into(),
            ..*self
        }
    }

    /// Whether it stands for all that there is no room for.
    pub(crate) fn is_others(&self) -> bool {
        *self.text == *Self::OTHERS
    }

    /// The id of the space that it was asked of.
    #[must_use]
    pub const fn space(&self) -> u64 {
        self.space
    }

    /// What it is in.
    #[must_use]
    pub const fn language(&self) -> Language {
        self.language
    }

    /// It, with a `?` for each value: `(others)` for all that there was no
    /// room for.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Appends it: `space u64, language u8, bytes(text)`.
    ///
    /// # Errors
    ///
    /// When it is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.space.to_le_bytes());
        out.push(self.language.tag());
        put_bytes(out, self.text.as_bytes())
    }

    /// Reads what [`Self::encode`] appended.
    ///
    /// # Errors
    ///
    /// When it is not that.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let space = reader.read()?;
        let tag = reader.read()?;
        let mut all = Language::ALL.into_iter();
        let language = all.find(|language| language.tag() == tag);
        Ok(Self {
            space,
            language: language.ok_or(DecodeError::Tag(tag))?,
            text: String::from_utf8_lossy(reader.bytes()?).into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Language, Statement};

    #[test]
    fn a_statement_reads_back_as_it_was_written() {
        for language in Language::ALL {
            let statement = Statement::of(7, language, "GET");
            assert_eq!(statement.text(), "GET");
            let mut bytes = Vec::new();
            statement.encode(&mut bytes).unwrap();
            assert_eq!(Statement::decode(&mut Reader::new(&bytes)), Ok(statement));
        }
        let mut bytes = Vec::new();
        let statement = Statement::of(7, Language::Sql, "SELECT 5");
        statement.encode(&mut bytes).unwrap();
        bytes[8] = 9;
        let read = Statement::decode(&mut Reader::new(&bytes));
        assert_eq!(read, Err(DecodeError::Tag(9)));
    }

    #[test]
    fn the_others_are_told_apart_by_space_and_language() {
        let one = Statement::of(7, Language::Sql, "SELECT 5");
        let others = one.others();
        assert_eq!(others.text(), "(others)");
        assert!(others.is_others() && !one.is_others());
        assert_eq!((others.space(), others.language()), (7, Language::Sql));
    }
}
