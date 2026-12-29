//! A machine that puts versions of apps with a key of its own: one that
//! builds what a Radicle node or a git server has, where no service signs
//! tokens for its jobs.
//!
//! Its token is a JSON Web Token as well, which it signs itself for each
//! thing it asks. What it says of its work is its own word: nobody else
//! vouches for it.

use oleaph_crypto::{Classical, Principal, ResistantKey, SigningKey};

use crate::{Ask, Token, Work};

/// A machine that puts versions of apps, with its key and what it built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    key: SigningKey,
    public: ResistantKey,
    work: Work,
}

impl Machine {
    /// The one with this key, that built `work`.
    ///
    /// # Errors
    ///
    /// When a quantum computer breaks the key.
    pub fn new(key: SigningKey, work: Work) -> Result<Self, Classical> {
        let public = ResistantKey::new(key.verifying_key())?;
        Ok(Self { key, public, work })
    }

    /// Its public key as text, which a node has to be shown along with a token.
    #[must_use]
    pub fn key(&self) -> String {
        self.public.to_string()
    }

    /// The principal of its key, which a [`Publisher`](crate::Publisher) knows
    /// it by.
    #[must_use]
    pub fn principal(&self) -> Principal {
        Principal::of(self.public.key())
    }

    /// A token to ask `ask` with, signed at `now`, in seconds since 1970. No
    /// other may have the id `id`.
    #[must_use]
    pub fn token(&self, ask: &Ask, id: [u8; 16], now: u64) -> String {
        Token::own(&self.key, &self.work, ask.audience(), (id, now))
    }
}
