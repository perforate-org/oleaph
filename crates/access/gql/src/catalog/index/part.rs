//! What indexes go by.

use std::borrow::Cow;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::{PropertyId, Record};

use crate::catalog::index::by::{By, Parted, Sorted};
use crate::catalog::source::Clause;

/// Why a value cannot be told of by an index: it is not finite, or is of a
/// kind that has no order. A vertex of the index may not have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an index cannot order the value")]
#[non_exhaustive]
pub struct Unordered;

/// What an index has the values of, one after another.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "it is kept, or computed")]
pub enum Part {
    /// What is kept under a property.
    Property(PropertyId),
    /// What something comes to for the properties that it reads.
    Computed(Clause),
}

impl From<PropertyId> for Part {
    fn from(property: PropertyId) -> Self {
        Self::Property(property)
    }
}

impl From<PropertyId> for Sorted<Part> {
    fn from(property: PropertyId) -> Self {
        Part::from(property).into()
    }
}

impl From<PropertyId> for By<Part> {
    fn from(property: PropertyId) -> Self {
        Part::from(property).into()
    }
}

impl From<By> for By<Part> {
    fn from(by: By) -> Self {
        Self::over(&by, |property| Part::Property(*property))
    }
}

impl Part {
    /// The property, unless it is computed.
    #[must_use]
    pub const fn property(&self) -> Option<PropertyId> {
        match self {
            Self::Property(property) => Some(*property),
            Self::Computed(_) => None,
        }
    }

    /// What is computed, if it is.
    pub(super) const fn clause(&self) -> Option<&Clause> {
        match self {
            Self::Property(_) => None,
            Self::Computed(clause) => Some(clause),
        }
    }

    /// The properties that say what it is.
    pub(super) fn properties(&self) -> Vec<PropertyId> {
        match self {
            Self::Property(one) => vec![*one],
            Self::Computed(clause) => clause.properties().collect(),
        }
    }

    /// What it is of `record`, as values are kept; `None` for NULL.
    pub(super) fn kept<'r, R: Reckons + ?Sized>(
        &self,
        record: &'r Record,
        reckons: &R,
    ) -> Result<Option<Cow<'r, [u8]>>, R::Error> {
        match self {
            Self::Property(property) => Ok(record.get(*property).map(Cow::Borrowed)),
            Self::Computed(clause) => {
                let value = reckons.value(clause, record)?;
                if value == Value::Null {
                    return Ok(None);
                }
                let bytes = value.to_binary_bytes();
                let bytes = bytes.map_err(|_| R::Error::from(Unordered))?;
                Ok(Some(Cow::Owned(bytes)))
            }
        }
    }
}

impl Parted for Part {
    fn is(&self, property: PropertyId) -> bool {
        self.property() == Some(property)
    }

    /// Appends `0 u8 | property u16`, or `1 u8 | clause`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self {
            Self::Property(property) => {
                out.push(0);
                property.encode(out)
            }
            Self::Computed(clause) => {
                out.push(1);
                clause.encode(out)
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Parted::decode(reader).map(Self::Property),
            1 => Clause::decode(reader).map(Self::Computed),
            _ => Err(DecodeError::Invalid),
        }
    }
}

/// Whoever knows what clauses come to.
pub(crate) trait Reckons {
    /// Why they do not, or an index cannot tell of it.
    type Error: From<Unordered>;

    /// What `clause` comes to for what keeps `record`.
    fn value(&self, clause: &Clause, record: &Record) -> Result<Value, Self::Error>;
}

/// What an index has of what carries its label: by what, and of which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extent {
    by: By<Part>,
    /// Only of what this is true of.
    only: Option<Clause>,
}

impl<B: Into<By<Part>>> From<B> for Extent {
    fn from(by: B) -> Self {
        Self {
            by: by.into(),
            only: None,
        }
    }
}

impl Extent {
    /// It, `only` of what that is true of, if anything.
    #[must_use]
    pub fn only(self, only: Option<Clause>) -> Self {
        Self { only, ..self }
    }

    /// What it goes by, and of what it is only.
    pub(super) fn parts(self) -> (By<Part>, Option<Clause>) {
        (self.by, self.only)
    }

    /// Whether `by` and `only` say the same.
    pub(super) fn is(&self, by: &By<Part>, only: Option<&Clause>) -> bool {
        self.by.is_like(by) && self.only.as_ref() == only
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use leaph_gql::Value;
    use oleaph_data::{PropertyId, Record};

    use super::{Part, Reckons, Unordered};
    use crate::catalog::index::by::By;
    use crate::catalog::source::Clause;

    #[test]
    fn an_index_keeps_nothing_beside_that_it_goes_by() {
        let [one, two] = [1, 2].map(PropertyId::new);
        let by = By::<Part>::from(one);
        assert!(by.clone().keeping([one]).is_err());
        assert!(by.keeping([two]).is_ok());
    }

    /// Whoever knows of no clause.
    pub(crate) struct Nothing;

    impl Reckons for Nothing {
        type Error = Unordered;

        fn value(&self, _: &Clause, _: &Record) -> Result<Value, Unordered> {
            Err(Unordered)
        }
    }
}
