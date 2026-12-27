//! The number that an index goes by.

use std::fmt;

use oleaph_codec::{DecodeError, Reader};

/// The number of an index: none has it again, for the entries of one that
/// is gone may still be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IndexId(u32);

impl IndexId {
    /// The one with `number`.
    pub(in crate::catalog) const fn new(number: u32) -> Self {
        Self(number)
    }

    /// It as a number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Takes the bytes of one off the front of `reader`.
    pub(in crate::catalog) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }
}

impl fmt::Display for IndexId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
