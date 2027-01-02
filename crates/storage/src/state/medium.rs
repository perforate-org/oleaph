//! Where a state keeps its keys and their versions: in memory, or in pages
//! on disk.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_cow::{CowMap, HEAD, Keep, Lent, Pack, Packed, Parts, Weigh, Weight};
use oleaph_graph::Partitions;
use oleaph_tree::{Checkpointed as CheckpointedTree, TreeError};

pub(in crate::state) use self::checkpoints::split;
pub use self::checkpoints::{
    Checkpoints, Folded, Folding, Freezing, Merged, Merging, Named, Naming, Parted, Parting,
    Unlisted, Written,
};
pub(super) use self::due::{Due, Forgetting};
pub use self::earlier::Earlier;
pub use self::fielded::{
    Fielded, FieldedRange, Gathered, Gathering, Gathers, Housing, Mend, Mending, Shelf, Shelved,
    Shelving, Sowing, Sown, Sows, StateLeaves, Stock,
};
pub use self::history::History;
pub use self::leaf::{Forgotten, KeyLeaf, Older, Past, Unshown};
pub use self::paged::{Paged, PagedCheckpoint, PagedError, PagedRange};
pub use self::strata::{
    Adopted, AnyMedium, AnyRange, Budget, Entered, InMemory, Layering, Outgrown, Refresh,
    Refreshed, Restrata, Returning, Room, Strata, StrataRange, Stratified, Stretch, Trailing,
};
pub use self::versions::{Depth, Footprint, Versions};
use super::Version;
use crate::command::app::AppName;
use crate::command::kept::usage::charged;
use crate::command::txn::{KeyRange, is_ordered};

mod checkpoints;
mod due;
mod earlier;
mod fielded;
mod history;
mod leaf;
mod paged;
mod strata;
mod sweeping;
pub(super) mod tallies;
mod versions;

/// A key and its versions, as a [`Medium`] reads them.
pub type Record<'a> = (Cow<'a, [u8]>, History<'a>);

/// Where a medium is told to keep its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Keeping {
    /// In memory, as far as it has room.
    InMemory,
    /// In pages on disk, some or all of them.
    InPages,
}

/// Keys, each with the versions of its value, to read: what a [`Medium`]
/// keeps, or what a checkpoint of one held.
pub trait Keys: Sync {
    /// Why it could not read or keep a key.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Its keys between two bounds, in an order.
    type Range<'a>: Iterator<Item = Result<Record<'a>, Self::Error>>
    where
        Self: 'a;

    /// The versions of `key`, if it keeps any, as far back as `depth` goes.
    ///
    /// # Errors
    ///
    /// When it cannot read them.
    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, Self::Error>;

    /// Has `see` see the versions of each of `keys`, as [`Keys::versions`]
    /// gives them, with its place among them. Keys that ascend may be found
    /// together.
    ///
    /// # Errors
    ///
    /// When it cannot read them.
    fn versions_each<'a>(
        &'a self,
        keys: &Packed,
        depth: Depth,
        mut see: impl FnMut(usize, Option<History<'a>>),
    ) -> Result<(), Self::Error> {
        for (place, key) in keys.iter().enumerate() {
            see(place, self.versions(key, depth)?);
        }
        Ok(())
    }

