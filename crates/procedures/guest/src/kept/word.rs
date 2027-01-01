//! The words an app gives on whom a session key speaks for.

use std::time::Duration;

#[cfg(not(any(test, feature = "testing")))]
use crate::__bindings::oleaph::db::words as host;
use crate::__bindings::oleaph::db::words::Fault;
#[cfg(any(test, feature = "testing"))]
use crate::area::memory::words as host;
use crate::call::Update;

/// An app's word that a session key speaks for a person, to the apps of one
/// space that takes the app's sign-ins (`sign-ins`), until a time.
///
/// An app holds no secret key with which to sign people in: every replica of its
/// shard runs it. It gives its word instead, which the space it is for finds
/// among the app's keys, and whoever holds the session key signs their requests to
/// that space's apps. A procedure that gives words or takes them back declares
/// the prefix `\xFEword/`, or none at all, as an HTTP handler does.
///
/// Each session key has one word at most: who stays signed in longer has a word on
/// another key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a word says this much and no more: its name covers it all"
)]
pub struct Word {
    /// The space it is for: what comes before the `/` in what
    /// `GET /.well-known/oleaph-place` at its app's origin answers.
    pub audience: String,
    /// The person, by a number that the app drew at random for them and that space
    /// alone, so that no two spaces can tell that someone is the same. The space's
    /// apps know them by a principal made of it.
    pub person: [u8; 32],
    /// The session key, as `@oleaph/signer` and the other clients write it.
    pub key: Vec<u8>,
    /// When it ends, from the Unix epoch, in whole milliseconds: two days from now
    /// at most.
    pub until: Duration,
}

/// What an app takes a [`Word`] back by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WordId([u8; 32]);

/// Why the database refused to give a [`Word`], or to take it back: nothing was
/// written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NotGiven {
    /// The call does not declare the prefix `\xFEword/`.
    #[error("the call does not declare the prefix of the app's words")]
    Undeclared,
    /// The call may not write.
    #[error("the call runs as a query, which writes nothing")]
    ReadOnly,
    /// The audience names no space, or the key is none.
    #[error("the word is for no space, or on no key")]
    Malformed,
    /// It ends by now, or more than two days from now.
    #[error("a word ends from now on, and within two days")]
    Untimely,
    /// The app took this word back.
    #[error("the app took this word back")]
    Withdrawn,
}

impl Word {
    /// Gives the word: what to take it back by.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn give(self, _update: &mut Update<'_>) -> Result<WordId, NotGiven> {
        let id = host::give(&host::Word {
            audience: self.audience,
            person: self.person.to_vec(),
            key: self.key,
            until: u64::try_from(self.until.as_millis()).unwrap_or(u64::MAX),
        })?;
        id.try_into().map(WordId).map_err(|_| NotGiven::Malformed)
    }
}

impl WordId {
    /// The word whose id has the bytes `bytes`, as [`WordId::as_bytes`] tells
    /// them.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Its bytes, for the app to keep.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Takes the word back, which the space it is for stops taking within
    /// seconds: whether the app had given it and it had not ended.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn withdraw(self, _update: &mut Update<'_>) -> Result<bool, NotGiven> {
        Ok(host::withdraw(&self.0)?)
    }
}

impl From<Fault> for NotGiven {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Undeclared => Self::Undeclared,
            Fault::ReadOnly => Self::ReadOnly,
            Fault::Malformed => Self::Malformed,
            Fault::Untimely => Self::Untimely,
            Fault::Withdrawn => Self::Withdrawn,
        }
    }
}
