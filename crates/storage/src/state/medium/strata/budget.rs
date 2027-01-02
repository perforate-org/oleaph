//! How many keys are moved at once.

use std::num::NonZeroUsize;

/// How many keys a step of [`Stratified::restrata`](super::Stratified::restrata) moves at most: one at
/// least.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget(NonZeroUsize);

impl Budget {
    /// A step's budget fit to be taken under the lock that entries apply
    /// under: some milliseconds of keys.
    pub const STEP: Self = match NonZeroUsize::new(1024) {
        Some(keys) => Self(keys),
        None => Self(NonZeroUsize::MIN),
    };

    /// How many [returning](super::Stratified::returning) keys are read at once: for
    /// memory to take them costs about as much however many they are.
    pub const APART: Self = match NonZeroUsize::new(1 << 14) {
        Some(keys) => Self(keys),
        None => Self(NonZeroUsize::MIN),
    };

    /// `keys` keys a step.
    #[must_use]
    pub const fn new(keys: NonZeroUsize) -> Self {
        Self(keys)
    }

    /// How many keys.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }
}
