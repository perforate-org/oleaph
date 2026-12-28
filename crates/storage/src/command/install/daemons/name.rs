//! How a daemon of a space is called.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::error::{Error, Result};

/// The name of a daemon, which tells it from others in its space.
///
/// ```
/// use oleaph_storage::DaemonName;
///
/// assert!("support-bot".parse::<DaemonName>().is_ok());
/// assert!("a}b".parse::<DaemonName>().is_err(), "a hash tag ends there");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DaemonName(Arc<str>);

/// A name that is not a [`DaemonName`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a daemon's name is 1 to 100 letters, digits, '-', '_' or '.', unlike {0:?}")]
pub struct BadDaemonName(String);

impl DaemonName {
    const LONGEST: usize = 100;

    /// Appends the name, length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, self.0.as_bytes()).map_err(Error::too_large)
    }

    /// Reads what [`DaemonName::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        name.parse().map_err(|_| DecodeError::Invalid)
    }
}

impl FromStr for DaemonName {
    type Err = BadDaemonName;

    fn from_str(name: &str) -> Result<Self, BadDaemonName> {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
        if (1..=Self::LONGEST).contains(&name.len()) && name.bytes().all(plain) {
            Ok(Self(name.into()))
        } else {
            Err(BadDaemonName(name.to_owned()))
        }
    }
}

impl fmt::Display for DaemonName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