    /// Its keys between `start` and `end`, with their versions as far back
    /// as `depth` goes. An empty or reversed range yields nothing.
    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        depth: Depth,
    ) -> Self::Range<'a> {
        self.walk(Order::Ascending, (start, end), depth)
    }

    /// Its keys as [`Keys::range`] gives them, in `order`.
    fn walk<'a>(
        &'a self,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> Self::Range<'a>;

    /// How many keys it keeps.
    fn count(&self) -> u64;

    /// How many of its keys between `start` and `end` hold a value at
    /// `newest`, whether that value's lifetime is over or not. It walks
    /// them unless the medium keeps a tally.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> Result<u64, Self::Error> {
        holding_of_all(self, (start, end), newest)
    }

    /// The key at `index`, counted from zero, among its keys from `start`
    /// on that hold a value at `newest`, as [`Keys::holding`] counts
    /// them. It walks them unless the medium keeps a tally.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn nth_holding(
        &self,
        start: Bound<&[u8]>,
        index: u64,
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, Self::Error> {
        nth_holding_of_all(self, start, index, newest)
    }

    /// The first, in `order`, of its keys between `start` and `end` that
    /// hold a value at `newest`, as [`Keys::holding`] counts them. It walks
    /// them unless the medium keeps a tally.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn first_holding(
        &self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, Self::Error> {
        first_holding_of_all(self, order, (start, end), newest)
    }

    /// Where it keeps its keys.
    fn keeping(&self) -> Keeping {
        Keeping::InMemory
    }

    /// The bytes its keys take with their versions, none newer than
    /// `newest`, as [`Footprint`] counts them.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn footprint(&self, newest: Version) -> Result<Footprint, Self::Error>;

    /// The first key with which the keys up to it take at least `bytes`,
    /// more than none, with none of their versions newer than `newest`;
    /// `None` when all its keys take less.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, Self::Error>;

    /// The bytes of its keys, none of their versions newer than `newest`,
    /// that count against each app, if it keeps a tally of them: else its
    /// state does.
    fn areas(&self) -> Option<Areas> {
        None
    }
}

/// The bytes that count against each app, of those that hold any: those of
/// the keys in its area with their newest values, and those the catalog of
/// objects charges it.
pub(in crate::state) type Areas = BTreeMap<AppName, u64>;

/// The app that `key` counts against as it holds `history`, if any, and how
/// many bytes.
fn area(key: &[u8], history: &History<'_>) -> Option<(AppName, u64)> {
    charged(key, history.value()?)
}

/// How many keys in a row that hold nothing a walk passes before it asks for
/// the next that does: a medium with a tally finds it at once, for about what
/// this many steps cost.
const EMPTY: u8 = 16;

/// The first `take` of `keys` in `range`, in `order`, that hold a value at
/// `newest`, as [`Keys::holding`] counts them. Keys that hold nothing, as
/// those removed do until they are forgotten, cost it little however many
/// lie together, if the medium keeps a tally.
///
/// # Errors
///
/// When a key cannot be read.
pub(super) fn leading<K: Keys + ?Sized>(
    keys: &K,
    (order, range, take): (Order, KeyRange, u64),
    newest: Version,
) -> Result<Vec<Vec<u8>>, K::Error> {
    let most = usize::try_from(take).unwrap_or(usize::MAX);
    let mut found = Vec::new();
    let mut rest = Some(range);
    while let Some(left) = rest {
        rest = until_empty(keys, (order, &left, most), newest, &mut found)?;
    }
    Ok(found)
}

/// Adds the keys that [`leading`] finds to `found`, until it holds `most` or
/// comes to many in a row that hold nothing. What is left of `range` is then
/// from the next key that holds something on, if there is one.
///
/// # Errors
///
/// When a key cannot be read.
fn until_empty<K: Keys + ?Sized>(
    keys: &K,
    (order, range, most): (Order, &KeyRange, usize),
    newest: Version,
    found: &mut Vec<Vec<u8>>,
) -> Result<Option<KeyRange>, K::Error> {
    let mut empty = 0..EMPTY;
    let mut records = keys.walk(order, (range.start(), range.end()), Depth::last(newest));
    while found.len() < most
        && let Some(record) = records.next()
    {
        let (key, versions) = record?;
        if versions.at(newest).is_some() {
            found.push(key.into_owned());
            empty = 0..EMPTY;
        } else if empty.next().is_none() {
            let rest = range.onward(order, Bound::Excluded(&key));
            let next = keys.first_holding(order, (rest.start(), rest.end()), newest)?;
            // Never back, whatever the medium says: the walk comes to an end.
            let next = next.filter(|next| rest.contains(next));
            return Ok(next.map(|next| rest.onward(order, Bound::Included(&next))));
        }
    }
    Ok(None)
}

/// The key [`Keys::first_holding`] finds, by the tally that `keys` keeps.
///
/// # Errors
///
/// When a key cannot be read.
fn first_tallied<'k, K: Keys + ?Sized>(
    keys: &'k K,
    order: Order,
    (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    newest: Version,
) -> Result<Option<Cow<'k, [u8]>>, K::Error> {
    let before = match order {
        Order::Ascending => Some(0),
        Order::Descending => keys.holding(start, end, newest)?.checked_sub(1),
    };
    let Some(before) = before else {
        return Ok(None);
    };
    let found = keys.nth_holding(start, before, newest)?;
    // Within the end as a range from just past the key would be.
    Ok(found.filter(|key| is_ordered(Bound::Excluded(key), end)))
}

