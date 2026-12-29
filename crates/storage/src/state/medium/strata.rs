//! Keys kept in pages, some spans of them in memory too: a shard whose
//! operator moved spans of its keys between the two.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_graph::Partitions;
use oleaph_tree::{Checkpointed as CheckpointedTree, TreeError};

pub use self::any::{AnyMedium, AnyRange};
use super::{
    Checkpoints, Depth, Footprint, History, Keeping, Keys, Laid, Medium, Memory, MemoryRange,
    Paged, PagedError, PagedRange, Record, Shift, Sure as _, Swept, Version, Versions,
    reaching_of_all,
};
use crate::span::{End, Span, Spans};

mod any;

/// Where a medium is to keep its keys, for [`Stratified::restrata`]: the
/// spans whose keys go into pages, the rest into memory, and how many
/// keys one step moves at most.
#[derive(Debug)]
pub struct Layering<'a> {
    paged: &'a Spans,
    budget: Budget,
    pages: Option<Paged>,
}

impl<'a> Layering<'a> {
    /// The keys of `paged` into pages and the rest into memory, `budget`
    /// keys a step.
    #[must_use]
    pub const fn new(paged: &'a Spans, budget: Budget) -> Self {
        Self {
            paged,
            budget,
            pages: None,
        }
    }

    /// The same, with `pages`, which keep no key, for keys kept in memory
    /// alone to go into: see [`Strata::over`].
    #[must_use]
    pub fn with_pages(self, pages: Paged) -> Self {
        Self {
            pages: Some(pages),
            ..self
        }
    }

    /// The spans whose keys go into pages.
    #[must_use]
    pub const fn paged(&self) -> &'a Spans {
        self.paged
    }

    /// How many keys a step moves at most.
    #[must_use]
    pub const fn budget(&self) -> Budget {
        self.budget
    }

    /// The pages it was given, if any.
    pub(super) const fn take_pages(&mut self) -> Option<Paged> {
        self.pages.take()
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
}

/// A medium that keeps some spans of its keys in memory and the rest in
/// pages, and moves them between the two.
pub trait Stratified: Medium {
    /// Moves keys a step towards where `layering` says they go: the keys
    /// of its paged spans into pages, and the rest into memory, at most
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
}

/// Keys kept in pages, the keys of its resident spans in memory as well.
///
/// The keys of a resident span read and change in memory alone; the
/// pages take what changed when they are next checkpointed, so that a
/// checkpoint holds every key and a replica opened from one, which keeps
/// every key in pages until it is told otherwise, reads what it read.
/// [`Stratified::restrata`] moves spans in and out of memory a step at a
/// time, so that entries go on applying between steps.
#[derive(Debug)]
pub struct Strata {
    pages: Paged,
    memory: Memory,
    /// The spans whose keys are read from memory.
    resident: Spans,
    /// Resident keys whose versions the pages do not hold as they are.
    unsettled: Unsettled,
    /// How many keys the pages hold in resident spans: what their count
    /// counts and memory's counts too.
    shadowed: u64,
}

/// The resident keys whose versions the pages do not hold as they are:
/// these keys, and, while keys in memory alone are put in pages, every
/// one from a key on.
#[derive(Debug, Default)]
struct Unsettled {
    keys: BTreeSet<Vec<u8>>,
    from: Option<Vec<u8>>,
}

impl Unsettled {
    /// Notes that `key` changed in memory.
    fn mark(&mut self, key: &[u8]) {
        if self.from.as_deref().is_none_or(|from| key < from) {
            let _new = self.keys.insert(key.to_vec());
        }
    }
}

impl From<Paged> for Strata {
    /// Every key in pages, none in memory.
    fn from(pages: Paged) -> Self {
        Self {
            pages,
            memory: Memory::default(),
            resident: Spans::default(),
            unsettled: Unsettled::default(),
            shadowed: 0,
        }
    }
}

/// The bounds of the keys of `span`.
const fn bounds(span: &Span) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let end = match span.end() {
        End::Before(end) => Bound::Excluded(end.as_slice()),
        End::Unbounded => Bound::Unbounded,
    };
    (Bound::Included(span.start()), end)
}

/// The first key after `key`.
fn successor(key: &[u8]) -> Vec<u8> {
    [key, &[0]].concat()
}

/// The keys of `span` up to `last`, the last key a step moved, or all of
/// them when the step moved every key of the span there is.
fn reached(span: &Span, last: Option<&[u8]>) -> Span {
    last.and_then(|last| Span::new(span.start(), End::Before(successor(last))))
        .unwrap_or_else(|| span.clone())
}

