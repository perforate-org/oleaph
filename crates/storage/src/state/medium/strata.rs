//! Keys kept in memory over pages: every key in pages, and in memory too
//! those of some spans, those that changed and those read of late.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_graph::Partitions;
use oleaph_pages::PAGE;
use oleaph_tree::{Checkpointed as CheckpointedTree, TreeError};

pub use self::any::{AnyMedium, AnyRange};
pub use self::budget::Budget;
use self::cache::Cache;
use self::changed::{Changed, Held};
pub use self::layering::{InMemory, Layering, Restrata, Room, Stratified};
pub use self::range::StrataRange;
use self::range::{Piece, bounds, pieces};
use self::refresh::Ticket;
pub use self::refresh::{Adopted, Outgrown, Refresh, Refreshed, Trailing};
pub use self::returning::{Entered, Returning, Stretch};
use self::touches::Seen;
use super::{
    Checkpoints, Depth, DueKey, Footprint, History, Keeping, Keys, Laid, Measure, Medium, Memory,
    Paged, PagedError, Sure as _, Swept, Version, Versions, first_tallied,
};
use crate::command::txn::is_ordered;
use crate::span::{End, Span, Spans};

mod any;
mod budget;
mod cache;
mod changed;
mod layering;
mod range;
mod refresh;
mod returning;
mod tally;
mod touches;

/// Keys kept in pages, some of them in memory too.
///
/// Memory holds, over the pages:
///
/// - every key of its resident spans, all of them at first: a read there
///   never looks at the pages;
/// - the keys that changed since the pages took them (`Changed`). A
///   write changes memory alone. The pages take what changed before each
///   of their checkpoints, on a copy, while the keys go on changing
///   ([`Medium::refresh`]);
/// - outside its resident spans, copies of keys read of late (`Cache`).
///
/// When memory is to hold less, [`Stratified::restrata`] sweeps over the
/// keys in key order, a few at a time, and drops those that did not change
/// and were not read since it last came by. Resident spans end where it
/// passed. So the keys that are read or written often stay in memory, one
/// by one, whatever lies beside them: see Zhou et al., "Two is Better Than
/// One: The Case for 2-Tree for Skewed Data Sets", CIDR 2023.
#[derive(Debug)]
pub struct Strata {
    pages: Paged,
    /// The keys of the resident spans, and elsewhere those that changed.
    memory: Memory,
    changed: Changed,
    /// The [`Refresh`] whose pages these are to become: until then no key
    /// goes into them.
    awaited: Option<Ticket>,
    /// Which [`Returning`] read these pages as they are: until one of them
    /// changes.
    returning: Option<Ticket>,
    /// The spans of which memory holds every key there is.
    resident: Spans,
    /// The spans whose keys lie in pages alone once they are settled: all
    /// it opens with, until it is told.
    paged: Spans,
    cache: Cache,
    /// How many keys it keeps.
    count: u64,
    sweep: Hand,
}

/// Where the sweep for keys to drop from memory is.
#[derive(Debug, Default)]
struct Hand {
    /// The next key to look at.
    at: Vec<u8>,
    /// How many more rounds with nothing to do until what was read before
    /// the last turn is forgotten.
    rounds: u8,
}

/// How many rounds with nothing to do pass until reads are forgotten, half
/// at a time: with one a second, a key not read for some two minutes counts
/// as cold.
const ROUNDS: u8 = 60;

/// How many changed keys call for a checkpoint of the pages, however
/// little memory holds: until the checkpoint is written, each may take a
/// page of its own in memory once it is settled, 256 MiB together.
const CROWD: usize = 1 << 16;

/// Where the keys of a [`Strata`] are read from.
#[derive(Debug, Clone, Copy)]
struct Layers<'a> {
    pages: &'a Paged,
    memory: &'a Memory,
    changed: &'a Changed,
    resident: &'a Spans,
}