/// How many of `keys` between two bounds hold a value at `newest`, as
/// [`Keys::holding`] says, found by walking them.
///
/// # Errors
///
/// When a key cannot be read.
fn holding_of_all<K: Keys + ?Sized>(
    keys: &K,
    (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    newest: Version,
) -> Result<u64, K::Error> {
    let mut count = 0_u64;
    for record in keys.range(start, end, Depth::last(newest)) {
        let (_, versions) = record?;
        count = count.saturating_add(u64::from(versions.at(newest).is_some()));
    }
    Ok(count)
}

/// The key at `index` among those of `keys` from `start` on that hold a
/// value at `newest`, as [`Keys::nth_holding`] says, found by walking them.
///
/// # Errors
///
/// When a key cannot be read.
fn nth_holding_of_all<'k, K: Keys + ?Sized>(
    keys: &'k K,
    start: Bound<&[u8]>,
    index: u64,
    newest: Version,
) -> Result<Option<Cow<'k, [u8]>>, K::Error> {
    let mut left = index;
    for record in keys.range(start, Bound::Unbounded, Depth::last(newest)) {
        let (key, versions) = record?;
        if versions.at(newest).is_none() {
            continue;
        }
        match left.checked_sub(1) {
            Some(fewer) => left = fewer,
            None => return Ok(Some(key)),
        }
    }
    Ok(None)
}

/// The first of `keys` between two bounds, in `order`, that holds a value at
/// `newest`, as [`Keys::first_holding`] says, found by walking them.
///
/// # Errors
///
/// When a key cannot be read.
fn first_holding_of_all<'k, K: Keys + ?Sized>(
    keys: &'k K,
    order: Order,
    bounds: (Bound<&[u8]>, Bound<&[u8]>),
    newest: Version,
) -> Result<Option<Cow<'k, [u8]>>, K::Error> {
    for record in keys.walk(order, bounds, Depth::last(newest)) {
        let (key, versions) = record?;
        if versions.at(newest).is_some() {
            return Ok(Some(key));
        }
    }
    Ok(None)
}

/// The key at which `keys` reach `bytes`, as [`Keys::reaching`] says, where
/// those before `start` come to `before`, less than `bytes`: found by walking
/// them from there.
///
/// # Errors
///
/// When a key cannot be read.
fn reaching_from<'k, K: Keys + ?Sized>(
    keys: &'k K,
    (start, before): (Bound<&[u8]>, u64),
    bytes: u64,
    newest: Version,
) -> Result<Option<Cow<'k, [u8]>>, K::Error> {
    let mut taken = before;
    for record in keys.range(start, Bound::Unbounded, Depth::whole(newest)) {
        let (key, history) = record?;
        taken = taken.saturating_add(history.footprint(&key).bytes());
        if taken >= bytes {
            return Ok(Some(key));
        }
    }
    Ok(None)
}

/// A key counts as one if its newest version is a value, and takes the
/// bytes of its [`Footprint`].
impl Weigh for Versions {
    fn weight(&self, key: &[u8]) -> Weight {
        Weight::new(
            u64::from(self.value().is_some()),
            Footprint::of(key, self).bytes(),
        )
    }
}

/// The longest value packed beside others: one that long is copied with
/// up to fifteen others as the leaf they share is.
const PACKED: usize = 128;

/// The history of a key written once, as far as reads go back, packs to
/// the version that wrote it, `u64` little-endian, and the value.
impl Pack for Versions {
    fn pack(&self) -> Option<Parts<'_>> {
        let (version, value) = self.lone()?;
        (value.len() <= PACKED).then(|| (version.get().to_le_bytes(), value))
    }

    fn unpack((version, value): Parts<'_>) -> Self {
        Self::once(Version::new(u64::from_le_bytes(version)), value)
    }

    fn weight_of((_, value): Parts<'_>, key: &[u8]) -> Weight {
        Weight::new(1, Footprint::of_lone(key, value).bytes())
    }
}

