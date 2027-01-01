//! Keys kept in fields on disk, but for those changed since: see
//! [`oleaph_field`].

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::convert::Infallible;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec::Order;
use oleaph_crypto::merkle::Digest;
use oleaph_field::{Bounds, FieldError, FieldId, Fields, Written};
use oleaph_hands::{most, split};

use self::gathering::{Freed, freed};
pub use self::gathering::{Gathered, Gathering, Gathers};
pub use self::housing::Housing;
use self::label::{NAMING, key_of, keys, label, labels};
use self::layers::Layers;
pub use self::layers::{Shelf, Shelved, Shelving};
pub use self::mending::{Mend, Mending};
pub use self::range::FieldedRange;
pub use self::sowing::{Sowing, Sown, Sows};
use self::stock::digests;
pub use self::stock::{StateLeaves, Stock};
use super::paged::read;
use super::sweeping::sweep_in_batches;
use super::tallies::{self, Crowded, Cutting, Tallies, Tally};
use super::{
    Areas, DueKey, History, Keeping, Keys, Lanes, Medium, Memory, PagedError, Sure as _, Swept,
    first_holding_of_all, holding_of_all, nth_holding_of_all, reaching_from,
};
use crate::command::txn::is_ordered;
use crate::state::medium::leaf::named;
use crate::state::{Depth, Footprint, Version, Versions};

mod gathering;
mod housing;
mod label;
mod layers;
mod mending;
mod range;
mod sowing;
mod stock;
#[cfg(test)]
mod stretches;

/// How many changed keys one thread hashes at a time: too few of them are not
/// worth handing over.
const HASHED: usize = 1 << 10;

/// Keys kept in [`Fields`], a tree over the state among them: each key's
/// [`Versions`] as [`Versions::encode`] writes them, under its
/// [label](Fielded::label) in that tree.
///
/// What changes stays in memory until it is [gathered](Gathers::gathering)
/// into new fields. A field is written whole, so gathering a key costs
/// less the more keys near it changed: the longer changes stay, the less
/// is written, and the more memory they take.
///
/// Until the first are gathered it keeps every key in memory, as [`Memory`]
/// does: for good, if none ever are.
///
/// With a directory, it is kept through a restart by
/// [layers](Housing::shelving) over its fields: each holds what the keys
/// changed since the one before hold.
///
/// A clone shares its fields and its keys with it, and each goes on with
/// what it changes and gathers after.
#[derive(Debug, Clone, Default)]
pub struct Fielded {
    /// What the keys changed since they were gathered hold now: no
    /// versions at all for a key that is gone, which the fields may have.
    /// Without fields, all there is.
    changed: Memory,
    /// The directory, if it has one.
    kept: Option<Kept>,
}

/// Keys kept in a directory.
#[derive(Debug, Clone)]
struct Kept {
    /// None before the first keys are gathered.
    fields: Fields,
    /// What all the keys weigh, those changed since as they are.
    tallies: Tallies,
    layers: Layers,
    dir: Dir,
    /// About how many bytes of changes it takes into fields at once.
    taking: u64,
}

/// Whose directory the fields are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dir {
    /// That of these keys alone.
    Own,
    /// That of the keys these were split off, until they are
    /// [housed](Housing::house): nothing is written there for these.
    Others,
}

impl Kept {
    /// In `fields`, a directory of its own, where no layer is yet.
    fn new(fields: Fields, tallies: Tallies) -> Self {
        Self {
            fields,
            tallies,
            layers: Layers::default(),
            dir: Dir::Own,
            taking: gathering::MOST,
        }
    }

    /// The versions of `key` in the fields, if they hold it.
    fn versions(
        &self,
        key: &[u8],
        newest: Version,
    ) -> Result<Option<History<'static>>, PagedError> {
        let content = self.fields.get(&label(key))?;
        content.map(|bytes| read(bytes, newest)).transpose()
    }

    /// What each lane goes by of it, parted before each of `cuts`.
    fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        let lanes = self.layers.part(cuts);
        let each = self.tallies.part(cuts);
        lanes
            .into_iter()
            .zip(each)
            .map(|(layers, tallies)| Self {
                fields: self.fields.clone(),
                tallies,
                layers,
                dir: self.dir,
                taking: self.taking,
            })
            .collect()
    }

    /// Takes in what changed in `lane`: the stretches that are to become
    /// two.
    fn join(&mut self, lane: Self) -> Vec<Crowded> {
        self.layers.join(lane.layers);
        self.tallies.join(lane.tallies)
    }
}

