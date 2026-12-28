//! Who a call of an app is of.

use oleaph_codec::{DecodeError, Reader};

use crate::share::Share;

/// The key derivation context of a person's name.
const PERSON: &str = "oleaph 2026-12 person who calls an app";

/// The key derivation context of a person's number in a rollout.
const NUMBER: &str = "oleaph 2026-12 number of a person in a rollout";

/// Whom a call of an app is of, as far as the choice of the app's version
/// goes: a browser, a principal, or whatever else tells its calls apart. It
/// proves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Person([u8; 16]);

impl Person {
    /// The person that `name` tells apart from others.
    #[must_use]
    pub fn named(name: &[u8]) -> Self {
        let mut person = [0; 16];
        blake3::Hasher::new_derive_key(PERSON)
            .update(name)
            .finalize_xof()
            .fill(&mut person);
        Self(person)
    }

    /// The person that `name` tells, as someone says it who may leave it
    /// empty: nobody then.
    #[must_use]
    pub fn told(name: &[u8]) -> Option<Self> {
        (!name.is_empty()).then(|| Self::named(name))
    }

    /// The person's number, below [`Share::EVERYBODY`], in the rollout of `turn`.
    pub(crate) fn number(self, turn: u64) -> u16 {
        let mut drawn = [0; 8];
        blake3::Hasher::new_derive_key(NUMBER)
            .update(&turn.to_le_bytes())
            .update(&self.0)
            .finalize_xof()
            .fill(&mut drawn);
        // The remainder is below the divisor, which is not zero.
        u64::from_le_bytes(drawn)
            .checked_rem(u64::from(Share::EVERYBODY.hundredths()))
            .and_then(|number| u16::try_from(number).ok())
            .unwrap_or(0)
    }

    /// Appends the bytes that tell the person apart.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0);
    }

    /// Reads what [`Person::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }

    /// Appends `0` for no one, or `1 | person`.
    pub fn put(person: Option<Self>, out: &mut Vec<u8>) {
        match person {
            None => out.push(NO_ONE),
            Some(person) => {
                out.push(SOMEONE);
                person.encode(out);
            }
        }
    }

    /// Reads what [`Person::put`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            NO_ONE => Ok(None),
            SOMEONE => Self::decode(reader).map(Some),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The tag of no one.
const NO_ONE: u8 = 0;
/// The tag of a person.
const SOMEONE: u8 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_name_tells_nobody() {
        assert_eq!(Person::told(b""), None);
        assert_eq!(Person::told(b"a"), Some(Person::named(b"a")));
    }

    #[test]
    fn a_person_or_no_one_reads_as_it_is_written() {
        for person in [None, Some(Person::named(b"a")), Some(Person::named(b""))] {
            let mut out = Vec::new();
            Person::put(person, &mut out);
            let mut reader = Reader::new(&out);
            assert_eq!(Person::read(&mut reader), Ok(person));
            assert!(reader.finish().is_ok());
        }
        assert_eq!(
            Person::read(&mut Reader::new(&[2])),
            Err(DecodeError::Tag(2))
        );
    }
}
