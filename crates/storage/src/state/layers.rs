//! A state whose keys may lie in memory over pages or files: where they go, and
//! copies that share them.

use std::path::Path;

use super::{
    AnyMedium, Entered, Footprint, Gathered, Gathering, Gathers, Housing, InMemory, KvStateOn,
    Layering, PagedError, Restrata, Returning, Shelf, Shelved, Shelving, Stratified, Stretch,
};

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

    /// Whether its keys have pages ([`AnyMedium::has_pages`]).
    #[must_use]
    pub const fn has_pages(&self) -> bool {
        self.keys.has_pages()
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
            chance: self.chance,
            transit: self.transit.clone(),
            held: None,
            due: self.due.clone(),
            charges: self.charges.clone(),
        }
    }
}

impl<M: Stratified> KvStateOn<M> {
    /// How many bytes it holds in memory: see [`Stratified::in_memory`].
    pub fn in_memory(&self) -> InMemory {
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

    /// The keys that memory is to hold next by `layering`, to read without a
    /// lock on the state; see [`Stratified::returning`].
    pub fn returning(&mut self, layering: Layering<'_>) -> Option<Returning> {
        self.keys.returning(layering, self.version)
    }

    /// Has memory hold what was read of the keys [returning](Self::returning). What the state
    /// holds and how it reads do not change.
    pub fn enter(&mut self, stretch: Stretch) -> Entered {
        self.keys.enter(stretch)
    }
}

impl<M: Housing> Housing for KvStateOn<M> {
    fn house(&mut self, dir: &Path) -> Result<(), PagedError> {
        self.keys.house(dir)
    }

    fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        self.keys.extent(first, last)
    }

    fn shelving(&mut self) -> Option<Shelving> {
        self.keys.shelving()
    }

    fn shelved(&mut self, shelved: &Shelved) {
        self.keys.shelved(shelved);
    }

    fn tidy(&mut self, kept: &[&Shelf]) -> Result<(), PagedError> {
        self.keys.tidy(kept)
    }
}

impl<M: Gathers> Gathers for KvStateOn<M> {
    fn changed(&self) -> Footprint {
        self.keys.changed()
    }

    fn waiting(&self) -> usize {
        self.keys.waiting()
    }

    fn gathering(&self) -> Option<Gathering> {
        self.keys.gathering()
    }

    fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        self.keys.install(gathered)
    }
}