impl Fielded {
    /// The label of `key` in the tree over a state.
    #[must_use]
    pub fn label(key: &[u8]) -> Vec<u8> {
        label(key)
    }

    /// The labels of all keys there may be.
    #[must_use]
    pub fn labels() -> Bounds {
        labels()
    }

    /// The digest that tree has for the leaf of a key whose versions
    /// `content` holds, as [`Versions::encode`] writes them: `None` for bytes
    /// it does not write.
    #[must_use]
    pub fn named(content: &[u8]) -> Option<Digest> {
        named(content)
    }

    /// No keys yet, whose fields are to be in the directory `dir`.
    ///
    /// # Errors
    ///
    /// When the directory cannot be read.
    pub fn new(dir: &Path) -> Result<Self, PagedError> {
        let fields = Fields::open(dir, labels(), &[], NAMING)?;
        Ok(Self {
            changed: Memory::default(),
            kept: Some(Kept::new(fields, Tallies::default())),
        })
    }

    /// The same, which takes `bytes` of changes into fields at once, and
    /// tallies as many together: what tests see it do with few keys.
    #[cfg(test)]
    pub(in crate::state) fn taking(mut self, bytes: u64) -> Self {
        self.kept = self.kept.map(|kept| Kept {
            tallies: kept.tallies.of_at_most(bytes),
            taking: bytes,
            ..kept
        });
        self
    }

    /// As [`Gathers::gathering`], of about `most` bytes.
    fn gathering_of(&self, most: u64) -> Option<Gathering> {
        let kept = self.kept.as_ref().filter(|kept| kept.dir == Dir::Own)?;
        Gathering::most(&kept.fields, &self.changed.0, most)
    }

    /// The fields: what the keys held but for those that changed since.
    /// `None` while every key is in memory.
    #[must_use]
    pub fn fields(&self) -> Option<&Fields> {
        self.gathered().map(|kept| &kept.fields)
    }

    /// The keys as they were opened, or as they were last kept, unless they are
    /// not kept, or were split since.
    #[must_use]
    pub fn stock(&self) -> Option<Stock> {
        self.kept.as_ref()?.layers.files().map(Stock::new)
    }

    /// The directory, once some keys were gathered in it.
    fn gathered(&self) -> Option<&Kept> {
        self.kept.as_ref().filter(|kept| !kept.fields.is_empty())
    }

    /// What a tree over the keys goes by to
    /// [name](oleaph_field::replant) the files `gathered`, which are
    /// installed: the fields there are now, and the keys that changed since
    /// they were gathered. `None` when there are none.
    #[must_use]
    pub fn since(&self, gathered: &Gathered) -> Option<(&Fields, Vec<Written>)> {
        let written = self.written(gathered.merged().bounds());
        Some((self.fields()?, written))
    }

    /// The keys within `within`, bounds of labels, that changed since they
    /// were gathered, by their labels: what [`oleaph_field::tend`] takes.
    #[must_use]
    pub fn written(&self, within: &Bounds) -> Vec<Written> {
        let (start, end) = keys(within);
        let written = self.changed.0.range(start, end);
        let written = written.map(|(key, versions)| (key, History::from(versions)));
        let written: Vec<_> = written.collect();
        let some = written.chunks(HASHED).collect();
        let named = split(some, most(), |some| Ok::<_, Infallible>(hashed(some)));
        let named = named.unwrap_or_else(|never| match never {});
        named.into_iter().flatten().collect()
    }

