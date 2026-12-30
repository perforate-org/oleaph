//! Copies of a state that share its keys.

use super::{AnyMedium, KvStateOn};

impl KvStateOn<AnyMedium> {
    /// A copy as it is now, that shares its keys ([`AnyMedium::share`]).
    /// The copy holds no version for a reader, and knows as this does which
    /// keys have versions to forget: it need not look at all of them.
    #[must_use]
    pub fn share(&self) -> Self {
        self.over(self.keys.share())
    }

    /// The same, for keys in memory alone
    /// ([`AnyMedium::share_in_memory`]).
    #[must_use]
    pub fn share_in_memory(&self) -> Option<Self> {
        Some(self.over(self.keys.share_in_memory()?))
    }

    /// A copy of all but its keys, over `keys`, a copy of them.
    fn over(&self, keys: AnyMedium) -> Self {
        Self {
            keys,
            version: self.version,
            lookback: self.lookback.clone(),
            clock: self.clock.clone(),
            locks: self.locks.clone(),
            procedures: self.procedures.clone(),
            transit: self.transit.clone(),
            held: None,
            due: self.due.clone(),
        }
    }
}