impl From<Paged> for Strata {
    /// Every key in pages, none in memory.
    fn from(pages: Paged) -> Self {
        Self {
            count: pages.count(),
            pages,
            memory: Memory::default(),
            changed: Changed::default(),
            awaited: None,
            returning: None,
            resident: Spans::default(),
            paged: Spans::from(Span::FULL),
            cache: Cache::default(),
            sweep: Hand::default(),
        }
    }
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

/// The last of `keys`, if they are as many as `budget`: there may be more
/// after it.
fn last_of(keys: &[Vec<u8>], budget: usize) -> Option<&[u8]> {
    let last = keys.last().filter(|_| keys.len() >= budget)?;
    Some(last)
}

/// What memory reads with: it keeps no version newer than the state's,
/// and reads every one it keeps whatever the newest.
const IN_MEMORY: Depth = Depth::whole(Version::ZERO);

impl Strata {
    /// The keys `memory` keeps, all of them resident, over `pages`, which
    /// keep none: the pages take them with their first
    /// [refresh](Medium::refresh).
    #[must_use]
    pub fn over(pages: Paged, memory: Memory) -> Self {
        Self {
            pages,
            count: memory.count(),
            changed: Changed::all(&memory),
            memory,
            awaited: None,
            returning: None,
            resident: Spans::from(Span::FULL),
            paged: Spans::default(),
            cache: Cache::default(),
            sweep: Hand::default(),
        }
    }

    /// A copy that shares its keys, wherever they lie: see
    /// [`AnyMedium::share`].
    fn share(&self) -> Self {
        Self {
            pages: self.pages.share(),
            memory: self.memory.clone(),
            changed: self.changed.clone(),
            awaited: None,
            returning: None,
            resident: self.resident.clone(),
            paged: self.paged.clone(),
            cache: self.cache.clone(),
            count: self.count,
            sweep: Hand::default(),
        }
    }

    /// The spans of which it holds every key in memory.
    #[must_use]
    pub const fn resident(&self) -> &Spans {
        &self.resident
    }

    const fn layers(&self) -> Layers<'_> {
        Layers {
            pages: &self.pages,
            memory: &self.memory,
            changed: &self.changed,
            resident: &self.resident,
        }
    }

    /// How many keys up to `end` hold a value.
    fn values_before(&self, end: Bound<&[u8]>) -> Result<u64, PagedError> {
        Ok(Measure::Values.of(self.layers().weigh((Bound::Unbounded, end))?))
    }

    /// Whether memory tells all there is to know of `key`: what it does
    /// not hold is not there.
    fn tells(&self, key: &[u8]) -> bool {
        self.resident.contains(key) || self.changed.has(key)
    }

    /// The bytes of the keys in memory.
    fn bytes(&self) -> u64 {
        self.memory.bytes().saturating_add(self.cache.bytes())
    }

    /// How many bytes of the pages may stay in memory in `room`: none while
    /// memory holds every key, as no read comes to them.
    fn for_pages(&self, room: Room) -> u64 {
        if Spans::from(Span::FULL).without(&self.resident).is_empty() {
            0
        } else {
            room.for_pages()
        }
    }

    /// How many keys are in memory.
    const fn in_memory_keys(&self) -> usize {
        self.memory.len().saturating_add(self.cache.len())
    }

    /// Has memory hold `key` as it is, if it is there, to be changed.
    fn bring(&mut self, key: &[u8], newest: Version) -> Result<(), PagedError> {
        if self.tells(key) {
            return Ok(());
        }
        let mut versions = self.cache.take(key);
        if versions.is_none() {
            let kept = self.pages.versions(key, Depth::whole(newest))?;
            versions = kept.map(History::into_owned);
        }
        if let Some(versions) = versions {
            self.changed.mark(key, Held::of(key, &versions));
            self.memory.keep(key, versions);
        } else {
            self.changed.mark(key, Held::Nothing);
        }
        Ok(())
    }