impl<'a> From<Lent<'a, Versions>> for History<'a> {
    fn from(lent: Lent<'a, Versions>) -> Self {
        match lent {
            Lent::Packed((version, value)) => {
                Self::lone(Version::new(u64::from_le_bytes(version)), value)
            }
            Lent::Apart(versions) => Self::from(versions),
        }
    }
}

const _: () = assert!(HEAD == size_of::<u64>(), "a version is a head");

/// A key, with when its versions are due.
pub(super) type DueKey = (Vec<u8>, Version);

/// Where a [`KvStateOn`](super::KvStateOn) keeps its keys, each with the
/// versions of its value it still reads, and changes them.
///
/// The state decides what the versions are; a medium only keeps them, so
/// that states on different media that apply the same commands hold the
/// same keys and read alike. [`Memory`] keeps them in memory and never
/// fails; [`Paged`](super::Paged) keeps them in pages on disk and fails
/// when the disk does.
pub trait Medium: Keys {
    /// Changes the versions of `key` by `change`, starting from none if it
    /// keeps none, and keeps what `change` leaves.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep them; `key` may then hold either its
    /// old versions or the new ones.
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), Self::Error>;

    /// Keeps the versions of each key of `run` in place of any it has. The
    /// keys come in their order, each once, for a medium that keeps several at
    /// once in less time than one by one.
    ///
    /// # Errors
    ///
    /// As [`Medium::write`]: the keys before may be kept then.
    fn set_all(
        &mut self,
        newest: Version,
        run: impl Iterator<Item = (Vec<u8>, Versions)>,
    ) -> Result<(), Self::Error> {
        for (key, held) in run {
            self.write(&key, newest, |versions| *versions = held)?;
        }
        Ok(())
    }

    /// Puts a version, with the value it wrote or none for a removal, over
    /// those of `key`, if it keeps them where that costs less than to
    /// [change](Medium::write) them: on disk, where the older ones are
    /// then neither read nor written. `told` hears of the newest value
    /// before.
    ///
    /// # Errors
    ///
    /// As [`Medium::write`].
    fn overlay(
        &mut self,
        _key: &[u8],
        _row: (Version, Option<&[u8]>),
        _told: impl FnOnce(Option<&[u8]>),
    ) -> Result<Laid, Self::Error> {
        Ok(Laid::Not)
    }

    /// Passes every key to `sweep`, which may change its versions, and
    /// keeps what [`Swept`] says.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep a key; the keys before it may be swept
    /// and the rest not.
    fn sweep(
        &mut self,
        newest: Version,
        sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), Self::Error>;

    /// Every key whose versions are due, with when, if
    /// it can tell without reading what every key holds. It may give a key
    /// more than once, and earlier than it is due, but not later alone.
    ///
    /// # Errors
    ///
    /// When it cannot read them.
    fn listed(&self) -> Result<Option<Vec<DueKey>>, Self::Error> {
        Ok(None)
    }

    /// Passes `key` and its versions, if it keeps the key and `due` holds
    /// for them, to `sweep`, which may change them, and keeps what
    /// [`Swept`] says: as [`Medium::sweep`] does for every key. `due`
    /// says whether `sweep` may change them at all: a medium need not ask
    /// it, but one in memory reads with it first, so that a key not due
    /// costs no copy of what a clone shares. Returns what `sweep` told
    /// beside [`Swept`], or `None` when it did not pass the key to it.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep the key.
    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, Self::Error>;

    /// Moves every key at or after `at` into `into`, which keeps no keys,
    /// and hands it back.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep a key; the keys may then be in either.
    fn split_off(&mut self, at: &[u8], into: Self, newest: Version) -> Result<Self, Self::Error>
    where
        Self: Sized;

    /// Keeps `keys`, which are none newer than `newest`, in place of its
    /// own: a medium in memory takes them as they are.
    ///
    /// # Errors
    ///
    /// When it cannot keep a key; it may then hold part of either.
    fn refill(&mut self, keys: Memory, newest: Version) -> Result<(), Self::Error> {
        self.sweep(newest, |_, _| Swept::Gone)?;
        for (key, versions) in keys.0.into_entries() {
            self.write(&key, newest, |kept| *kept = versions)?;
        }
        Ok(())
    }

    /// A copy of its keys to put into the store it keeps them in, if it
    /// keeps them in one and changes them in memory: a checkpoint of the
    /// store holds the keys of the last refresh it
    /// [adopted](Self::adopt). The one before is stale from now on.
    fn refresh(&mut self) -> Option<Refresh> {
        None
    }

    /// Has the store hold what `refreshed` put into it, unless that is
    /// stale, or many keys changed since: it is then to note those first.
    ///
    /// # Errors
    ///
    /// When the store took a checkpoint since the refresh began.
    fn adopt(&mut self, refreshed: Refreshed) -> Result<Adopted, Self::Error> {
        Ok(Adopted::Stale(refreshed.into_outgrown()))
    }

    /// The checkpoints of the store it keeps its keys in, if it keeps them
    /// in one: what a checkpoint holds survives a restart. In memory,
    /// `None`.
    fn checkpoints(&mut self) -> Option<Checkpoints<'_>> {
        None
    }

    /// The owner's bytes of its store's newest checkpoint, if it keeps
    /// its keys in a store that has one.
    fn checkpointed(&self) -> Option<&[u8]> {
        None
    }

    /// The graph kept beside its keys, read from its store as the
    /// checkpoint the store opened at holds it, if it keeps its keys in a
    /// store that keeps one.
    ///
    /// # Errors
    ///
    /// When the graph cannot be read.
    fn read_graph(&mut self) -> Result<Option<Partitions>, Self::Error> {
        Ok(None)
    }

    /// Its keys as its store's newest checkpoint holds them, to read as
    /// they were while it goes on changing: `None` in memory, or before
    /// the first checkpoint.
    ///
    /// # Errors
    ///
    /// When the checkpoint's head cannot be read or does not decode.
    fn checkpointed_keys(&self) -> Result<Option<CheckpointedTree>, TreeError> {
        Ok(None)
    }
}