    /// The labels from `first` to `last` of the keys, in order, each with the
    /// digest that the tree has for its leaf.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn digests(&self, first: &[u8], last: &[u8]) -> Result<Vec<(Vec<u8>, Digest)>, PagedError> {
        let held = self.fields().map(|fields| digests(fields, first, last));
        let mut held = held.transpose()?.unwrap_or_default();
        // No label is between one and that with a 0 after it.
        let end = [last, &[0]].concat();
        let within = Bounds::new(first.to_vec(), Some(end));
        for (label, digest) in self.written(&within) {
            let _older = match digest {
                Some(digest) => held.insert(label, digest),
                None => held.remove(&label),
            };
        }
        Ok(held.into_iter().collect())
    }

    /// The keys that `shelf` names in the directory `dir`, no version newer
    /// than `newest`. It takes every other file out of the directory but
    /// those `beside` name, what else is kept there: they go as
    /// [`Housing::tidy`] says.
    ///
    /// # Errors
    ///
    /// When a file is missing or cannot be read.
    pub fn open(
        dir: &Path,
        shelf: &Shelf,
        beside: &[&Shelf],
        newest: Version,
    ) -> Result<Self, PagedError> {
        let fields = Fields::open(dir, labels(), shelf.fields(), NAMING)?;
        let (mut layers, changed) = Layers::open(&fields, shelf, newest)?;
        let own: BTreeSet<FieldId> = shelf.ids().collect();
        let others = beside.iter().flat_map(|other| other.ids());
        let others: BTreeSet<FieldId> = others.filter(|id| !own.contains(id)).collect();
        fields.sweep(&own.union(&others).copied().collect::<Vec<_>>())?;
        layers.leave(others);
        Ok(Self {
            changed: Memory(changed),
            kept: Some(Kept {
                layers,
                ..Kept::new(fields, shelf.tallies().clone())
            }),
        })
    }

    /// Every key and its versions, in order, or `None` where one cannot be
    /// read.
    fn held(&self) -> impl Iterator<Item = Option<(Cow<'_, [u8]>, History<'_>)>> {
        self.range(
            Bound::Unbounded,
            Bound::Unbounded,
            Depth::whole(Version::new(u64::MAX)),
        )
        .map(Result::ok)
    }

    /// The tallies of its keys, all in memory.
    fn tallied(&self) -> Tallies {
        let held = self.changed.0.range(Bound::Unbounded, Bound::Unbounded);
        Tallies::of(
            held.map(|(key, versions)| Ok((key, Tally::of(key, &versions.whole())))),
            tallies::MOST,
        )
        .sure()
    }

    /// Makes two of a stretch of its keys that weighs too much, unless it is of
    /// one key.
    fn halve(&mut self, crowded: &Crowded) -> Result<(), PagedError> {
        let start = crowded.start();
        let kept = self.kept.as_ref();
        let after = kept.and_then(|kept| kept.tallies.after(start));
        let end = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
        self.cut(&Cutting::Middle(crowded), (Bound::Included(start), end))
    }

    /// Has a stretch start at `at`, unless that is before or after all its
    /// keys.
    fn part_at(&mut self, at: &[u8]) -> Result<(), PagedError> {
        let kept = self.kept.as_ref();
        let Some(start) = kept.and_then(|kept| kept.tallies.within(at)) else {
            return Ok(());
        };
        let within = (Bound::Included(start.as_slice()), Bound::Excluded(at));
        self.cut(&Cutting::Key(at), within)
    }

    /// Moves its keys into lanes as [`Lanes::part`] does, each to change most
    /// of its keys: where one starts, a stretch is read.
    fn part_apart(&mut self, cuts: &[Vec<u8>]) -> Result<Vec<Self>, PagedError> {
        if let Some(kept) = &mut self.kept {
            kept.tallies.apart();
        }
        cuts.iter().try_for_each(|cut| self.part_at(cut))?;
        Ok(self.part(cuts))
    }

    /// Cuts the stretch of the keys from `start` to `end` where `cutting` says.
    fn cut(
        &mut self,
        cutting: &Cutting<'_>,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Result<(), PagedError> {
        let cut = cutting.of(
            self.range(start, end, Depth::whole(Version::new(u64::MAX))),
            |key, history| Tally::of(key, &history.into_versions()),
        )?;
        if let Some((kept, cut)) = self.kept.as_mut().zip(cut) {
            kept.tallies.cut(cut);
        }
        Ok(())
    }

    /// Keeps in memory the keys `freed`, which are in no field any more, but
    /// for those that changed since.
    fn free(&mut self, freed: Freed) {
        for (key, versions) in freed {
            if self.changed.0.get(&key).is_some() {
                continue;
            }
            self.changed.keep(&key, versions);
            if let Some(kept) = &mut self.kept {
                kept.layers.write(&key);
            }
        }
    }

    /// Keeps `versions` as those of `key`, or none.
    fn set(
        &mut self,
        key: &[u8],
        newest: Version,
        versions: Option<Versions>,
    ) -> Result<(), PagedError> {
        self.write(key, newest, |kept| *kept = versions.unwrap_or_default())
    }
}

