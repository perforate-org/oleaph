//! What an index is called.

use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;

use super::IndexId;
use super::part::Part;
use crate::catalog::index::by::By;
use crate::catalog::name::Name;

/// A name that someone asked for an index by, and what goes with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Called {
    /// What tells it from all other names, also when it is another by then.
    number: IndexId,
    name: Name,
    /// How they said that what it goes by is to be read, which is the same by
    /// every name.
    by: By<Part>,
}

impl Called {
    /// `name`, told from all others by `number`, of an index that is read so
    /// `by` what it goes by.
    pub(super) const fn new(number: IndexId, name: Name, by: By<Part>) -> Self {
        Self { number, name, by }
    }

    /// What tells it from all others.
    pub(super) const fn number(&self) -> IndexId {
        self.number
    }

    /// The name.
    pub(super) const fn name(&self) -> &Name {
        &self.name
    }

    /// How what it goes by is to be read.
    pub(super) const fn by(&self) -> &By<Part> {
        &self.by
    }

    /// It, where the index keeps only those properties besides that `is_kept` says.
    pub(super) fn showing(&self, is_kept: impl Fn(PropertyId) -> bool) -> Self {
        Self {
            by: self.by.clone().showing(is_kept),
            ..self.clone()
        }
    }

    /// Appends `number u32 | name | by`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.number.get().to_le_bytes());
        self.name.encode(out)?;
        self.by.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(
            IndexId::decode(reader)?,
            Name::decode(reader)?,
            By::decode(reader)?,
        ))
    }
}