/// A [`Medium`] that parts its keys into lanes, spans side by side, to be
/// changed each in a thread of its own and made one again.
pub trait Lanes: Medium + Send {
    /// Moves its keys into lanes, parted before each of `cuts`, in order:
    /// one more than there are cuts. Until they [unite](Self::unite) again
    /// it is of no use, and each is to be read and changed only at the keys
    /// of its own.
    fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self>
    where
        Self: Sized;

    /// Takes the keys of `lanes` back, all it was last
    /// [parted](Self::part) into.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn unite(&mut self, lanes: Vec<Self>) -> Result<(), Self::Error>
    where
        Self: Sized;
}

/// What [`Medium::overlay`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Laid {
    /// Nothing, and `told` heard nothing.
    Not,
    /// It put the version over the others. The key has versions to forget
    /// at another horizon than before, if this is one.
    Over(Option<Version>),
}

/// What to count keys by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Measure {
    /// The bytes they take.
    Bytes,
    /// How many hold a value.
    Values,
}

impl Measure {
    /// This measure of `weight`.
    const fn of(self, weight: Weight) -> u64 {
        match self {
            Self::Bytes => weight.bytes(),
            Self::Values => weight.counted(),
        }
    }
}

/// What sweeping did to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Swept {
    /// Nothing.
    Same,
    /// It changed the key's versions.
    Changed,
    /// The key goes.
    Gone,
}

/// Keys kept in memory, in key order.
///
/// A clone shares its keys with it, at the cost of a reference count:
/// each copies only what the other changes after.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memory(CowMap<Versions>);

impl Keys for Memory {
    type Error = Infallible;
    type Range<'a> = MemoryRange<'a>;

