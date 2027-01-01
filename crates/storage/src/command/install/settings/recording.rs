//! Whether a shard's replicas keep what each write changed, for whoever
//! copies the data elsewhere.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

/// Whether the replicas of a shard keep what each write changed, in order, on
/// their disks.
///
/// They keep it apart from the state, for a day at most. Installing this is
/// one command in the log, so every replica keeps it from the same place on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Recording {
    /// It is not kept: the default.
    #[default]
    Nothing,
    /// It is.
    Changes,
}

/// Text that names no [`Recording`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("changes are `kept` or `none`")]
pub struct BadRecording;

impl FromStr for Recording {
    type Err = BadRecording;

    fn from_str(name: &str) -> Result<Self, BadRecording> {
        match name {
            "none" => Ok(Self::Nothing),
            "kept" => Ok(Self::Changes),
            _ => Err(BadRecording),
        }
    }
}

/// `none` or `kept`.
impl fmt::Display for Recording {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Nothing => "none",
            Self::Changes => "kept",
        })
    }
}

/// The tag of [`Recording::Nothing`].
const NOTHING: u8 = 0;
/// The tag of [`Recording::Changes`].
const CHANGES: u8 = 1;

impl Recording {
    /// Appends its tag.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Nothing => NOTHING,
            Self::Changes => CHANGES,
        });
    }

    /// Reads what [`Recording::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            NOTHING => Ok(Self::Nothing),
            CHANGES => Ok(Self::Changes),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::Recording;

    #[test]
    fn it_reads_back_and_spells_itself() {
        for (recording, name) in [(Recording::Nothing, "none"), (Recording::Changes, "kept")] {
            let mut out = Vec::new();
            recording.encode(&mut out);
            assert_eq!(Recording::decode(&mut Reader::new(&out)), Ok(recording));
            assert_eq!(recording.to_string(), name);
            assert_eq!(name.parse(), Ok(recording));
        }
        assert_eq!(Recording::decode(&mut Reader::new(&[2])).ok(), None);
        assert_eq!("yes".parse::<Recording>().ok(), None);
    }
}
