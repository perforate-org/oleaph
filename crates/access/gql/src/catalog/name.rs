//! What a label or a property is called.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};

/// The most bytes a name takes.
const LONGEST: usize = 255;

/// A name of a label or a property: 1 to 255 bytes of text, as written.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(Box<str>);

/// Text that is no name: empty, or longer than 255 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a name is 1 to 255 bytes long")]
#[non_exhaustive]
pub struct BadName;

impl Name {
    /// The name `text`.
    ///
    /// # Errors
    ///
    /// [`BadName`] when it is empty or too long.
    pub fn new(text: &str) -> Result<Self, BadName> {
        if (1..=LONGEST).contains(&text.len()) {
            Ok(Self(text.into()))
        } else {
            Err(BadName)
        }
    }

    /// What stands for a name where there is none for `number`.
    pub(super) fn numbered(number: u16) -> Self {
        Self(number.to_string().into())
    }

    /// Its text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name with its ASCII letters small, which it shares with those
    /// that SQL, where a name's case does not count, cannot tell from it.
    pub(super) fn folded(&self) -> Self {
        Self(self.0.to_ascii_lowercase().into())
    }

    /// Its first `most` bytes, or less where a character would be cut.
    pub(crate) fn begin(&self, most: usize) -> &str {
        let mut ends = (0..=most).rev();
        ends.find_map(|end| self.0.get(..end)).unwrap_or_default()
    }

    /// Whether SQL cannot tell it from `other`.
    pub(crate) const fn is_same(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }

    /// Appends its text.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_bytes(out, self.0.as_bytes())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        Self::new(text).map_err(|_| DecodeError::Invalid)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Name {
    type Err = BadName;

    fn from_str(text: &str) -> Result<Self, BadName> {
        Self::new(text)
    }
}

#[cfg(test)]
mod tests {
    use super::{BadName, Name};

    #[test]
    fn a_name_is_short_text() {
        let name: Name = "Person".parse().unwrap();
        assert_eq!(
            (name.as_str(), name.to_string().as_str()),
            ("Person", "Person")
        );
        assert_eq!(name.folded().as_str(), "person");
        assert!(Name::new(&"n".repeat(255)).is_ok(), "the longest");
        assert_eq!(Name::new(&"n".repeat(256)), Err(BadName));
        assert_eq!(Name::new(""), Err(BadName));
    }
}