    fn versions(&self, key: &[u8], _: Depth) -> Result<Option<History<'_>>, Infallible> {
        Ok(self.0.get(key).map(History::from))
    }

    fn versions_each<'a>(
        &'a self,
        keys: &Packed,
        _: Depth,
        mut see: impl FnMut(usize, Option<History<'a>>),
    ) -> Result<(), Infallible> {
        self.0
            .each(keys, |place, kept| see(place, kept.map(History::from)));
        Ok(())
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        _: Depth,
    ) -> MemoryRange<'a> {
        MemoryRange(
            is_ordered(start, end)
                .then(|| self.0.walk(order, start, end))
                .into_iter()
                .flatten(),
        )
    }

    fn count(&self) -> u64 {
        u64::try_from(self.0.len()).unwrap_or(u64::MAX)
    }

    /// Summed down two paths of its tree: what it holds of a key is no
    /// newer than `newest`, so the newest version is the one to count.
    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        _: Version,
    ) -> Result<u64, Infallible> {
        Ok(if is_ordered(start, end) {
            self.0.weigh(start, end).counted()
        } else {
            0
        })
    }

    /// Found down one path of its tree.
    fn nth_holding(
        &self,
        start: Bound<&[u8]>,
        index: u64,
        _: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, Infallible> {
        Ok(self.0.nth(start, index).map(Cow::Borrowed))
    }

    fn first_holding(
        &self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, Infallible> {
        first_tallied(self, order, (start, end), newest)
    }

    /// The tally of its tree: what it holds of a key is no newer than
    /// `newest`.
    fn footprint(&self, _: Version) -> Result<Footprint, Infallible> {
        Ok(Footprint::new(self.bytes()))
    }

    /// Found down one path of its tree.
    fn reaching(&self, bytes: u64, _: Version) -> Result<Option<Cow<'_, [u8]>>, Infallible> {
        Ok(self.reaching_by(Measure::Bytes, bytes).map(Cow::Borrowed))
    }
}

impl Memory {
    /// Takes `key` and its versions out, if it keeps them.
    pub(super) fn take(&mut self, key: &[u8]) -> Option<Versions> {
        self.0.remove(key)
    }

    /// The bytes its keys take.
    pub(super) fn bytes(&self) -> u64 {
        self.0.bytes()
    }

    /// How many keys it keeps.
    pub(super) const fn len(&self) -> usize {
        self.0.len()
    }

    /// What its keys between two bounds weigh.
    fn weigh(&self, (start, end): (Bound<&[u8]>, Bound<&[u8]>)) -> Weight {
        self.0.weigh(start, end)
    }

    /// Its first `most` keys between two bounds.
    fn first(&self, (start, end): (Bound<&[u8]>, Bound<&[u8]>), most: usize) -> Vec<Vec<u8>> {
        let keys = self.0.range(start, end).take(most);
        keys.map(|(key, _)| key.to_vec()).collect()
    }

    /// The first key with which its keys up to it measure `target`, one at
    /// least.
    fn reaching_by(&self, measure: Measure, target: u64) -> Option<&[u8]> {
        // The tree finds the key that takes the keys up to it past a count.
        let past = target.saturating_sub(1);
        match measure {
            Measure::Bytes => self.0.reaching(past),
            Measure::Values => self.0.nth(Bound::Unbounded, past),
        }
    }

    /// Its keys at or after `at`, taken out.
    fn part_off(&mut self, at: &[u8]) -> Self {
        Self(self.0.split_off(at))
    }

    /// The keys of `run`, which are in their order, each once.
    fn build(run: impl IntoIterator<Item = (Vec<u8>, Versions)>) -> Self {
        Self(CowMap::build(run))
    }

    /// Takes the keys of `under` between two bounds, which hold all of them,
    /// but those it has there itself.
    fn lay_under(&mut self, between: (&[u8], Option<&[u8]>), under: Self) {
        self.replace(between, |own| under.with(own));
    }

    /// Its keys and those of `over`, which has a key that both have.
    fn with(mut self, over: Self) -> Self {
        if self.0.is_empty() {
            return over;
        }
        for (key, versions) in over.0.into_entries() {
            self.keep(&key, versions);
        }
        self
    }

    /// Takes what `change` makes of its keys between two bounds in their
    /// place: keys between the two again.
    fn replace(&mut self, (start, end): (&[u8], Option<&[u8]>), change: impl FnOnce(Self) -> Self) {
        let mut own = self.part_off(start);
        let above = end.map(|end| own.part_off(end));
        self.0.join(change(own).0);
        self.0.join(above.unwrap_or_default().0);
    }

    /// Keeps `versions` as the versions of `key`.
    pub(super) fn keep(&mut self, key: &[u8], versions: Versions) {
        self.0.update(key, |kept| *kept = versions);
    }
}

