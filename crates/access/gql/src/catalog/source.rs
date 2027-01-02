//! Types and expressions as a catalog keeps them, and what is said by them of the
//! columns of a row: as GQL, which stays the same whatever becomes of the parser's
//! own form of it. And what tells a function from others, which are types as well.

use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use leaph_gql::ast::{Expr, ValueType};
use leaph_gql::format::{FormatError, FormatOptions, format_expr, format_value_type};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::{GqlError, Value, parser};
use leaph_gql_eval::postgres::eval_postgres_function;
use leaph_sql::type_name;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_data::PropertyId;

use super::name::{Name, TEMPORARY};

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

/// The text that comes next in `reader`.
pub(super) fn text<'b>(reader: &mut Reader<'b>) -> Result<&'b str, DecodeError> {
    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)
}

/// Something of the columns of a row: what a condition says, or what an index
/// goes by. All that keep it share it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clause(Arc<Said>);

/// What a [`Clause`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Said {
    /// It, in which each column of the row is a variable.
    says: Source<Expr>,
    /// The same, as whoever declared it wrote it.
    written: String,
    /// The columns that it reads, by the names that they are variables by.
    reads: Vec<(Name, PropertyId)>,
    /// The types of the space that it names.
    types: Vec<Name>,
}

impl Clause {
    /// The one that `says` something, `written` so in SQL, of the columns that it
    /// `reads`.
    pub(crate) fn new(says: Source<Expr>, written: String, reads: Vec<(Name, PropertyId)>) -> Self {
        Self(Arc::new(Said {
            says,
            written,
            reads,
            types: Vec::new(),
        }))
    }

    /// It, which names the types `types`.
    pub(crate) fn typed(self, types: Vec<Name>) -> Self {
        self.but(|said| said.types = types)
    }

    /// It, `written` so in SQL. What it says is still by what it was before.
    pub(crate) fn rewritten(&self, written: String) -> Self {
        self.clone().but(|said| said.written = written)
    }

    /// It, where the one column that it reads is that for `property`.
    pub(in crate::catalog) fn moved(&self, property: PropertyId) -> Self {
        self.clone().but(|said| {
            for (_, read) in &mut said.reads {
                *read = property;
            }
        })
    }

    /// It, once `change` is made to it.
    fn but(mut self, change: impl FnOnce(&mut Said)) -> Self {
        change(Arc::make_mut(&mut self.0));
        self
    }

    /// The types that it names.
    pub(crate) fn types(&self) -> &[Name] {
        &self.0.types
    }

    /// Whether it names the type called `name`.
    pub(in crate::catalog) fn is_typed_by(&self, name: &Name) -> bool {
        self.types().iter().any(|of| of.is_same(name))
    }

    /// It in SQL, as it was declared.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.0.written
    }

    /// The same where it stands for a column: within parentheses, unless it is a
    /// call.
    #[must_use]
    pub fn term(&self) -> String {
        if call(&self.0.written).is_some() {
            self.0.written.clone()
        } else {
            format!("({})", self.0.written)
        }
    }

    /// What a column of what it comes to is called: as the function that it calls,
    /// if it is a call.
    #[must_use]
    pub fn called(&self) -> &str {
        called(&self.0.written)
    }

    /// The columns that it reads, by their properties, in the order of the table.
    pub fn properties(&self) -> impl Iterator<Item = PropertyId> {
        self.0.reads.iter().map(|(_, property)| *property)
    }

    /// Whether it reads the column for `property`.
    pub(crate) fn has(&self, property: PropertyId) -> bool {
        self.properties().any(|read| read == property)
    }

    /// It, and what `bind` makes of the variable that each column is in it.
    pub(crate) fn over<T>(&self, mut bind: impl FnMut(&str) -> T) -> (&Expr, Vec<(PropertyId, T)>) {
        let reads = self.0.reads.iter();
        let reads = reads.map(|(name, property)| (*property, bind(name.as_str())));
        (&self.0.says, reads.collect())
    }

    /// Appends `says | written | reads u32 (name | property u16)* | types u32
    /// name*`.
    pub(in crate::catalog) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.0.says.encode(out)?;
        put_bytes(out, self.0.written.as_bytes())?;
        put_count(out, self.0.reads.len())?;
        for (name, property) in &self.0.reads {
            name.encode(out)?;
            out.extend_from_slice(&property.get().to_le_bytes());
        }
        put_count(out, self.0.types.len())?;
        self.0.types.iter().try_for_each(|of| of.encode(out))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let says = Source::decode(reader)?;
        let written = text(reader)?.to_owned();
        let reads = (0..reader.read::<u32>()?)
            .map(|_| Ok((Name::decode(reader)?, PropertyId::new(reader.read()?))));
        let reads = reads.collect::<Result<_, DecodeError>>()?;
        let types = (0..reader.read::<u32>()?).map(|_| Name::decode(reader));
        Ok(Self(Arc::new(Said {
            types: types.collect::<Result<_, _>>()?,
            reads,
            says,
            written,
        })))
    }
}

