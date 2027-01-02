//! What a client shows to say who it is.
//!
//! The clients of `PostgreSQL` and Redis can hand over a password, and cannot
//! sign. So whoever holds a key signs beforehand that they are to be let into
//! one database until some moment, and the client hands that over as its
//! password: a pass. Nothing about it is kept here, and any node checks it
//! by itself.
//!
//! Whoever has a pass is let in by it, so it is good for a while only, and
//! is taken over a connection alone that nobody else can read.

use std::io;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_codec::{Reader, put_bytes};
use oleaph_crypto::{Broken, Chain, Principal, Signature, SigningKey, Trust};
use oleaph_storage::Deadline;

/// What is signed first, so that no signature made for another purpose
/// passes for a pass's.
const DOMAIN: &[u8] = b"oleaph 2026-12 database pass";

/// How far ahead a pass may expire, at most.
pub const MOST_AHEAD: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Leave to connect to a database as someone.
///
/// Its text is `expiry u64 | chain | signature` in base64url, the expiry in
/// milliseconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pass {
    expiry: Deadline,
    chain: Chain,
    signature: Signature,
}

/// Why a pass lets nobody in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Invalid {
    /// It is none.
    #[error("the password is no pass")]
    Malformed,
    /// It was good until a moment that is past.
    #[error("the pass has expired")]
    Expired,
    /// It would be good for longer than [`MOST_AHEAD`].
    #[error("the pass expires more than seven days ahead")]
    Ahead,
    /// Its key does not speak for whom it says.
    #[error("the pass does not speak for whom it is of: {0}")]
    Broken(Broken),
    /// Nobody signed it, or for another database.
    #[error("the pass is not signed for this database")]
    Signature,
}

impl Invalid {
    /// What it comes to, without a word of what the client gave.
    #[must_use]
    pub const fn gist(self) -> &'static str {
        match self {
            Self::Malformed => "the password is no pass",
            Self::Expired => "the pass has expired",
            Self::Ahead => "the pass expires too far ahead",
            Self::Broken(_) => "the pass does not speak for whom it is of",
            Self::Signature => "the pass is not signed for this database",
        }
    }
}

impl Pass {
    /// Leave for whom `chain` speaks for to connect to `database` until
    /// `expiry`, signed by `session`, the key at its end.
    ///
    /// # Errors
    ///
    /// When the name of the database is too long to encode.
    pub fn sign(
        (chain, session): (Chain, &SigningKey),
        database: &str,
        expiry: Deadline,
    ) -> io::Result<Self> {
        // No more than is signed: what is finer could be changed on the way.
        let expiry = Deadline::from_millis(expiry.millis());
        Ok(Self {
            expiry,
            signature: session.sign(&message(chain.sender(), database, expiry)?),
            chain,
        })
    }

    /// What a client gives as its password.
    ///
    /// # Errors
    ///
    /// When a part of it is too long to encode.
    pub fn text(&self) -> io::Result<String> {
        let mut bytes = self.expiry.millis().to_le_bytes().to_vec();
        self.chain.encode(&mut bytes)?;
        self.signature.encode(&mut bytes)?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// The one that `text` is.
    ///
    /// # Errors
    ///
    /// When it is none: [`Invalid::Malformed`].
    pub fn read(text: &str) -> Result<Self, Invalid> {
        let bytes = URL_SAFE_NO_PAD.decode(text.trim());
        let bytes = bytes.map_err(|_| Invalid::Malformed)?;
        let mut reader = Reader::new(&bytes);
        let decoded = || {
            let pass = Self {
                expiry: Deadline::from_millis(reader.read()?),
                chain: Chain::decode(&mut reader)?,
                signature: Signature::decode(&mut reader)?,
            };
            reader.finish()?;
            Ok::<_, oleaph_codec::DecodeError>(pass)
        };
        decoded().map_err(|_| Invalid::Malformed)
    }

    /// Whom it lets into one of `databases` when it is `now`, as `trust`
    /// checks, and into which.
    ///
    /// # Errors
    ///
    /// When it lets nobody into any of them.
    pub fn holder<'database>(
        &self,
        databases: impl IntoIterator<Item = &'database str>,
        (now, trust): (Deadline, &Trust),
    ) -> Result<(Principal, &'database str), Invalid> {
        if self.expiry.has_passed(now) {
            return Err(Invalid::Expired);
        }
        if now.after(MOST_AHEAD).has_passed(self.expiry) {
            return Err(Invalid::Ahead);
        }
        let session = self.chain.session(now.nanos(), trust);
        let session = session.map_err(Invalid::Broken)?;
        let sender = self.chain.sender();
        let is_for = |database: &&str| {
            let message = message(sender, database, self.expiry);
            message.is_ok_and(|message| session.verify(&message, &self.signature))
        };
        let database = databases.into_iter().find(is_for);
        Ok((sender, database.ok_or(Invalid::Signature)?))
    }
}

/// The bytes that are signed to let `sender` into `database` until `expiry`: no one
/// else can show the pass as their own, and have its holder write as them.
fn message(sender: Principal, database: &str, expiry: Deadline) -> io::Result<Vec<u8>> {
    let mut message = DOMAIN.to_vec();
    put_bytes(&mut message, sender.as_bytes()).map_err(io::Error::other)?;
    put_bytes(&mut message, database.as_bytes()).map_err(io::Error::other)?;
    message.extend_from_slice(&expiry.millis().to_le_bytes());
    Ok(message)
}

#[cfg(test)]
mod tests;
