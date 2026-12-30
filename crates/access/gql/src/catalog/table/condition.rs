//! What each row of a table is to meet.

use oleaph_codec::{DecodeError, Reader};

use crate::catalog::name::Name;
use crate::catalog::source::Clause;

/// Something that is not false of any row of a table: a row for which nobody
/// knows, as something is NULL, meets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    name: Name,
    says: Clause,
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

    /// It, called `name`.
    pub(super) fn called(&self, name: Name) -> Self {
        let says = self.says.clone();
        Self { name, says }
    }

    /// It, which `says` that.
    pub(crate) fn saying(&self, says: Clause) -> Self {
        let name = self.name.clone();
        Self { name, says }
    }

    /// What it says.
    #[must_use]
    pub const fn says(&self) -> &Clause {
        &self.says
    }

    /// Appends `name | says`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        self.says.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = Name::decode(reader)?;
        let says = Clause::decode(reader)?;
        Ok(Self { name, says })
    }
}