/// Whether they hold the same, wherever each keeps it: not if a key cannot
/// be read.
impl Housing for Fielded {
    fn house(&mut self, dir: &Path) -> Result<(), PagedError> {
        self.kept = Some(if let Some(kept) = &self.kept {
            Kept {
                taking: kept.taking,
                ..Kept::new(kept.fields.moved(dir)?, kept.tallies.clone())
            }
        } else {
            let fields = Fields::open(dir, labels(), &[], NAMING)?;
            fields.sweep(&[])?;
            Kept::new(fields, self.tallied())
        });
        Ok(())
    }

    fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        layers::extent(self.fields(), &self.changed.0, (first, last))
    }

    fn shelving(&mut self) -> Option<Shelving> {
        let kept = self.kept.as_mut().filter(|kept| kept.dir == Dir::Own)?;
        let gathered = (&kept.fields, &kept.tallies);
        Some(kept.layers.next(gathered, &self.changed.0))
    }

    fn shelved(&mut self, shelved: &Shelved) {
        if let Some(kept) = &mut self.kept {
            kept.layers.add(shelved);
        }
    }

    fn tidy(&mut self, kept: &[&Shelf]) -> Result<(), PagedError> {
        let Some(own) = self.kept.as_mut().filter(|own| own.dir == Dir::Own) else {
            return Ok(());
        };
        Ok(own.layers.clear(&own.fields, kept)?)
    }
}

impl PartialEq for Fielded {
    fn eq(&self, other: &Self) -> bool {
        self.held().eq(other.held())
    }
}

impl Eq for Fielded {}

/// Every key in memory, for good.
impl From<Memory> for Fielded {
    fn from(changed: Memory) -> Self {
        Self {
            changed,
            kept: None,
        }
    }
}

impl Gathers for Fielded {
    fn changed(&self) -> Footprint {
        Footprint::new(self.changed.0.bytes())
    }

    fn waiting(&self) -> usize {
        self.changed.0.len()
    }

    fn gathering(&self) -> Option<Gathering> {
        self.gathering_of(self.kept.as_ref()?.taking)
    }

    fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        let kept = self.kept.as_mut().ok_or(FieldError::Stale)?;
        let first = kept.fields.is_empty();
        let freed = gathered.freed()?;
        let before: Vec<_> = kept.fields.ids().collect();
        kept.fields.install(gathered.merged())?;
        kept.layers.left(before, &kept.fields);
        if first {
            gathered.bury(&mut self.changed.0, |key| kept.layers.write(key));
        }
        gathered.settle(&mut self.changed.0);
        self.free(freed);
        Ok(())
    }
}

/// Each lane reads the fields of them all, and holds the keys of its own that
/// changed since.
impl Lanes for Fielded {
    fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        let kept = self.kept.as_mut().map(|kept| kept.part(cuts));
        let mut kept = kept.into_iter().flatten();
        let lanes = self.changed.part(cuts).into_iter();
        lanes
            .map(|changed| Self {
                changed,
                kept: kept.next(),
            })
            .collect()
    }

    fn unite(&mut self, lanes: Vec<Self>) -> Result<(), PagedError> {
        let (changed, others): (_, Vec<_>) = lanes
            .into_iter()
            .map(|lane| (lane.changed, lane.kept))
            .unzip();
        self.changed.unite(changed).sure();
        let Some(kept) = &mut self.kept else {
            return Ok(());
        };
        let others = others.into_iter().flatten();
        let crowded: Vec<_> = others.flat_map(|lane| kept.join(lane)).collect();
        crowded
            .into_iter()
            .try_for_each(|crowded| self.halve(&crowded))
    }
}

/// Sweeps `keys`, all in memory, and has `kept` note those that change.
fn sweep_noting(
    keys: &mut Memory,
    mut kept: Option<&mut Kept>,
    newest: Version,
    mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
) {
    let noting = |key: &[u8], versions: &mut Versions| {
        let Some(kept) = kept.as_mut() else {
            return sweep(key, versions);
        };
        let was = Tally::of(key, versions);
        let swept = sweep(key, versions);
        if swept != Swept::Same {
            kept.layers.write(key);
            // It weighs less than it did.
            let _same = kept.tallies.shift(key, was, left(key, versions, swept));
        }
        swept
    };
    keys.sweep(newest, noting).sure();
}

