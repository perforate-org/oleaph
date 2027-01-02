//! What computes a model.

pub(crate) mod cpu;
#[cfg(gpu)]
pub(crate) mod gpu;

use crate::{Digest, Sampling, Token};

/// A place for a text in an engine, from 0 on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Place(usize);

impl Place {
    /// The place `number`.
    #[must_use]
    pub const fn new(number: usize) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn number(self) -> usize {
        self.0
    }
}

/// More of a text, to be read after what was read of it before.
#[derive(Debug, Clone, Copy)]
pub struct Part<'a> {
    place: Place,
    tokens: &'a [Token],
    picks: usize,
    sampling: Sampling,
}

impl<'a> Part<'a> {
    /// The `tokens` that follow in the text at `place`. After each of the last
    /// `picks` of them the next token is picked, with `sampling`.
    #[must_use]
    pub const fn new(place: Place, tokens: &'a [Token], picks: usize, sampling: Sampling) -> Self {
        Self {
            place,
            tokens,
            picks,
            sampling,
        }
    }

    /// Where the text is.
    #[must_use]
    pub const fn place(&self) -> Place {
        self.place
    }

    /// What follows in it.
    #[must_use]
    pub const fn tokens(&self) -> &'a [Token] {
        self.tokens
    }

    /// Whether a token is picked after the one `at` of its tokens.
    #[must_use]
    pub const fn picks(&self, at: usize) -> bool {
        at.saturating_add(self.picks) >= self.tokens.len()
    }

    /// How a token is picked.
    #[must_use]
    pub const fn sampling(&self) -> Sampling {
        self.sampling
    }
}

/// An engine could not read.
#[derive(Debug, Clone, thiserror::Error)]
#[error("the model could not be computed: {0}")]
pub struct Failed(String);

impl Failed {
    /// Because of `why`.
    #[must_use]
    pub const fn new(why: String) -> Self {
        Self(why)
    }
}

/// Computes a model for many texts at once, each at a place of its own. What a
/// text gives depends on nothing but the text: not on the engine, nor on what is
/// read with it or how it was cut into parts.
pub trait Engine {
    /// Which model it computes.
    fn model(&self) -> Digest;

    /// How many texts there is a place for.
    fn places(&self) -> usize;

    /// The most tokens that a text may have.
    fn context(&self) -> usize;

    /// How many tokens it is best given at once.
    fn batch(&self) -> usize;

    /// Whether the model knows `token`.
    fn knows(&self, token: Token) -> bool;

    /// Reads `parts`, of different places, and gives the tokens picked for each.
    /// Every token must be one that it [`knows`](Self::knows), and no text longer
    /// than its [`context`](Self::context).
    ///
    /// # Errors
    ///
    /// If the machine fails. What was read at any place is then lost.
    fn read(&mut self, parts: &[Part<'_>]) -> Result<Vec<Vec<Token>>, Failed>;

    /// Forgets all that was read at `place` after the first `length` tokens.
    fn keep(&mut self, place: Place, length: usize);

    /// The digest of all keys and values at `place`: whoever computes another
    /// number anywhere, or leaves something out, has another.
    ///
    /// # Errors
    ///
    /// If the machine fails.
    fn memory(&mut self, place: Place) -> Result<Digest, Failed>;
}