    /// Has the pages hold the changed `key` as memory does. Outside the
    /// resident spans it is then one read of late.
    fn settle_key(&mut self, key: &[u8]) -> Result<(), PagedError> {
        if !self.changed.is_kept(key) {
            let versions = self.memory.versions(key, IN_MEMORY).sure();
            let versions = versions.map(History::into_versions);
            self.returning = None;
            self.pages.set(key, versions.as_deref())?;
        }
        self.changed.settled(key);
        if !self.resident.contains(key)
            && let Some(versions) = self.memory.take(key)
            && !self.paged.contains(key)
        {
            self.cache.keep(key, versions);
        }
        Ok(())
    }

    /// Settles the changed keys between two bounds.
    fn settle_within(&mut self, between: (Bound<&[u8]>, Bound<&[u8]>)) -> Result<(), PagedError> {
        let keys = self.changed.walk(Order::Ascending, between);
        let keys: Vec<Vec<u8>> = keys.map(|(key, _)| key.to_vec()).collect();
        for key in &keys {
            self.settle_key(key)?;
        }
        Ok(())
    }

    /// Settles at most `budget` of the keys that the pages took with the
    /// last refresh and that did not change since: they need no place among
    /// those that changed. While a refresh goes on none is: it takes them
    /// for changed.
    fn relieve(&mut self, budget: usize) -> Result<Restrata, PagedError> {
        if self.awaited.is_some() {
            return Ok(Restrata::Settled);
        }
        let kept = self.changed.kept(budget);
        for key in &kept {
            self.settle_key(key)?;
        }
        Ok(if kept.is_empty() {
            Restrata::Settled
        } else {
            Restrata::Going
        })
    }

    /// Leaves at most `budget` keys of `span`, which is resident, to the
    /// pages alone, whatever was read of late.
    fn evict(&mut self, span: &Span, budget: usize) -> Result<(), PagedError> {
        let leaving = self.memory.first(bounds(span), budget);
        let region = reached(span, last_of(&leaving, budget));
        self.settle_within(bounds(&region))?;
        // The pages hold the region's keys as memory does: they read from
        // the pages from now on.
        for key in &leaving {
            let _left = self.memory.take(key);
        }
        self.resident = self.resident.without(&Spans::from(region));
        Ok(())
    }

    /// The pages, to change what they hold: what was read of them before is
    /// stale then.
    fn pages_mut(&mut self) -> &mut Paged {
        self.returning = None;
        &mut self.pages
    }

    /// The first span that memory is to hold by `layering` and does not.
    fn entering(&self, layering: &Layering<'_>) -> Option<Span> {
        if layering.room() != Room::All {
            return None;
        }
        let everywhere = Spans::from(Span::FULL).without(layering.paged());
        everywhere.without(&self.resident).iter().next()
    }

    /// The keys of `span`, which is not resident, to read apart.
    fn returning_from(&mut self, span: Span, newest: Version) -> Returning {
        let ticket = self.returning.get_or_insert_default().clone();
        Returning::new(self.pages.share(), span, newest, ticket)
    }

    /// Memory holds the keys of `stretch`, if the pages did not change since
    /// it was begun.
    fn take_in(&mut self, stretch: Stretch) -> Entered {
        let Some((mut read, region)) = stretch.of(self.returning.as_ref()) else {
            return Entered::Stale;
        };
        // Those that changed are in memory as they are now, or nowhere.
        for (key, _) in self.changed.walk(Order::Ascending, bounds(&region)) {
            let _as_it_was = read.take(key);
        }
        if let Some(from) = self.changed.from() {
            drop(read.part_off(from));
        }
        let end = match region.end() {
            End::Before(end) => Some(end.as_slice()),
            End::Unbounded => None,
        };
        self.memory.lay_under((region.start(), end), read);
        for key in self.cache.first(bounds(&region), usize::MAX) {
            let _copy = self.cache.take(&key);
        }
        self.resident.insert(&region);
        Entered::Taken
    }