/// What `key` weighs with what a sweep that did `swept` left of its
/// `versions`.
fn left(key: &[u8], versions: &Versions, swept: Swept) -> Tally {
    if swept == Swept::Gone {
        Tally::default()
    } else {
        Tally::of(key, versions)
    }
}

/// Each key of `some` by its label, with the digest of what it holds.
fn hashed(some: &[(&[u8], History<'_>)]) -> Vec<Written> {
    let named = |(key, versions): &(&[u8], History<'_>)| (label(key), digest(versions));
    some.iter().map(named).collect()
}

/// The digest of the leaf of a key that holds `versions`, if it holds any.
fn digest(versions: &History<'_>) -> Option<Digest> {
    (versions.count() > 0).then(|| versions.digest())
}

impl Keys for Fielded {
    type Error = PagedError;
    type Range<'a> = FieldedRange<'a>;

    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, PagedError> {
        match (self.changed.0.get(key), self.gathered()) {
            (Some(changed), _) => Ok(Some(History::from(changed)).filter(|kept| kept.count() > 0)),
            (None, Some(kept)) => Ok(kept.versions(key, depth.newest())?),
            (None, None) => Ok(None),
        }
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> FieldedRange<'a> {
        let (first, last) = order.ends(start, end);
        let first = match first {
            Bound::Included(key) => Bound::Included(label(key)),
            Bound::Excluded(key) => Bound::Excluded(label(key)),
            Bound::Unbounded => Bound::Unbounded,
        };
        let first = first.as_ref().map(Vec::as_slice);
        if !is_ordered(start, end) {
            return FieldedRange::empty();
        }
        let gathered = self.fields().map(|fields| fields.walk(order, first));
        let changed = self.changed.0.walk(order, start, end);
        FieldedRange::new(order, last, depth.newest(), (changed, gathered))
    }

    fn count(&self) -> u64 {
        self.gathered()
            .map_or_else(|| self.changed.count(), |kept| kept.tallies.weight().keys())
    }

    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> Result<u64, PagedError> {
        match self.gathered() {
            None => Ok(self.changed.holding(start, end, newest).sure()),
            Some(kept) if (start, end) == (Bound::Unbounded, Bound::Unbounded) => {
                Ok(kept.tallies.weight().counted())
            }
            Some(_) => holding_of_all(self, (start, end), newest),
        }
    }

    fn nth_holding(
        &self,
        start: Bound<&[u8]>,
        index: u64,
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        match self.gathered() {
            None => Ok(self.changed.nth_holding(start, index, newest).sure()),
            Some(_) => nth_holding_of_all(self, start, index, newest),
        }
    }

    fn first_holding(
        &self,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        match self.gathered() {
            None => Ok(self.changed.first_holding(order, bounds, newest).sure()),
            Some(_) => first_holding_of_all(self, order, bounds, newest),
        }
    }

    fn keeping(&self) -> Keeping {
        self.gathered()
            .map_or(Keeping::InMemory, |_| Keeping::InPages)
    }

    fn footprint(&self, newest: Version) -> Result<Footprint, PagedError> {
        let Some(kept) = self.gathered() else {
            return Ok(self.changed.footprint(newest).sure());
        };
        Ok(Footprint::new(kept.tallies.weight().bytes()))
    }

    /// Found among the keys of one stretch.
    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        let Some(kept) = self.gathered() else {
            return Ok(self.changed.reaching(bytes, newest).sure());
        };
        let Some((start, before)) = kept.tallies.reaching(bytes) else {
            return Ok(None);
        };
        let from = Bound::Included(start.as_slice());
        reaching_from(self, (from, before), bytes, newest)
    }

    fn areas(&self) -> Option<Areas> {
        Some(self.kept.as_ref()?.tallies.areas())
    }
}

impl Medium for Fielded {
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        let Some(kept) = &mut self.kept else {
            self.changed.write(key, newest, change).sure();
            return Ok(());
        };
        kept.layers.write(key);
        let held = match self.changed.0.get(key) {
            Some(_) => None,
            None => kept.versions(key, newest)?.map(History::into_owned),
        };
        let (mut was, mut now) = (Tally::default(), Tally::default());
        self.changed.0.update(key, |versions| {
            if let Some(held) = held {
                *versions = held;
            }
            was = Tally::of(key, versions);
            change(versions);
            now = Tally::of(key, versions);
        });
        let crowded = kept.tallies.shift(key, was, now);
        crowded.map_or(Ok(()), |crowded| self.halve(&crowded))
    }

    fn sweep(
        &mut self,
        newest: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
        if self.gathered().is_none() {
            sweep_noting(&mut self.changed, self.kept.as_mut(), newest, sweep);
            return Ok(());
        }
        sweep_in_batches(self, newest, &mut sweep, |fielded, key, versions| {
            fielded.set(key, newest, versions)
        })
    }

    /// The fields list theirs, and what changed since is in memory. None
    /// without fields: a sweep of keys in memory changes them where they lie.
    fn listed(&self) -> Result<Option<Vec<DueKey>>, PagedError> {
        let Some(kept) = self.gathered() else {
            return Ok(None);
        };
        let held = kept.fields.dated()?;
        let held = held
            .iter()
            .filter_map(|(label, at)| Some((key_of(label)?.to_vec(), Version::new(*at))));
        let changed = &self.changed.0;
        let changed = changed.walk(Order::Ascending, Bound::Unbounded, Bound::Unbounded);
        let changed =
            changed.filter_map(|(key, versions)| Some((key.to_vec(), versions.whole().due()?)));
        Ok(Some(held.chain(changed).collect()))
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        if self.gathered().is_none() {
            let (mut was, mut now) = (Tally::default(), Tally::default());
            let weighing = |swept_key: &[u8], versions: &mut Versions| {
                was = Tally::of(swept_key, versions);
                let (swept, tells) = sweep(swept_key, versions);
                now = left(swept_key, versions, swept);
                (swept, tells)
            };
            let swept = self.changed.sweep_key(key, newest, due, weighing).sure();
            if let Some(kept) = self.kept.as_mut().filter(|_| swept.is_some()) {
                kept.layers.write(key);
                let _same = kept.tallies.shift(key, was, now);
            }
            return Ok(swept);
        }
        let Some(versions) = self
            .versions(key, Depth::whole(newest))?
            .map(History::into_versions)
            .filter(|versions| due(versions))
        else {
            return Ok(None);
        };
        let mut versions = versions.into_owned();
        let (swept, tells) = sweep(key, &mut versions);
        match swept {
            Swept::Same => {}
            Swept::Changed => self.set(key, newest, Some(versions))?,
            Swept::Gone => self.set(key, newest, None)?,
        }
        Ok(Some(tells))
    }

    /// Neither reads nor writes more than what it takes to part the stretch
    /// and the plot that `at` is within. The keys it hands on are in the
    /// files they were in: those are linked in the directory of `into`, if
    /// it has one, or else once they are [housed](Housing::house).
    fn split_off(&mut self, at: &[u8], into: Self, newest: Version) -> Result<Self, PagedError> {
        self.part_at(at)?;
        let changed = self.changed.split_off(at, Memory::default(), newest).sure();
        let mut right = Self {
            changed,
            kept: None,
        };
        if let Some(kept) = &mut self.kept {
            let before: Vec<_> = kept.fields.ids().collect();
            let tallies = kept.tallies.split_off(at);
            let (fields, across) = kept.fields.split_off(&label(at))?;
            kept.layers.left(before, &kept.fields);
            kept.layers.end();
            right.kept = Some(Kept {
                dir: Dir::Others,
                taking: kept.taking,
                ..Kept::new(fields, tallies)
            });
            let mut across = freed(&across)?;
            let after = across.split_off(across.partition_point(|(key, _)| key.as_slice() < at));
            self.free(across);
            right.free(after);
        }
        if let Some(home) = into.kept {
            let (fields, tallies) = match right.kept.take() {
                Some(kept) => (kept.fields.joining(&home.fields)?, kept.tallies),
                None => (home.fields, right.tallied()),
            };
            right.kept = Some(Kept {
                taking: home.taking,
                ..Kept::new(fields, tallies)
            });
        }
        Ok(right)
    }

    fn refill(&mut self, keys: Memory, _: Version) -> Result<(), PagedError> {
        self.changed = keys;
        let tallies = self.tallied();
        if let Some(kept) = &mut self.kept {
            let before: Vec<_> = kept.fields.ids().collect();
            kept.fields.clear();
            kept.tallies = tallies;
            kept.layers.left(before, &kept.fields);
            kept.layers.end();
        }
        Ok(())
    }
}
