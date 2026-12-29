//! Why a body is not installed.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::install::Exceeds;
use crate::error::{Error, Result};

/// Why a body may not be installed as an app's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unadmitted {
    /// It, or a module it holds, is larger than its space lets it be.
    #[error(transparent)]
    Exceeds(#[from] Exceeds),
    /// The process has no interpreter of its language.
    #[error("the process runs no procedures of the language")]
    Uninterpreted,
    /// It is not of its language, or breaks a rule of it, as this says.
    #[error("{0}")]
    Unfit(String),
}

/// The tag of [`Unadmitted::Exceeds`].
const EXCEEDS: u8 = 0;
/// The tag of [`Unadmitted::Uninterpreted`].
const UNINTERPRETED: u8 = 1;
/// The tag of [`Unadmitted::Unfit`].
const UNFIT: u8 = 2;

impl Unadmitted {
    /// Appends `0 | exceeds`, `1`, or `2 | says` with what it says length
    /// prefixed.
    ///
    /// # Errors
    ///
    /// When what it says is too long to prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Exceeds(exceeds) => {
                out.push(EXCEEDS);
                exceeds.encode(out);
            }
            Self::Uninterpreted => out.push(UNINTERPRETED),
            Self::Unfit(says) => {
                out.push(UNFIT);
                put_bytes(out, says.as_bytes()).map_err(Error::too_large)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Unadmitted::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            EXCEEDS => Ok(Self::Exceeds(Exceeds::decode(reader)?)),
            UNINTERPRETED => Ok(Self::Uninterpreted),
            UNFIT => {
                let says =
                    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
                Ok(Self::Unfit(says.to_owned()))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::Unadmitted;
    use crate::command::install::{Measure, Sizes};

    #[test]
    fn why_a_body_is_unadmitted_round_trips() {
        let small: Sizes = "body 1 code 1 functions 1 globals 1".parse().unwrap();
        let exceeds = small.admit(Measure::Code(2)).unwrap_err();
        for unadmitted in [
            Unadmitted::Exceeds(exceeds),
            Unadmitted::Uninterpreted,
            Unadmitted::Unfit("the body is not Wasm".to_owned()),
        ] {
            let mut out = Vec::new();
            unadmitted.encode(&mut out).unwrap();
            assert_eq!(Unadmitted::decode(&mut Reader::new(&out)), Ok(unadmitted));
        }
        assert!(Unadmitted::decode(&mut Reader::new(&[3])).is_err());
        assert!(Unadmitted::decode(&mut Reader::new(&[2, 1, 0, 0, 0, 0xFF])).is_err());
    }
}
