//! The numbers that the app keeps what accounts have by.

use std::ops::Range;

/// An account, by a number that nobody but the app is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Account(Vec<u8>);

impl Account {
    /// The account whose number has the bytes `number`.
    pub(crate) const fn new(number: Vec<u8>) -> Self {
        Self(number)
    }

    /// The bytes of its number.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        self.0.clone()
    }

    /// Bytes after those of its number, and before those of the next that is as
    /// long.
    pub(crate) fn after(&self) -> Vec<u8> {
        [self.0.as_slice(), &[0]].concat()
    }

    /// The keys of maps in which its number comes before something else.
    pub(crate) fn all(&self) -> Range<(Vec<u8>, Vec<u8>)> {
        (self.bytes(), Vec::new())..(self.after(), Vec::new())
    }
}