    /// Drops the keys of a stretch of `budget` keys in memory that pages
    /// hold as they are and no one read of late, and goes on to the next.
    fn shed(&mut self, budget: usize) -> Restrata {
        if self.changed.from().is_some() {
            return Restrata::Unsettled;
        }
        let from = (Bound::Included(self.sweep.at.as_slice()), Bound::Unbounded);
        let Some(piece) = pieces(&self.resident, from).into_iter().next() else {
            return Restrata::Settled;
        };
        let last = match &piece {
            Piece::Memory(keys) => self.shed_resident(keys, budget),
            Piece::Pages(keys) => self.shed_cached(keys, budget),
        };
        match last.map_or_else(|| piece.keys().end().clone(), End::Before) {
            End::Before(next) => {
                self.sweep.at = next;
                Restrata::Going
            }
            End::Unbounded => self.start_over(),
        }
    }

    /// The sweep passed every key: what it does next.
    fn start_over(&mut self) -> Restrata {
        self.sweep.at.clear();
        let keys = self.in_memory_keys();
        if self.changed.len() > keys >> 1 {
            // Another turn would drop what is read most to keep what was
            // written.
            return Restrata::Unsettled;
        }
        self.cache.turn(keys);
        Restrata::Going
    }

    /// Ends the resident span at the keys it passes: those read of late
    /// go into the cache, those changed stay until they are settled. Where
    /// it goes on in the span, unless it passed all.
    fn shed_resident(&mut self, span: &Span, budget: usize) -> Option<Vec<u8>> {
        let passed = self.memory.first(bounds(span), budget);
        let next = last_of(&passed, budget).map(successor);
        for key in &passed {
            if self.changed.has(key) {
                continue;
            }
            let versions = self.memory.take(key);
            if let Some(versions) = versions.filter(|_| self.cache.is_warm(key)) {
                self.cache.keep(key, versions);
            }
        }
        let region = reached(span, last_of(&passed, budget));
        self.resident = self.resident.without(&Spans::from(region));
        next
    }

    /// The same among the keys in the cache.
    fn shed_cached(&mut self, span: &Span, budget: usize) -> Option<Vec<u8>> {
        let passed = self.cache.first(bounds(span), budget);
        for key in &passed {
            if !self.cache.is_warm(key) {
                let _cold = self.cache.take(key);
            }
        }
        last_of(&passed, budget).map(successor)
    }

    /// Brings at most `budget` of the keys that readers found in pages
    /// again and again into the cache.
    fn promote(&mut self, budget: usize, newest: Version) -> Result<Restrata, PagedError> {
        let wanted = self.cache.wanted(budget);
        if wanted.is_empty() {
            return Ok(Restrata::Settled);
        }
        for key in wanted {
            if self.tells(&key) || self.paged.contains(&key) {
                continue;
            }
            if let Some(versions) = self.pages.versions(&key, Depth::whole(newest))? {
                self.cache.keep(&key, versions.into_owned());
            }
        }
        Ok(Restrata::Going)
    }

    /// No key is left to move in this round: once in [`ROUNDS`] of them,
    /// forgets the older half of what was read of late.
    fn rest(&mut self) -> Restrata {
        if self.changed.len() > CROWD {
            return Restrata::Unsettled;
        }
        self.sweep.rounds = self.sweep.rounds.checked_sub(1).unwrap_or_else(|| {
            let keys = self.in_memory_keys();
            self.cache.turn(keys);
            ROUNDS
        });
        Restrata::Settled
    }

    /// Notes that a key came or went, where one was there `before` and one
    /// is `after`.
    const fn recount(&mut self, before: Presence, after: Presence) {
        match (before, after) {
            (Presence::Absent, Presence::Kept) => self.count = self.count.saturating_add(1),
            (Presence::Kept, Presence::Absent) => self.count = self.count.saturating_sub(1),
            (Presence::Absent, Presence::Absent) | (Presence::Kept, Presence::Kept) => {}
        }
    }
}

