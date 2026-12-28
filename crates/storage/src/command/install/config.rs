//! What an app's setup is told.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::error::{Error, Result};

/// What the setup of an app is told of the space it is installed in, as the
/// app reads it: JSON, for those of the SDKs. The default says nothing, as
/// when nobody said one.
///
/// Whoever installs the app says it before. It tells nothing to an app that
/// is set up already.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Config(Box<[u8]>);

/// The config is longer than [`Config::MOST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("the config of an app holds {} bytes at most", Config::MOST)]
pub struct BadConfig;

impl Config {
    /// The most bytes one holds: each shard of the space keeps it.
    pub const MOST: usize = 1 << 16;

    /// `bytes`, if they are not too many.
    ///
    /// # Errors
    ///
    /// When they are.
    pub fn new(bytes: impl Into<Box<[u8]>>) -> Result<Self, BadConfig> {
        let bytes = bytes.into();
        if bytes.len() > Self::MOST {
            return Err(BadConfig);
        }
        Ok(Self(bytes))
    }

    /// What it says.
    #[must_use]
    pub const fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// Appends it, length prefixed.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, &self.0).map_err(Error::too_large)
    }

    /// Reads what [`Config::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(reader.bytes()?).map_err(|_| DecodeError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{BadConfig, Config};

    //= docs/apps.md#set-an-app-up-once
    //# What differs from one space to another goes in a config, as JSON of up
    //# to 64 KiB.
    #[test]
    fn one_that_is_too_long_is_refused_and_does_not_decode() {
        let longest = Config::new(vec![b'1'; Config::MOST]).unwrap();
        let mut encoded = Vec::new();
        longest.encode(&mut encoded).unwrap();
        assert_eq!(Config::decode(&mut Reader::new(&encoded)), Ok(longest));

        let long = vec![b'1'; Config::MOST + 1];
        assert_eq!(Config::new(long.clone()), Err(BadConfig));
        let mut over = Vec::new();
        Config(long.into()).encode(&mut over).unwrap();
        assert!(Config::decode(&mut Reader::new(&over)).is_err());
    }

    #[test]
    fn it_is_empty_until_it_says_something() {
        let config = Config::new(*b"{\"currency\":\"JPY\"}").unwrap();
        assert_ne!(config, Config::default());
        assert_eq!(config.bytes(), b"{\"currency\":\"JPY\"}");
    }
}
