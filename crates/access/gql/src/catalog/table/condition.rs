//! What each row of a table is to meet.

use leaph_gql::ast::Expr;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_data::PropertyId;

use super::source::Source;
use crate::catalog::name::Name;

/// Something that is not false of any row of a table: a row for which nobody
/// knows, as something is NULL, meets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    name: Name,
    says: Clause,
}

/// What a condition says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clause {
    /// It, in which each column of the row is a variable.
    says: Source<Expr>,
    /// The same, as whoever declared it wrote it.
    written: String,
    /// The columns that it reads, by the names that they are variables by.
    reads: Vec<(Name, PropertyId)>,
}

impl Condition {
    /// The one called `name` that `says` something.
    pub(crate) const fn new(name: Name, says: Clause) -> Self {
        Self { name, says }
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// What it says.
    #[must_use]
    pub const fn says(&self) -> &Clause {
        &self.says
    }

    /// Appends `name | says`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_bytes(out, self.name.as_str().as_bytes())?;
        self.says.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = named(reader)?;
        let says = Clause::decode(reader)?;
        Ok(Self { name, says })
    }
}

impl Clause {
    /// The one that `says` something, `written` so in SQL, of the columns that it
    /// `reads`.
    pub(crate) const fn new(
        says: Source<Expr>,
        written: String,
        reads: Vec<(Name, PropertyId)>,
    ) -> Self {
        Self {
            says,
            written,
            reads,
        }
    }

    /// It in SQL, as it was declared.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// The columns that it reads, by their properties, in the order of the table.
    pub fn properties(&self) -> impl Iterator<Item = PropertyId> {
        self.reads.iter().map(|(_, property)| *property)
    }

    /// Whether it reads the column for `property`.
    pub(crate) fn has(&self, property: PropertyId) -> bool {
        self.properties().any(|read| read == property)
    }

    /// It, and what `bind` makes of the variable that each column is in it.
    pub(crate) fn over<T>(&self, mut bind: impl FnMut(&str) -> T) -> (&Expr, Vec<(PropertyId, T)>) {
        let reads = self.reads.iter();
        let reads = reads.map(|(name, property)| (*property, bind(name.as_str())));
        (&self.says, reads.collect())
    }

    /// Appends `says | written | reads u32 (name | property u16)*`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.says.encode(out)?;
        put_bytes(out, self.written.as_bytes())?;
        put_count(out, self.reads.len())?;
        for (name, property) in &self.reads {
            put_bytes(out, name.as_str().as_bytes())?;
            out.extend_from_slice(&property.get().to_le_bytes());
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let says = Source::decode(reader)?;
        let written = text(reader)?.to_owned();
        let reads = (0..reader.read::<u32>()?)
            .map(|_| Ok((named(reader)?, PropertyId::new(reader.read()?))));
        Ok(Self {
            reads: reads.collect::<Result<_, DecodeError>>()?,
            says,
            written,
        })
    }
}

fn text<'b>(reader: &mut Reader<'b>) -> Result<&'b str, DecodeError> {
    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)
}

fn named(reader: &mut Reader<'_>) -> Result<Name, DecodeError> {
    Name::new(text(reader)?).map_err(|_| DecodeError::Invalid)
}