impl Medium for Memory {
    fn write(
        &mut self,
        key: &[u8],
        _: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), Infallible> {
        self.0.update(key, change);
        Ok(())
    }

    fn set_all(
        &mut self,
        _: Version,
        run: impl Iterator<Item = (Vec<u8>, Versions)>,
    ) -> Result<(), Infallible> {
        let mut last = None;
        let run = Self::build(run.inspect(|(key, _)| last = Some(key.clone())));
        let first = run.first((Bound::Unbounded, Bound::Unbounded), 1).pop();
        if let (Some(first), Some(last)) = (first, last) {
            let end = [last.as_slice(), &[0]].concat();
            self.replace((&first, Some(&end)), |own| own.with(run));
        }
        Ok(())
    }

    fn sweep(
        &mut self,
        _: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), Infallible> {
        self.0
            .retain(|key, versions| sweep(key, versions) != Swept::Gone);
        Ok(())
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        _: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, Infallible> {
        // Swept where it lies, in one walk down the map: a copy would cost
        // the versions' and, put back, a second walk.
        let mut told = None;
        self.0.prune(key, due, |versions| {
            let (swept, tells) = sweep(key, versions);
            told = Some(tells);
            match swept {
                Swept::Gone => Keep::Dropped,
                Swept::Same | Swept::Changed => Keep::Kept,
            }
        });
        Ok(told)
    }

    fn split_off(&mut self, at: &[u8], _: Self, _: Version) -> Result<Self, Infallible> {
        Ok(self.part_off(at))
    }

    fn refill(&mut self, keys: Self, _: Version) -> Result<(), Infallible> {
        *self = keys;
        Ok(())
    }
}

impl Lanes for Memory {
    fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        self.0.part(cuts).into_iter().map(Self).collect()
    }

    fn unite(&mut self, lanes: Vec<Self>) -> Result<(), Infallible> {
        for lane in lanes {
            self.0.join(lane.0);
        }
        Ok(())
    }
}

/// The keys of [`Memory`] between two bounds.
#[derive(Debug)]
pub struct MemoryRange<'a>(
    std::iter::Flatten<std::option::IntoIter<oleaph_cow::Range<'a, Versions>>>,
);

impl<'a> Iterator for MemoryRange<'a> {
    type Item = Result<Record<'a>, Infallible>;

    fn next(&mut self) -> Option<Self::Item> {
        let (key, versions) = self.0.next()?;
        Some(Ok((Cow::Borrowed(key), versions.into())))
    }
}

/// What never fails, as what it holds.
///
/// A state on [`Memory`] reads and applies without fail, but through the
/// same calls as a state on disk, which return a [`Result`]: this takes
/// the value out.
pub trait Sure {
    /// What it holds.
    type Output;

    /// What it holds.
    fn sure(self) -> Self::Output;
}

impl<T> Sure for Result<T, Infallible> {
    type Output = T;

    fn sure(self) -> T {
        match self {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PACKED, Pack as _, Versions, Weigh as _};
    use crate::Version;

    /// The history of a key that wrote each of `values`, one version each.
    fn history(values: &[Option<usize>]) -> Versions {
        let mut history = Versions::default();
        for (version, value) in (1..).zip(values) {
            let value = value.map(|len| vec![7; len].into_boxed_slice());
            history.write(Version::new(version), value);
        }
        history
    }

    #[test]
    fn a_small_value_written_once_packs_and_reads_back_the_same() {
        for len in [0, 1, PACKED] {
            let whole = history(&[Some(len)]);
            let parts = whole.pack().expect("a small value");
            assert_eq!(Versions::unpack(parts), whole);
            assert_eq!(Versions::weight_of(parts, b"key"), whole.weight(b"key"));
        }
    }

    #[test]
    fn a_longer_history_and_a_longer_value_stay_apart() {
        let apart: [&[Option<usize>]; 5] = [
            &[],
            &[None],
            &[Some(PACKED + 1)],
            &[Some(1), Some(1)],
            &[Some(1), None],
        ];
        for values in apart {
            assert_eq!(history(values).pack(), None, "{values:?}");
        }
    }
}