/// Whether a key is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence {
    Absent,
    Kept,
}

impl From<Held> for Presence {
    fn from(held: Held) -> Self {
        match held {
            Held::Unsaid | Held::Nothing => Self::Absent,
            Held::Versions { .. } => Self::Kept,
        }
    }
}

impl From<Swept> for Presence {
    /// Of a key that was kept.
    fn from(swept: Swept) -> Self {
        match swept {
            Swept::Gone => Self::Absent,
            Swept::Same | Swept::Changed => Self::Kept,
        }
    }
}

impl Keys for Strata {
    type Error = PagedError;
    type Range<'a> = StrataRange<'a>;

    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, PagedError> {
        let seen = self.cache.touch(key);
        if let Some(history) = self.memory.versions(key, depth).sure() {
            return Ok(Some(history));
        }
        if self.tells(key) {
            return Ok(None);
        }
        if let Some(history) = self.cache.get(key) {
            return Ok(Some(history));
        }
        let kept = self.pages.versions(key, depth)?;
        if seen == Seen::Again && kept.is_some() {
            self.cache.want(key);
        }
        Ok(kept)
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> StrataRange<'a> {
        StrataRange::new(self.layers(), order, bounds, depth)
    }

    /// By the tallies of the pages and of memory.
    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        _: Version,
    ) -> Result<u64, PagedError> {
        if !is_ordered(start, end) {
            return Ok(0);
        }
        Ok(Measure::Values.of(self.layers().weigh((start, end))?))
    }

    /// By the same tallies.
    fn nth_holding(
        &self,
        start: Bound<&[u8]>,
        index: u64,
        _: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        let before = match start {
            Bound::Unbounded => 0,
            Bound::Included(start) => self.values_before(Bound::Excluded(start))?,
            Bound::Excluded(start) => self.values_before(Bound::Included(start))?,
        };
        let rank = before.saturating_add(index).saturating_add(1);
        self.layers().reaching(Measure::Values, rank)
    }

    /// The first the pages hold, or memory if it holds one before it; by
    /// the tallies where that of the pages changed since.
    fn first_holding(
        &self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        let mut pieces = pieces(&self.resident, (start, end)).into_iter();
        while let Some(piece) = order.take(&mut pieces) {
            let within = bounds(piece.keys());
            let in_memory = self.memory.first_holding(order, within, newest).sure();
            let kept = match piece {
                Piece::Memory(_) => None,
                Piece::Pages(_) => self.pages.first_holding(order, within, newest)?,
            };
            let changed = kept.as_ref().is_some_and(|key| self.changed.has(key));
            let both = in_memory.into_iter().chain(kept);
            let found = match order {
                _ if changed => first_tallied(self, order, within, newest)?,
                Order::Ascending => both.min(),
                Order::Descending => both.max(),
            };
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    fn keeping(&self) -> Keeping {
        if self.paged.is_empty() {
            Keeping::InMemory
        } else {
            Keeping::InPages
        }
    }

    fn count(&self) -> u64 {
        self.count
    }

    fn footprint(&self, _: Version) -> Result<Footprint, PagedError> {
        let all = self.layers().weigh((Bound::Unbounded, Bound::Unbounded))?;
        Ok(Footprint::new(Measure::Bytes.of(all)))
    }

    fn reaching(&self, bytes: u64, _: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        self.layers().reaching(Measure::Bytes, bytes)
    }
}

impl Medium for Strata {
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        self.bring(key, newest)?;
        let mut held = Held::Nothing;
        self.memory
            .write(key, newest, |versions| {
                held = Held::of(key, versions);
                change(versions);
            })
            .sure();
        self.changed.mark(key, held);
        self.recount(held.into(), Presence::Kept);
        Ok(())
    }

    /// A value that fills pages of its own goes straight there when its
    /// key is not in memory: it shares no page with another, so that
    /// nothing is saved by writing them together later.
    fn overlay(
        &mut self,
        key: &[u8],
        row: (Version, Option<&[u8]>),
        told: impl FnOnce(Option<&[u8]>),
    ) -> Result<Laid, PagedError> {
        let fills_pages = row.1.is_some_and(|value| value.len() >= PAGE);
        if !fills_pages
            || self.awaited.is_some()
            || self.tells(key)
            || self.cache.get(key).is_some()
        {
            return Ok(Laid::Not);
        }
        let before = self.pages.count();
        let laid = self.pages_mut().overlay(key, row, told)?;
        let came = self.pages.count().saturating_sub(before);
        self.count = self.count.saturating_add(came);
        Ok(laid)
    }

    fn sweep(
        &mut self,
        newest: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
        // The pages first: what changed is told apart as it was.
        self.awaited = None;
        self.returning = None;
        let mut copies = Vec::new();
        let (resident, changed, cache) = (&self.resident, &self.changed, &self.cache);
        let before = self.pages.count();
        self.pages.sweep(newest, |key, versions| {
            if resident.contains(key) || changed.has(key) {
                return Swept::Same;
            }
            let swept = sweep(key, versions);
            if swept != Swept::Same && cache.get(key).is_some() {
                copies.push(key.to_vec());
            }
            swept
        })?;
        let mut went = before.saturating_sub(self.pages.count());
        for key in copies {
            let _copy = self.cache.take(&key);
        }
        let marks = &mut self.changed;
        self.memory
            .sweep(newest, |key, versions| {
                let held = Held::of(key, versions);
                let swept = sweep(key, versions);
                if swept != Swept::Same {
                    marks.mark(key, held);
                }
                if swept == Swept::Gone {
                    went = went.saturating_add(1);
                }
                swept
            })
            .sure();
        self.count = self.count.saturating_sub(went);
        Ok(())
    }

    /// The pages list theirs, and what memory holds in their place is looked
    /// at.
    fn listed(&self) -> Result<Option<Vec<DueKey>>, PagedError> {
        let Some(mut listed) = self.pages.listed()? else {
            return Ok(None);
        };
        listed.retain(|(key, _)| !self.tells(key));
        for record in self
            .memory
            .range(Bound::Unbounded, Bound::Unbounded, IN_MEMORY)
        {
            let (key, versions) = record.sure();
            let due = versions.into_versions().due();
            listed.extend(due.map(|at| (key.into_owned(), at)));
        }
        Ok(Some(listed))
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        if self.tells(key) {
            let mut swept = Swept::Same;
            let mut held = Held::Nothing;
            let told = self.memory.sweep_key(key, newest, due, |key, versions| {
                held = Held::of(key, versions);
                let (did, tells) = sweep(key, versions);
                swept = did;
                (did, tells)
            });
            if swept != Swept::Same {
                self.changed.mark(key, held);
                self.recount(Presence::Kept, swept.into());
            }
            return Ok(told.sure());
        }
        let kept = match self.cache.get(key) {
            Some(history) => Some(history),
            None => self.pages.versions(key, Depth::whole(newest))?,
        };
        let Some(mut versions) = kept.map(History::into_owned).filter(|kept| due(kept)) else {
            return Ok(None);
        };
        let held = Held::of(key, &versions);
        let (swept, tells) = sweep(key, &mut versions);
        if swept != Swept::Same {
            let _copy = self.cache.take(key);
            self.changed.mark(key, held);
            self.recount(Presence::Kept, swept.into());
        }
        if swept == Swept::Changed {
            self.memory.keep(key, versions);
        }
        Ok(Some(tells))
    }

    /// Memory takes them as they are; the pages, once they settle.
    fn refill(&mut self, keys: Memory, newest: Version) -> Result<(), PagedError> {
        self.pages_mut().sweep(newest, |_, _| Swept::Gone)?;
        self.count = keys.count();
        self.changed = Changed::all(&keys);
        self.memory = keys;
        self.awaited = None;
        self.resident = Spans::from(Span::FULL);
        self.cache = Cache::default();
        self.sweep = Hand::default();
        Ok(())
    }

    /// Splits what memory holds as it is, over the forked pages: the keys
    /// that changed are settled by each half later.
    fn split_off(&mut self, at: &[u8], into: Self, newest: Version) -> Result<Self, PagedError> {
        let all = self.count;
        let pages = self.pages_mut().split_off(at, into.pages, newest)?;
        let memory = self.memory.split_off(at, into.memory, newest).sure();
        let changed = self.changed.split_off(at);
        self.awaited = None;
        self.sweep = Hand::default();
        self.count = self.layers().count()?;
        Ok(Self {
            pages,
            memory,
            changed,
            awaited: None,
            returning: None,
            resident: self.resident.clone(),
            paged: self.paged.clone(),
            cache: self.cache.split_off(at),
            count: all.saturating_sub(self.count),
            sweep: Hand::default(),
        })
    }

    fn refresh(&mut self) -> Option<Refresh> {
        let _checkpoints = self.pages.checkpoints()?;
        let ticket = Ticket::default();
        self.awaited = Some(ticket.clone());
        self.changed.refresh();
        let copies = (
            self.pages.share(),
            self.memory.clone(),
            self.changed.clone(),
        );
        Some(Refresh::new(copies, ticket))
    }

    fn adopt(&mut self, refreshed: Refreshed) -> Result<Adopted, PagedError> {
        if !refreshed.answers(self.awaited.as_ref()) {
            return Ok(Adopted::Stale(refreshed.into_outgrown()));
        }
        if refreshed.is_behind(self.changed.since_len()) {
            return Ok(Adopted::Behind(refreshed.trails(self.changed.since())));
        }
        let (pages, took) = refreshed.into_parts();
        let pages = self.pages_mut().take_over(pages)?;
        self.awaited = None;
        Ok(Adopted::Taken(Outgrown::new(
            pages,
            self.changed.adopt(took),
        )))
    }

    fn checkpoints(&mut self) -> Option<Checkpoints<'_>> {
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
        self.paged.clone_from(layering.paged());
        self.pages.cache_at_most(self.for_pages(layering.room()));
        if self.relieve(budget)? == Restrata::Going {
            return Ok(Restrata::Going);
        }
        for span in layering.paged().iter() {
            let copies = self.cache.first(bounds(&span), budget);
            for key in &copies {
                let _copy = self.cache.take(key);
            }
            if !copies.is_empty() {
                return Ok(Restrata::Going);
            }
        }
        if let Some(leaving) = self.resident.within(layering.paged()).iter().next() {
            if self.awaited.is_some() || self.changed.from().is_some() {
                return Ok(Restrata::Unsettled);
            }
            self.evict(&leaving, budget)?;
            return Ok(Restrata::Going);
        }
        if !layering.room().holds(self.in_memory().total()) {
            return Ok(self.shed(budget));
        }
        if let Some(entering) = self.entering(&layering) {
            let mut returning = self.returning_from(entering, newest);
            if let Some(stretch) = returning.read(layering.budget())? {
                let _taken = self.take_in(stretch);
            }
            return Ok(Restrata::Going);
        }
        let promoted = self.promote(budget, newest)?;
        if promoted == Restrata::Settled {
            return Ok(self.rest());
        }
        Ok(promoted)
    }

    fn returning(&mut self, layering: Layering<'_>, newest: Version) -> Option<Returning> {
        let entering = self.entering(&layering)?;
        Some(self.returning_from(entering, newest))
    }

    fn enter(&mut self, stretch: Stretch) -> Entered {
        self.take_in(stretch)
    }

    fn in_memory(&self) -> InMemory {
        InMemory::new(self.bytes(), self.pages.cached())
    }
}

#[cfg(test)]
mod tests;
