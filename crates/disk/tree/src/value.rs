//! Values read, and changed, a part at a time.

use crate::TreeError;
use crate::payload::Chain;
use crate::space::Source;
use crate::tally::{Life, Standing, Upkeep};

/// The value of a key, read as far as it is asked for: a long one lies in
/// pages one after another, and its first bytes cost no read of the rest.
#[derive(Debug)]
pub struct Value<'t> {
    space: &'t dyn Source,
    chain: Chain,
}

impl<'t> Value<'t> {
    pub(crate) fn new(space: &'t dyn Source, chain: Chain) -> Self {
        Self { space, chain }
    }

    /// How many bytes it has.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.chain.len()
    }

    /// Whether it has none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Its first `count` bytes, or all of them if it has fewer.
    ///
    /// # Errors
    ///
    /// When a page cannot be read or does not decode.
    pub fn front(&mut self, count: usize) -> Result<&[u8], TreeError> {
        self.chain.read(self.space, count)
    }

    /// All of its bytes.
    ///
    /// # Errors
    ///
    /// When a page cannot be read or does not decode.
    pub fn into_bytes(self) -> Result<Vec<u8>, TreeError> {
        self.chain.into_bytes(self.space)
    }
}

/// What [`Tree::update`](crate::Tree::update) makes of a value: other bytes
/// in place of its first ones. The pages that hold the rest of a long value
/// are neither read nor written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    first: usize,
    put: Vec<u8>,
    standing: Standing,
}

impl Change {
    /// `value` in place of all of it.
    #[must_use]
    pub const fn whole(value: Vec<u8>) -> Self {
        Self::front(usize::MAX, value)
    }

    /// `put` in place of its first `first` bytes, or of all if it has fewer.
    #[must_use]
    pub const fn front(first: usize, put: Vec<u8>) -> Self {
        Self {
            first,
            put,
            standing: Standing::PLAIN,
        }
    }

    /// The same, the entry being `life` with it: it is live unless this
    /// says otherwise.
    #[must_use]
    pub const fn being(mut self, life: Life) -> Self {
        self.standing = self.standing.living(life);
        self
    }

    /// The same, the entry being in need of `upkeep` with it: of none unless
    /// this says otherwise.
    #[must_use]
    pub const fn needing(mut self, upkeep: Upkeep) -> Self {
        self.standing = self.standing.needing(upkeep);
        self
    }

    /// How many bytes go and those in their place, and how the entry
    /// stands then.
    pub(crate) fn into_parts(self) -> ((usize, Vec<u8>), Standing) {
        ((self.first, self.put), self.standing)
    }
}
