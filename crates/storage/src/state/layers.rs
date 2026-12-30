//! A state whose keys may lie in memory over pages: where they go, and copies
//! that share them.

use super::{AnyMedium, KvStateOn, Layering, Restrata, Stratified};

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

impl<M: Stratified> KvStateOn<M> {
    /// How many bytes of keys it holds in memory, as
    /// [`Footprint`](super::Footprint) counts them.
    pub fn in_memory(&self) -> u64 {
        self.keys.in_memory()
    }

    /// Moves keys a step towards where `layering` says they go; see
    /// [`Stratified::restrata`]. What the state holds and how it reads do
    /// not change.
    ///
    /// # Errors
    ///
    /// When the medium fails; the keys then read as they did.
    pub fn restrata(&mut self, layering: Layering<'_>) -> Result<Restrata, M::Error> {
        self.keys.restrata(layering, self.version)
    }
}
