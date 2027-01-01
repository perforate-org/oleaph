//! The number that a format of an app's data goes by.

use std::fmt;
use std::str::FromStr;

/// The number of a format: that of the change which made it, and 1 for the
/// format from before every change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Format(u32);

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The text is no number of a [`Format`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the number of a format")]
#[non_exhaustive]
pub struct BadFormat;

impl FromStr for Format {
    type Err = BadFormat;

    fn from_str(text: &str) -> Result<Self, BadFormat> {
        match text.parse() {
            Ok(0) | Err(_) => Err(BadFormat),
            Ok(number) => Ok(Self(number)),
        }
    }
}

impl Format {
    /// The format of data that no change made.
    pub const FIRST: Self = Self(1);

    /// What stands for the format of a change whose number the app has yet to
    /// say. Nothing is read or written that such a change is of.
    pub const UNSAID: Self = Self(u32::MAX);

    /// The format that the change `number` made.
    #[must_use]
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{BadFormat, Format};

    #[test]
    fn a_format_goes_by_its_number() {
        let seventh = Format::new(7);
        assert_eq!((seventh.to_string(), seventh.get()), ("7".to_owned(), 7));
        assert_eq!("7".parse(), Ok(seventh));
        for bad in ["0", "-1", "x", ""] {
            assert_eq!(bad.parse::<Format>(), Err(BadFormat), "{bad}");
        }
    }
}
