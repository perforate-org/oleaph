//! What an index is called.

use std::fmt;
use std::str::FromStr;

/// The name of an index: 1 to 63 lowercase ASCII letters, digits and
/// hyphens, starting with a letter and not ending with a hyphen.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IndexName(String);

/// Text that is no [`IndexName`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "an index name is 1 to 63 lowercase letters, digits and hyphens, \
     starting with a letter and not ending with a hyphen"
)]
pub struct BadIndexName;

impl IndexName {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for IndexName {
    type Err = BadIndexName;

    fn from_str(name: &str) -> Result<Self, BadIndexName> {
        if oleaph_storage::is_label(name.as_bytes()) {
            Ok(Self(name.to_owned()))
        } else {
            Err(BadIndexName)
        }
    }
}

impl fmt::Display for IndexName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