/// What memory reads with: it keeps no version newer than the state's,
/// and reads every one it keeps whatever the newest.
const IN_MEMORY: Depth = Depth::whole(Version::ZERO);

/// `count`, as a count of keys.
fn counted(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

impl Strata {
    /// The keys `memory` keeps, all of them resident, over `pages`, which
    /// keep none: the pages take them a step at a time, as
    /// [`Stratified::restrata`] goes on, and all that are left when they are
    /// checkpointed.
    #[must_use]
    pub fn over(pages: Paged, memory: Memory) -> Self {
        Self {
            pages,
            memory,
            resident: Spans::from(Span::FULL),
            unsettled: Unsettled {
                keys: BTreeSet::new(),
                from: Some(Vec::new()),
            },
            shadowed: 0,
        }
    }

    /// The spans whose keys it keeps in memory.
    #[must_use]
    pub const fn resident(&self) -> &Spans {
        &self.resident
    }

    /// Notes what the pages did to a resident key.
    const fn shifted(&mut self, shift: Shift) {
        match shift {
            Shift::Came => self.shadowed = self.shadowed.saturating_add(1),
            Shift::Went => self.shadowed = self.shadowed.saturating_sub(1),
            Shift::Stayed => {}
        }
    }

    /// Has the pages hold the resident `key` as memory does.
    fn settle_key(&mut self, key: &[u8]) -> Result<(), PagedError> {
        let versions = self.memory.versions(key, IN_MEMORY).sure();
        let versions = versions.map(History::into_versions);
        let shift = self.pages.set(key, versions.as_deref())?;
        self.shifted(shift);
        Ok(())
    }

    /// Puts at most `budget` of the keys in memory alone into the pages.
    fn seed(&mut self, budget: usize) -> Result<(), PagedError> {
        let Some(from) = self.unsettled.from.take() else {
            return Ok(());
        };
        let mut seeded = 0_usize;
        let mut next = None;
        let mut failed = None;
        for record in self
            .memory
            .range(Bound::Included(&from), Bound::Unbounded, IN_MEMORY)
            .take(budget)
        {
            let (key, versions) = record.sure();
            match self.pages.set(&key, Some(&versions.into_versions())) {
                Ok(shift) => {
                    self.shadowed = self
                        .shadowed
                        .saturating_add(u64::from(shift == Shift::Came));
                }
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
            seeded = seeded.saturating_add(1);
            next = Some(successor(&key));
        }
        if let Some(error) = failed {
            self.unsettled.from = Some(next.unwrap_or(from));
            return Err(error);
        }
        self.unsettled.from = if seeded < budget { None } else { next };
        Ok(())
    }

    /// Has the pages hold every resident key as memory does.
    fn settle(&mut self) -> Result<(), PagedError> {
        self.seed(usize::MAX)?;
        while let Some(key) = self.unsettled.keys.first().cloned() {
            self.settle_key(&key)?;
            let _settled = self.unsettled.keys.remove(&key);
        }
        Ok(())
    }

    /// Leaves at most `budget` keys of `span`, which is resident, to the
    /// pages alone.
    fn evict(&mut self, span: &Span, budget: usize, newest: Version) -> Result<(), PagedError> {
        let (start, end) = bounds(span);
        let leaving: Vec<Vec<u8>> = self
            .memory
            .range(start, end, Depth::whole(newest))
            .take(budget)
            .map(|record| record.sure().0.into_owned())
            .collect();
        let region = reached(
            span,
            (leaving.len() >= budget)
                .then(|| leaving.last())
                .flatten()
                .map(Vec::as_slice),
        );
        let unsettled: Vec<Vec<u8>> = self
            .unsettled
            .keys
            .range::<[u8], _>(bounds(&region))
            .cloned()
            .collect();
        for key in unsettled {
            self.settle_key(&key)?;
            let _settled = self.unsettled.keys.remove(&key);
        }
        // The pages hold the region's keys as memory does: they read from
        // the pages from now on.
        for key in &leaving {
            let _left = self.memory.take(key);
        }
        self.shadowed = self.shadowed.saturating_sub(counted(leaving.len()));
        self.resident = self.resident.without(&Spans::from(region));
        Ok(())
    }

    /// Reads at most `budget` keys of `span`, which is not resident, into
    /// memory.
    fn load(&mut self, span: &Span, budget: usize, newest: Version) -> Result<(), PagedError> {
        let (start, end) = bounds(span);
        let loading: Vec<(Vec<u8>, Versions)> = self
            .pages
            .range(start, end, Depth::whole(newest))
            .take(budget)
            .map(|record| record.map(|(key, versions)| (key.into_owned(), versions.into_owned())))
            .collect::<Result<_, _>>()?;
        let last = (loading.len() >= budget)
            .then(|| loading.last().map(|(key, _)| key.clone()))
            .flatten();
        let region = reached(span, last.as_deref());
        self.shadowed = self.shadowed.saturating_add(counted(loading.len()));
        for (key, versions) in loading {
            self.memory.keep(&key, versions);
        }
        self.resident.insert(&region);
        Ok(())
    }
}

impl Keys for Strata {
    type Error = PagedError;
    type Range<'a> = StrataRange<'a>;

    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, PagedError> {
        if self.resident.contains(key) {
            Ok(self.memory.versions(key, depth).sure())
        } else {
            self.pages.versions(key, depth)
        }
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> StrataRange<'a> {
        StrataRange {
            strata: self,
            order,
            depth,
            pieces: pieces(&self.resident, start, end).into_iter(),
            current: None,
        }
    }

    fn first_holding(
        &self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        let mut pieces = pieces(&self.resident, start, end).into_iter();
        while let Some(Piece { keys, from }) = order.take(&mut pieces) {
            let within = bounds(&keys);
            let found = match from {
                Source::Memory => self.memory.first_holding(order, within, newest).sure(),
                Source::Pages => self.pages.first_holding(order, within, newest)?,
            };
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    fn keeping(&self) -> Keeping {
        Keeping::InPages
    }

    fn count(&self) -> u64 {
        self.pages
            .count()
            .saturating_sub(self.shadowed)
            .saturating_add(self.memory.count())
    }

    /// The pages' tally, less what they hold in resident spans, and what
    /// memory holds: it walks the resident keys alone.
    fn footprint(&self, newest: Version) -> Result<Footprint, PagedError> {
        let mut shadowed = Footprint::ZERO;
        for span in self.resident.iter() {
            let (start, end) = bounds(&span);
            for record in self.pages.range(start, end, Depth::whole(newest)) {
                let (key, versions) = record?;
                shadowed = shadowed.saturating_add(versions.footprint(&key));
            }
        }
        Ok(self
            .pages
            .footprint(newest)?
            .saturating_sub(shadowed)
            .saturating_add(self.memory.footprint(newest).sure()))
    }

    /// From the pages' tallies, when no span is resident; else it walks
    /// every key.
    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        if self.resident.is_empty() {
            return self.pages.reaching(bytes, newest);
        }
        reaching_of_all(self, bytes, newest)
    }
}

impl Medium for Strata {
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        if !self.resident.contains(key) {
            return self.pages.write(key, newest, change);
        }
        self.unsettled.mark(key);
        self.memory.write(key, newest, change).sure();
        Ok(())
    }

    fn overlay(
        &mut self,
        key: &[u8],
        row: (Version, Option<&[u8]>),
        told: impl FnOnce(Option<&[u8]>),
    ) -> Result<Laid, PagedError> {
        if self.resident.contains(key) {
            return Ok(Laid::Not);
        }
        self.pages.overlay(key, row, told)
    }

    fn sweep(
        &mut self,
        newest: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
        let unsettled = &mut self.unsettled;
        self.memory
            .sweep(newest, |key, versions| {
                let swept = sweep(key, versions);
                if swept != Swept::Same {
                    unsettled.mark(key);
                }
                swept
            })
            .sure();
        let resident = &self.resident;
        self.pages.sweep(newest, |key, versions| {
            if resident.contains(key) {
                Swept::Same
            } else {
                sweep(key, versions)
            }
        })
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        if !self.resident.contains(key) {
            return self.pages.sweep_key(key, newest, due, sweep);
        }
        let unsettled = &mut self.unsettled;
        let told = self.memory.sweep_key(key, newest, due, |key, versions| {
            let (swept, tells) = sweep(key, versions);
            if swept != Swept::Same {
                unsettled.mark(key);
            }
            (swept, tells)
        });
        Ok(told.sure())
    }

    fn split_off(
        &mut self,
        at: &[u8],
        mut into: Self,
        newest: Version,
    ) -> Result<Self, PagedError> {
        // Settled, the pages hold in resident spans what memory holds.
        self.settle()?;
        into.settle()?;
        let pages = self.pages.split_off(at, into.pages, newest)?;
        let memory = self.memory.split_off(at, into.memory, newest).sure();
        self.shadowed = self.memory.count();
        Ok(Self {
            pages,
            shadowed: memory.count(),
            memory,
            resident: self.resident.clone(),
            unsettled: Unsettled::default(),
        })
    }

    fn checkpoints(&mut self) -> Result<Option<Checkpoints<'_>>, PagedError> {
        self.settle()?;
        self.pages.checkpoints()
    }

    fn checkpointed(&self) -> Option<&[u8]> {
        self.pages.checkpointed()
    }

    fn read_graph(&mut self) -> Result<Option<Partitions>, PagedError> {
        self.pages.read_graph()
    }

    fn checkpointed_keys(&self) -> Result<Option<CheckpointedTree>, TreeError> {
        self.pages.checkpointed_keys()
    }
}

impl Stratified for Strata {
    fn restrata(
        &mut self,
        layering: Layering<'_>,
        newest: Version,
    ) -> Result<Restrata, PagedError> {
        let budget = layering.budget().get();
        if self.unsettled.from.is_some() {
            self.seed(budget)?;
            return Ok(Restrata::Going);
        }
        let resident = Spans::from(Span::FULL).without(layering.paged());
        if let Some(leaving) = self.resident.without(&resident).iter().next() {
            self.evict(&leaving, budget, newest)?;
            return Ok(Restrata::Going);
        }
        if let Some(entering) = resident.without(&self.resident).iter().next() {
            self.load(&entering, budget, newest)?;
            return Ok(Restrata::Going);
        }
        Ok(Restrata::Settled)
    }
}

/// Where a range reads a piece of its keys from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Memory,
    Pages,
}

