//! A medium chosen as a shard runs, not as it is built: in memory or in
//! pages.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_tree::{Checkpointed as CheckpointedTree, Checkpoints, TreeError};

use super::medium::{Keys, Medium, Memory, MemoryRange, Record, Sure as _, Swept};
use super::paged::{Paged, PagedError, PagedRange};
use super::{Version, Versions};

/// Keys in [`Memory`] or in [`Paged`], whichever a shard was given.
///
/// It fails as [`Paged`] does; in memory it never fails. Splitting moves
/// the right half's keys into the medium it is given, of either kind.
#[derive(Debug)]
#[non_exhaustive]
pub enum AnyMedium {
    /// In memory.
    Memory(Memory),
    /// In pages on disk.
    Paged(Paged),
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
    fn from(paged: Paged) -> Self {
        Self::Paged(paged)
    }
}

impl AnyMedium {
    /// Moves every key at or after `at` from this medium into `into`, one
    /// key at a time: for media of two kinds.
    fn move_off(&mut self, at: &[u8], mut into: Self, newest: Version) -> Result<Self, PagedError> {
        let moved: Vec<(Vec<u8>, Versions)> = self
            .range(Bound::Included(at), Bound::Unbounded, newest)
            .map(|record| record.map(|(key, versions)| (key.into_owned(), versions.into_owned())))
            .collect::<Result<_, _>>()?;
        for (key, versions) in moved {
            into.write(key, newest, |kept| *kept = versions)?;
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

    fn versions(
        &self,
        key: &[u8],
        newest: Version,
    ) -> Result<Option<Cow<'_, Versions>>, PagedError> {
        match self {
            Self::Memory(memory) => Ok(memory.versions(key, newest).sure()),
            Self::Paged(paged) => paged.versions(key, newest),
        }
    }

    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> AnyRange<'a> {
        match self {
            Self::Memory(memory) => AnyRange::Memory(memory.range(start, end, newest)),
            Self::Paged(paged) => AnyRange::Paged(paged.range(start, end, newest)),
        }
    }

    fn count(&self) -> u64 {
        match self {
            Self::Memory(memory) => memory.count(),
            Self::Paged(paged) => paged.count(),
        }
    }
}

impl Medium for AnyMedium {
    fn write(
        &mut self,
        key: Vec<u8>,
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        match self {
            Self::Memory(memory) => {
                memory.write(key, newest, change).sure();
                Ok(())
            }
            Self::Paged(paged) => paged.write(key, newest, change),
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
            Self::Paged(paged) => paged.sweep(newest, sweep),
        }
    }

    fn split_off(&mut self, at: &[u8], into: Self, newest: Version) -> Result<Self, PagedError> {
        match (self, into) {
            (Self::Memory(memory), Self::Memory(into)) => {
                Ok(Self::Memory(memory.split_off(at, into, newest).sure()))
            }
            (Self::Paged(paged), Self::Paged(into)) => {
                Ok(Self::Paged(paged.split_off(at, into, newest)?))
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
            Self::Paged(paged) => paged.refill(keys, newest),
        }
    }

    fn checkpoints(&mut self) -> Option<Checkpoints<'_>> {
        match self {
            Self::Memory(memory) => memory.checkpoints(),
            Self::Paged(paged) => paged.checkpoints(),
        }
    }

    fn checkpointed(&self) -> Option<&[u8]> {
        match self {
            Self::Memory(memory) => memory.checkpointed(),
            Self::Paged(paged) => paged.checkpointed(),
        }
    }

    fn checkpointed_keys(&self) -> Result<Option<CheckpointedTree>, TreeError> {
        match self {
            Self::Memory(memory) => memory.checkpointed_keys(),
            Self::Paged(paged) => paged.checkpointed_keys(),
        }
    }
}

/// The keys of an [`AnyMedium`] between two bounds.
#[derive(Debug)]
#[non_exhaustive]
pub enum AnyRange<'a> {
    /// From memory.
    Memory(MemoryRange<'a>),
    /// From pages.
    Paged(PagedRange<'a>),
}

impl<'a> Iterator for AnyRange<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Memory(range) => range.next().map(|record| Ok(record.sure())),
            Self::Paged(range) => range.next(),
        }
    }
}