/// What a column of what `written` comes to is called.
pub(crate) fn called(written: &str) -> &str {
    call(written).unwrap_or("expr")
}

/// The function that `written` calls, without its schema, if it is a call and
/// nothing else.
fn call(written: &str) -> Option<&str> {
    let is_named = |letter: char| letter.is_alphanumeric() || letter == '_' || letter == '.';
    let called = written.trim_start_matches(is_named);
    if called.len() == written.len() || !called.starts_with('(') {
        return None;
    }
    let name = written.strip_suffix(called)?;
    let mut quoted = None;
    let mut depth = 0_usize;
    let end = called.find(|letter| {
        match (quoted, letter) {
            (Some(quote), _) if quote == letter => quoted = None,
            (None, '\'' | '"') => quoted = Some(letter),
            (None, '(') => depth = depth.saturating_add(1),
            (None, ')') => depth = depth.saturating_sub(1),
            (Some(_) | None, _) => {}
        }
        depth == 0
    });
    let is_whole = end.and_then(|end| called.get(end..)) == Some(")");
    is_whole.then(|| name.rsplit_once('.').map_or(name, |(_, own)| own))
}

/// What tells a function from all others: what it is called, and the types of the values
/// that it takes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Callee {
    name: Name,
    /// As `pg_catalog` writes them.
    takes: Vec<Box<str>>,
}

impl Callee {
    /// The function called `name` that takes values of the types `takes`; `None` when one
    /// of them has no name.
    pub(crate) fn new<'t>(
        name: Name,
        takes: impl IntoIterator<Item = &'t ValueType>,
    ) -> Option<Self> {
        let takes = takes.into_iter().map(|of| Some(type_name(of)?.into()));
        let takes = takes.collect::<Option<_>>()?;
        Some(Self { name, takes })
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// The types of what it takes, as `pg_catalog` writes them.
    #[must_use]
    pub fn takes(&self) -> &[Box<str>] {
        &self.takes
    }

    /// The one called `now` that takes the same.
    pub(crate) fn recalled(&self, now: Name) -> Self {
        Self {
            name: now,
            takes: self.takes.clone(),
        }
    }

    /// Appends `name | count u32 | text*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        put_count(out, self.takes.len())?;
        let mut takes = self.takes.iter();
        takes.try_for_each(|of| put_bytes(out, of.as_bytes()))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = Name::decode(reader)?;
        let takes = (0..reader.read::<u32>()?).map(|_| Ok(text(reader)?.into()));
        let takes = takes.collect::<Result<_, DecodeError>>()?;
        Ok(Self { name, takes })
    }
}

impl fmt::Display for Callee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", Quoted(&self.name), self.takes.join(","))
    }
}

/// `name` as a statement has to have it, with its schema if it says one.
pub(in crate::catalog) struct Quoted<'a>(&'a Name);

impl<'a> Quoted<'a> {
    /// `name` so.
    pub(in crate::catalog) const fn new(name: &'a Name) -> Self {
        Self(name)
    }
}

impl fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (schema, own) = self.0.halves();
        // Whoever has something there does without saying so.
        let schema = schema.filter(|schema| *schema != TEMPORARY);
        for (part, end) in schema
            .map(|schema| (schema, "."))
            .into_iter()
            .chain([(own, "")])
        {
            let text = Value::Text(part.to_owned());
            match eval_postgres_function(PostgresFunction::QuoteIdent, &[text]) {
                Ok(Value::Text(quoted)) => write!(f, "{quoted}{end}")?,
                // It takes any text.
                _ => write!(f, "{part}{end}")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::call;

    #[test]
    fn a_call_is_one_function_of_all_that_is_there() {
        for (written, name) in [
            ("lower(title)", "lower"),
            ("f()", "f"),
            ("a.b(c, ')', \")\", (d))", "b"),
            ("f('a)')", "f"),
        ] {
            assert_eq!(call(written), Some(name), "{written}");
        }
        for other in ["(a + b)", "a", "f(a) + g(b)", "f(a", "a + f(b)", "f(a) "] {
            assert_eq!(call(other), None, "{other}");
        }
    }
}