/// A piece of a range, read from one place.
#[derive(Debug)]
struct Piece {
    keys: Span,
    from: Source,
}

/// The keys between `start` and `end` as a span, unless there are none.
fn span_of(start: Bound<&[u8]>, end: Bound<&[u8]>) -> Option<Span> {
    let start = match start {
        Bound::Unbounded => Vec::new(),
        Bound::Included(key) => key.to_vec(),
        Bound::Excluded(key) => successor(key),
    };
    let end = match end {
        Bound::Unbounded => End::Unbounded,
        Bound::Included(key) => End::Before(successor(key)),
        Bound::Excluded(key) => End::Before(key.to_vec()),
    };
    Span::new(start, end)
}

/// The keys between `start` and `end`, in pieces each read from memory,
/// in the spans of `resident`, or from pages, in key order.
fn pieces(resident: &Spans, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Vec<Piece> {
    let Some(range) = span_of(start, end) else {
        return Vec::new();
    };
    let memory = resident.within(&Spans::from(&range));
    let pages = Spans::from(&range).without(resident);
    let mut pieces: Vec<Piece> = memory
        .iter()
        .map(|keys| Piece {
            keys,
            from: Source::Memory,
        })
        .chain(pages.iter().map(|keys| Piece {
            keys,
            from: Source::Pages,
        }))
        .collect();
    pieces.sort_by(|one, other| one.keys.start().cmp(other.keys.start()));
    pieces
}

/// The keys of a [`Strata`] between two bounds.
#[derive(Debug)]
pub struct StrataRange<'a> {
    strata: &'a Strata,
    order: Order,
    depth: Depth,
    pieces: std::vec::IntoIter<Piece>,
    current: Option<Layer<'a>>,
}

/// The keys of a piece of a [`StrataRange`].
#[derive(Debug)]
enum Layer<'a> {
    Memory(MemoryRange<'a>),
    Pages(PagedRange<'a>),
}

impl<'a> Iterator for StrataRange<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let record = match self.current.as_mut() {
                Some(Layer::Memory(range)) => range.next().map(|record| Ok(record.sure())),
                Some(Layer::Pages(range)) => range.next(),
                None => None,
            };
            if record.is_some() {
                return record;
            }
            let piece = self.order.take(&mut self.pieces)?;
            let (bounds, depth) = (bounds(&piece.keys), self.depth);
            self.current = Some(match piece.from {
                Source::Memory => Layer::Memory(self.strata.memory.walk(self.order, bounds, depth)),
                Source::Pages => Layer::Pages(self.strata.pages.walk(self.order, bounds, depth)),
            });
        }
    }
}

#[cfg(test)]
mod tests;
