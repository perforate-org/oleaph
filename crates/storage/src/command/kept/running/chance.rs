//! What the random values that a call draws are made of.

use std::io;

use crate::command::call::{Call, Language};

/// What the random values that a call draws are made of, where it draws those
/// that nobody may know ahead: `crypto` of the web, `wasi:random/random`.
///
/// Whatever it is, every replica that runs the call as its shard applies it
/// finds the same.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Chance {
    /// The call alone, and the moment it runs at: whoever knows both can work
    /// them out. So does a call that no log orders, as it only reads or runs
    /// before its shards apply what it came to.
    #[default]
    Call,
    /// The call, and this, which nobody knew before the call had its place in
    /// the log of its shard.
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
