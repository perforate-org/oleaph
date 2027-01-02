//! A medium chosen as a shard runs, not as it is built: in memory, or in
//! pages with some spans in memory too.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_cow::Packed;
use oleaph_graph::Partitions;
use oleaph_tree::{Checkpointed as CheckpointedTree, TreeError};

use super::{
    Adopted, InMemory, Layering, Refresh, Refreshed, Restrata, Strata, StrataRange, Stratified,
};
use super::{Entered, Returning, Stretch};
use crate::state::medium::{
    Checkpoints, Depth, DueKey, Keeping, Keys, Laid, Medium, Memory, MemoryRange, Record,
    Sure as _, Swept,
};
use crate::state::{Footprint, History, Paged, PagedError, Version, Versions};

/// Keys in [`Memory`], or in pages with some spans in memory too, in
/// [`Strata`]: whichever a shard was given, or was moved to.
///
/// It fails as [`Paged`] does; in memory it never fails. Splitting moves
/// the right half's keys into the medium it is given, of either kind.
/// Keys in memory alone go into pages when [`Stratified::restrata`] is given
/// some: see [`Layering::with_pages`].
#[derive(Debug)]
#[non_exhaustive]
pub enum AnyMedium {
    /// In memory.
    Memory(Memory),
    /// In pages on disk, some spans in memory too.
    Strata(Box<Strata>),
}

impl Default for AnyMedium {
    fn default() -> Self {
        Self::Memory(Memory::default())
    }
}

impl From<Memory> for AnyMedium {
    fn from(memory: Memory) -> Self {
        Self::Memory(memory)
    }
}

impl From<Paged> for AnyMedium {
    /// Every key in pages.
    fn from(paged: Paged) -> Self {
        Self::Strata(Box::new(Strata::from(paged)))
    }
}

impl AnyMedium {
    /// Whether it has pages, which its snapshots are checkpoints of.
    #[must_use]
    pub const fn has_pages(&self) -> bool {
        matches!(self, Self::Strata(_))
    }

    /// A copy that shares its keys: it costs the same however many there
    /// are, and each copies only what the other changes after. A copy of
    /// keys in pages goes on in memory alone, and takes no checkpoint.
    #[must_use]
    pub fn share(&self) -> Self {
        match self {
            Self::Memory(memory) => Self::Memory(memory.clone()),
            Self::Strata(strata) => Self::Strata(Box::new(strata.share())),
        }
    }

    /// The same, for keys in memory alone; `None` for keys in pages, whose
    /// snapshot is a checkpoint of those.
    #[must_use]
    pub fn share_in_memory(&self) -> Option<Self> {
        match self {
            Self::Memory(_) => Some(self.share()),
            Self::Strata(_) => None,
        }
    }

    /// Moves every key at or after `at` from this medium into `into`, one
    /// key at a time: for media of two kinds.
    fn move_off(&mut self, at: &[u8], mut into: Self, newest: Version) -> Result<Self, PagedError> {
        let moved: Vec<(Vec<u8>, Versions)> = self
            .range(Bound::Included(at), Bound::Unbounded, Depth::whole(newest))
            .map(|record| record.map(|(key, versions)| (key.into_owned(), versions.into_owned())))
            .collect::<Result<_, _>>()?;
        for (key, versions) in moved {
            into.write(&key, newest, |kept| *kept = versions)?;
        }
        // What stays is what sweeping keeps: the keys before `at`.
        self.sweep(
            newest,
            |key, _| {
                if key < at { Swept::Same } else { Swept::Gone }
            },
        )?;
        Ok(into)
    }
}

impl Keys for AnyMedium {
    type Error = PagedError;
    type Range<'a> = AnyRange<'a>;

    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.versions(key, depth).sure()),
            Self::Strata(paged) => paged.versions(key, depth),
        }
    }

    fn versions_each<'a>(
        &'a self,
        keys: &Packed,
        depth: Depth,
        see: impl FnMut(usize, Option<History<'a>>),
    ) -> Result<(), PagedError> {
        match self {
            Self::Memory(memory) => {
                memory.versions_each(keys, depth, see).sure();
                Ok(())
            }
            Self::Strata(paged) => paged.versions_each(keys, depth, see),
        }
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> AnyRange<'a> {
        match self {
            Self::Memory(memory) => AnyRange::Memory(memory.walk(order, bounds, depth)),
            Self::Strata(paged) => AnyRange::Strata(paged.walk(order, bounds, depth)),
        }
    }

    fn keeping(&self) -> Keeping {
        match self {
            Self::Memory(memory) => memory.keeping(),
            Self::Strata(paged) => paged.keeping(),
        }
    }

    fn count(&self) -> u64 {
        match self {
            Self::Memory(memory) => memory.count(),
            Self::Strata(paged) => paged.count(),
        }
    }

    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> Result<u64, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.holding(start, end, newest).sure()),
            Self::Strata(paged) => paged.holding(start, end, newest),
        }
    }

    fn nth_holding(
        &self,
        start: Bound<&[u8]>,
        index: u64,
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.nth_holding(start, index, newest).sure()),
            Self::Strata(paged) => paged.nth_holding(start, index, newest),
        }
    }

    fn first_holding(
        &self,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.first_holding(order, bounds, newest).sure()),
            Self::Strata(paged) => paged.first_holding(order, bounds, newest),
        }
    }

    fn footprint(&self, newest: Version) -> Result<Footprint, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.footprint(newest).sure()),
            Self::Strata(paged) => paged.footprint(newest),
        }
    }

    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.reaching(bytes, newest).sure()),
            Self::Strata(paged) => paged.reaching(bytes, newest),
        }
    }
}

