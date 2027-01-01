//! What the random values that a call draws are made of.

use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::command::body::Access;
use crate::command::call::{Call, Language};

const CALL: u8 = 0;
const DRAWN: u8 = 1;
const MISSING: u8 = 2;

/// What the random values that a call draws are made of, where it draws those
/// that nobody may know ahead: `crypto` of the web, `wasi:random/random`.
///
/// Whatever it is, every replica that runs the call as its shard applies it
/// finds the same.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Chance {
    /// The call alone, and the moment it runs at: whoever knows both can work
    /// them out. So does a script, a try that nobody gets to see, and a call that
    /// writes across shards that trust no coordinator.
    #[default]
    Call,
    /// The call, and this, which nobody knew before the call had its place in
    /// the log of its shard; or, where it only reads, but who asks it.
    Drawn([u8; 32]),
    /// Nothing: the shard has yet to be asked for that. A call that draws any
    /// comes to nothing ([`Abort::Undrawn`](crate::Abort::Undrawn)).
    Missing,
}

impl Chance {
    /// One that nobody knew before now, drawn from the system: for whoever
    /// alone says what a call comes to, and tells the others.
    ///
    /// # Errors
    ///
    /// When the system has no random bytes.
    pub fn fresh() -> io::Result<Self> {
        let mut drawn = [0; 32];
        getrandom::fill(&mut drawn).map_err(io::Error::other)?;
        Ok(Self::Drawn(drawn))
    }

    /// What `call` draws of where the one that runs it alone answers it: a
    /// fresh one, if it may draw any.
    ///
    /// # Errors
    ///
    /// As [`Chance::fresh`].
    pub fn fresh_for(call: &Call) -> io::Result<Self> {
        match call.language() {
            Language::Wasm => Self::fresh(),
            Language::Lua => Ok(Self::Call),
        }
    }

    /// The same, chosen by whoever asks what `call` comes to: of the call alone,
    /// unless it only reads, which changes nothing and is answered to them alone.
    /// Of one that writes, they would choose what it writes.
    #[must_use]
    pub const fn chosen_for(self, call: &Call) -> Self {
        match call.access() {
            Access::Read => self,
            Access::Write => Self::Call,
        }
    }

    /// Appends `tag u8 | value [u8; 32]?`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Drawn(value) => {
                out.push(DRAWN);
                out.extend_from_slice(value);
            }
            Self::Call => out.push(CALL),
            Self::Missing => out.push(MISSING),
        }
    }

    /// Reads what [`Chance::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it did not write it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            CALL => Ok(Self::Call),
            MISSING => Ok(Self::Missing),
            DRAWN => Ok(Self::Drawn(reader.read()?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// It does not say what is drawn, which is to be known to the call alone.
impl std::fmt::Debug for Chance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Call => "Call",
            Self::Drawn(_) => "Drawn",
            Self::Missing => "Missing",
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::Chance;

    /// What is read of what `chance` is written as.
    fn read(chance: Chance) -> Result<Chance, DecodeError> {
        let mut written = Vec::new();
        chance.encode(&mut written);
        let mut reader = Reader::new(&written);
        let read = Chance::decode(&mut reader)?;
        reader.finish().map(|()| read)
    }

    #[test]
    fn each_reads_back() {
        for chance in [Chance::Call, Chance::Drawn([7; 32]), Chance::Missing] {
            assert_eq!(read(chance), Ok(chance));
        }
        assert!(Chance::decode(&mut Reader::new(&[3])).is_err(), "no tag");
    }
}
