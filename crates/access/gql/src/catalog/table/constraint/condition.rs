//! What each row of a table is to meet.

use oleaph_codec::{DecodeError, Reader};

use crate::catalog::name::Name;
use crate::catalog::source::Clause;
use crate::catalog::table::choice;

/// Which rows of a table are to keep to something that it says of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "SQL has no others")]
pub enum Binds {
    /// All of them.
    All,
    /// Those that are written from there on: nobody looked at the others.
    Written,
}

impl Binds {
    /// Each, in the place of its tag.
    const ALL: [Self; 2] = [Self::All, Self::Written];

    /// Appends it as a byte.
    pub(in crate::catalog::table) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::All => 0,
            Self::Written => 1,
        });
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        choice(reader, Self::ALL)
    }
}

/// Something that is not false of any row of a table: a row for which nobody
/// knows, as something is NULL, meets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    name: Name,
    says: Clause,
    binds: Binds,
}

impl Condition {
    /// The one called `name` that `says` something of the rows that it `binds`.
    pub(crate) const fn new(name: Name, says: Clause, binds: Binds) -> Self {
        Self { name, says, binds }
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// It, called `name`.
    pub(in crate::catalog::table) fn called(&self, name: Name) -> Self {
        Self::new(name, self.says.clone(), self.binds)
    }

    /// It, which `says` that.
    pub(crate) fn saying(&self, says: Clause) -> Self {
        Self::new(self.name.clone(), says, self.binds)
    }

    /// It, which `binds` those.
    pub(in crate::catalog::table) fn binding(&self, binds: Binds) -> Self {
        Self {
            binds,
            ..self.clone()
        }
    }

    /// The rows that keep to it.
    #[must_use]
    pub const fn binds(&self) -> Binds {
        self.binds
    }

    /// What it says.
    #[must_use]
    pub const fn says(&self) -> &Clause {
        &self.says
    }

    /// Appends `name | says | binds u8`.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        self.says.encode(out)?;
        self.binds.encode(out);
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = Name::decode(reader)?;
        let says = Clause::decode(reader)?;
        Ok(Self::new(name, says, Binds::decode(reader)?))
    }
}