impl Medium for AnyMedium {
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        match self {
            Self::Memory(memory) => {
                memory.write(key, newest, change).sure();
                Ok(())
            }
            Self::Strata(paged) => paged.write(key, newest, change),
        }
    }

    fn set_all(
        &mut self,
        newest: Version,
        run: impl Iterator<Item = (Vec<u8>, Versions)>,
    ) -> Result<(), PagedError> {
        match self {
            Self::Memory(memory) => {
                memory.set_all(newest, run).sure();
                Ok(())
            }
            Self::Strata(paged) => paged.set_all(newest, run),
        }
    }

    fn overlay(
        &mut self,
        key: &[u8],
        row: (Version, Option<&[u8]>),
        told: impl FnOnce(Option<&[u8]>),
    ) -> Result<Laid, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.overlay(key, row, told).sure()),
            Self::Strata(paged) => paged.overlay(key, row, told),
        }
    }

    fn sweep(
        &mut self,
        newest: Version,
        sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
        match self {
            Self::Memory(memory) => {
                memory.sweep(newest, sweep).sure();
                Ok(())
            }
            Self::Strata(paged) => paged.sweep(newest, sweep),
        }
    }

    fn listed(&self) -> Result<Option<Vec<DueKey>>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.listed().sure()),
            Self::Strata(paged) => paged.listed(),
        }
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.sweep_key(key, newest, due, sweep).sure()),
            Self::Strata(paged) => paged.sweep_key(key, newest, due, sweep),
        }
    }

    fn split_off(&mut self, at: &[u8], into: Self, newest: Version) -> Result<Self, PagedError> {
        match (self, into) {
            (Self::Memory(memory), Self::Memory(into)) => {
                Ok(Self::Memory(memory.split_off(at, into, newest).sure()))
            }
            (Self::Strata(paged), Self::Strata(into)) => {
                Ok(Self::Strata(Box::new(paged.split_off(at, *into, newest)?)))
            }
            (this, into) => this.move_off(at, into, newest),
        }
    }

    fn refill(&mut self, keys: Memory, newest: Version) -> Result<(), PagedError> {
        match self {
            Self::Memory(memory) => {
                memory.refill(keys, newest).sure();
                Ok(())
            }
            Self::Strata(paged) => paged.refill(keys, newest),
        }
    }

    fn checkpoints(&mut self) -> Option<Checkpoints<'_>> {
        match self {
            Self::Memory(memory) => memory.checkpoints(),
            Self::Strata(paged) => paged.checkpoints(),
        }
    }

    fn refresh(&mut self) -> Option<Refresh> {
        match self {
            Self::Memory(memory) => memory.refresh(),
            Self::Strata(strata) => strata.refresh(),
        }
    }

    fn adopt(&mut self, refreshed: Refreshed) -> Result<Adopted, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.adopt(refreshed).sure()),
            Self::Strata(strata) => strata.adopt(refreshed),
        }
    }

    fn checkpointed(&self) -> Option<&[u8]> {
        match self {
            Self::Memory(memory) => memory.checkpointed(),
            Self::Strata(paged) => paged.checkpointed(),
        }
    }

    fn read_graph(&mut self) -> Result<Option<Partitions>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.read_graph().sure()),
            Self::Strata(paged) => paged.read_graph(),
        }
    }

    fn checkpointed_keys(&self) -> Result<Option<CheckpointedTree>, TreeError> {
        match self {
            Self::Memory(memory) => memory.checkpointed_keys(),
            Self::Strata(paged) => paged.checkpointed_keys(),
        }
    }
}

impl Stratified for AnyMedium {
    /// In memory, nothing moves until the keys are to have pages: until
    /// some go there, or they are too many for their room or to be
    /// written whole with each snapshot. Then they lie over the pages
    /// `layering` was given, all of them in memory at first, or stay as
    /// they are when it was given none: [`Restrata::Unpaged`].
    fn restrata(
        &mut self,
        layering: Layering<'_>,
        newest: Version,
    ) -> Result<Restrata, PagedError> {
        match self {
            Self::Strata(strata) => strata.restrata(layering, newest),
            Self::Memory(memory) => match layering.pages_for(memory.bytes()) {
                Ok(pages) => {
                    let strata = Strata::over(pages, std::mem::take(memory));
                    *self = Self::Strata(Box::new(strata));
                    Ok(Restrata::Going)
                }
                Err(stays) => Ok(stays),
            },
        }
    }

    fn returning(&mut self, layering: Layering<'_>, newest: Version) -> Option<Returning> {
        match self {
            Self::Memory(_) => None,
            Self::Strata(strata) => strata.returning(layering, newest),
        }
    }

    fn enter(&mut self, stretch: Stretch) -> Entered {
        match self {
            Self::Memory(_) => Entered::Stale,
            Self::Strata(strata) => strata.enter(stretch),
        }
    }

    fn in_memory(&self) -> InMemory {
        match self {
            Self::Memory(memory) => InMemory::new(memory.bytes(), 0),
            Self::Strata(strata) => strata.in_memory(),
        }
    }
}

/// The keys of an [`AnyMedium`] between two bounds.
#[derive(Debug)]
#[non_exhaustive]
pub enum AnyRange<'a> {
    /// From memory.
    Memory(MemoryRange<'a>),
    /// From pages, or memory for resident spans.
    Strata(StrataRange<'a>),
}

impl<'a> Iterator for AnyRange<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Memory(range) => range.next().map(|record| Ok(record.sure())),
            Self::Strata(range) => range.next(),
        }
    }
}
