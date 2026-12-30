//! Where a medium is to keep its keys, and how it is told.

use std::num::NonZeroUsize;

use crate::span::Spans;
use crate::state::Version;
use crate::state::medium::{Medium, Paged};

/// Where a medium is to keep its keys, for [`Stratified::restrata`]: the
/// spans whose keys lie in pages alone, how much of the rest memory may
/// hold, and how many keys one step moves at most.
#[derive(Debug)]
pub struct Layering<'a> {
    paged: &'a Spans,
    budget: Budget,
    room: Room,
    beside: u64,
    pages: Option<Paged>,
}

/// How much memory a medium that keeps its keys in pages too may take for
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a room has a bound or none")]
pub enum Room {
    /// As much as all its keys take: they all come back into memory.
    All,
    /// This many bytes at most, as [`InMemory::total`] counts them. Past
    /// that, the keys not read of late leave it.
    Bytes(u64),
}

impl Room {
    /// Whether keys of `bytes` have room.
    #[must_use]
    pub const fn holds(self, bytes: u64) -> bool {
        match self {
            Self::All => true,
            Self::Bytes(most) => bytes <= most,
        }
    }

    /// How many bytes of the pages that keys were read from may stay in
    /// memory in it, to read others there. A key that is read often comes
    /// into memory by itself, for a fraction of its page: so the pages take
    /// the smaller part, which holds the branches above the keys.
    pub(super) const fn for_pages(self) -> u64 {
        match self {
            Self::All => 16 << 20,
            Self::Bytes(most) => most >> 2,
        }
    }
}

impl<'a> Layering<'a> {
    /// The bytes of keys from which a medium keeps them in pages beside
    /// memory, unless told otherwise: a snapshot of keys in memory alone
    /// writes them all, one of keys in pages too only those that changed.
    /// So many are written in about two seconds.
    pub const BESIDE: u64 = 256 << 20;

    /// The keys of `paged` in pages alone and the rest in memory,
    /// `budget` keys a step.
    #[must_use]
    pub const fn new(paged: &'a Spans, budget: Budget) -> Self {
        Self {
            paged,
            budget,
            room: Room::All,
            beside: Self::BESIDE,
            pages: None,
        }
    }

    /// The same, but memory holds no more than `room`.
    #[must_use]
    pub fn within(self, room: Room) -> Self {
        Self { room, ..self }
    }

    /// The same, with pages beside memory from `bytes` of keys on, in
    /// place of [`Self::BESIDE`].
    #[must_use]
    pub fn beside(self, bytes: u64) -> Self {
        Self {
            beside: bytes,
            ..self
        }
    }

    /// The same, with `pages`, which keep no key, for keys kept in memory
    /// alone to go into: see [`Strata::over`](super::Strata::over).
    #[must_use]
    pub fn with_pages(self, pages: Paged) -> Self {
        Self {
            pages: Some(pages),
            ..self
        }
    }

    /// The spans whose keys lie in pages alone.
    #[must_use]
    pub const fn paged(&self) -> &'a Spans {
        self.paged
    }

    /// How many keys a step moves at most.
    #[must_use]
    pub const fn budget(&self) -> Budget {
        self.budget
    }

    /// How much memory may hold.
    #[must_use]
    pub const fn room(&self) -> Room {
        self.room
    }

    /// The pages it was given, for keys in memory alone that take `bytes`.
    ///
    /// # Errors
    ///
    /// [`Restrata::Settled`] while such keys are to have no pages, and
    /// [`Restrata::Unpaged`] when it was given none.
    pub(super) fn pages_for(self, bytes: u64) -> Result<Paged, Restrata> {
        if self.paged.is_empty() && bytes <= self.beside && self.room.holds(bytes) {
            return Err(Restrata::Settled);
        }
        self.pages.ok_or(Restrata::Unpaged)
    }
}

/// How many keys a step of [`Stratified::restrata`] moves at most: one at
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

/// What a step of [`Stratified::restrata`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Restrata {
    /// Nothing: every key is where it goes.
    Settled,
    /// It moved keys; more steps may follow.
    Going,
    /// Some keys go into pages, and the medium has none: give it some
    /// with [`Layering::with_pages`].
    Unpaged,
    /// Many keys changed since the pages' last checkpoint, for the room
    /// there is or on the whole: have the pages take another, with which
    /// they need memory no more.
    Unsettled,
}

/// A medium that keeps its keys in memory, in pages, or some in both, and
/// moves them between the two.
pub trait Stratified: Medium {
    /// Moves keys a step towards where `layering` says they go, at most
    /// its budget of keys at a time. The keys it keeps and how they read
    /// do not change.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep a key; the keys stay where they were
    /// and read as they did.
    fn restrata(
        &mut self,
        layering: Layering<'_>,
        newest: Version,
    ) -> Result<Restrata, Self::Error>;

    /// What it holds in memory.
    fn in_memory(&self) -> InMemory;
}

/// How many bytes a medium holds in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InMemory {
    keys: u64,
    pages: u64,
}

impl InMemory {
    /// `keys` bytes of keys, and `pages` of pages.
    #[must_use]
    pub const fn new(keys: u64, pages: u64) -> Self {
        Self { keys, pages }
    }

    /// Of keys and what they hold, as [`Footprint`](crate::Footprint)
    /// counts them.
    #[must_use]
    pub const fn keys(self) -> u64 {
        self.keys
    }

    /// Of them, and of pages on disk kept to read others from.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.keys.saturating_add(self.pages)
    }
}
