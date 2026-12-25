//! Types and expressions as a catalog keeps them: as GQL, which stays the
//! same whatever becomes of the parser's own form of it.

use std::ops::Deref;

use leaph_gql::ast::{Expr, ValueType};
use leaph_gql::format::{FormatError, FormatOptions, format_expr, format_value_type};
use leaph_gql::{GqlError, Value, parser};
use leaph_gql_eval::cast::eval_cast_expr;
use leaph_gql_eval::store::{NotStored, store};
use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::catalog::layout::Fixed;

/// What GQL can say.
pub(crate) trait Spoken: Sized {
    /// Its text.
    fn text(&self) -> Result<String, FormatError>;
    /// What `text` says.
    fn of(text: &str) -> Result<Self, GqlError>;
}

impl Spoken for ValueType {
    fn text(&self) -> Result<String, FormatError> {
        format_value_type(self, &FormatOptions::default())
    }

    fn of(text: &str) -> Result<Self, GqlError> {
        parser::parse_value_type(text)
    }
}

impl Spoken for Expr {
    fn text(&self) -> Result<String, FormatError> {
        format_expr(self, &FormatOptions::default())
    }

    fn of(text: &str) -> Result<Self, GqlError> {
        parser::parse_expr(text)
    }
}

/// Something, and the text that says it. Two are equal when their texts are.
#[derive(Debug, Clone)]
pub(crate) struct Source<T> {
    text: String,
    says: T,
}

impl<T> PartialEq for Source<T> {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl<T> Eq for Source<T> {}

impl Source<ValueType> {
    /// What is kept of `value` where this is the type.
    pub(super) fn stored(&self, value: Value) -> Result<Value, NotStored> {
        store(value, &self.says)
    }

    /// What is kept of `value` once this is the type, which it was not when that
    /// was written: as `CAST` has it where it could not be written so.
    pub(super) fn converted(&self, value: Value) -> Result<Value, NotStored> {
        self.stored(value.clone()).or_else(|why| {
            let cast = eval_cast_expr(value, &self.says).map_err(|_| why)?;
            self.stored(cast)
        })
    }

    /// How many bytes its values take, if it is as many for each.
    pub(super) fn fixed(&self) -> Option<Fixed> {
        Fixed::of(&self.says)
    }

    /// Whether this is a type of numbers of which there are too few to leave
    /// some out.
    pub(super) const fn has_few(&self) -> bool {
        matches!(self.says, ValueType::Int16 { .. })
    }
}

impl<T> Deref for Source<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.says
    }
}

impl<T: Spoken> Source<T> {
    /// That of `says`; `None` when GQL has no text for it that is read as
    /// the same.
    pub(crate) fn new(says: &T) -> Option<Self> {
        let text = says.text().ok()?;
        let read = T::of(&text).ok()?;
        (read.text().ok()? == text).then_some(Self { text, says: read })
    }

    /// Appends its text.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_bytes(out, self.text.as_bytes())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        Ok(Self {
            says: T::of(text).map_err(|_| DecodeError::Invalid)?,
            text: text.to_owned(),
        })
    }
}
