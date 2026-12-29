//! Keys kept in fields on disk, but for those changed since: see
//! [`oleaph_field`].

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec::Order;
use oleaph_cow::{Weigh as _, Weight};
use oleaph_crypto::merkle::Digest;
use oleaph_field::{Bounds, FieldError, FieldId, Fields, Written};

pub use self::gathering::{Gathered, Gathering, Gathers};
pub use self::housing::Housing;
use self::label::{NAMING, key_of, keys, label, labels};
use self::layers::Layers;
pub use self::layers::{Shelf, Shelved, Shelving};
pub use self::mending::Mend;
pub use self::range::FieldedRange;
pub use self::stock::{StateLeaves, Stock};
use super::paged::read;
use super::sweeping::sweep_in_batches;
use super::{
    History, Keeping, Keys, Lanes, Medium, Memory, PagedError, Sure as _, Swept,
    first_holding_of_all, holding_of_all, nth_holding_of_all, reaching_of_all,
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
mod stock;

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
    /// What all the keys weigh together, those changed since as they are:
    /// nothing before the first are gathered.
    weight: Weight,
    layers: Layers,
}

impl Kept {
    /// The versions of `key` in the fields, if they hold it.
    fn versions(
        &self,
        key: &[u8],
        newest: Version,
    ) -> Result<Option<History<'static>>, PagedError> {
        let content = self.fields.get(&label(key))?;
        content.map(|bytes| read(bytes, newest)).transpose()
    }

    /// What each lane goes by of it, parted before each of `cuts`: the same
    /// fields, and all that the keys weigh, so that what those of the lane
    /// weigh less since shows.
    fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        let lane = |layers| Self {
            fields: self.fields.clone(),
            weight: self.weight,
            layers,
        };
        self.layers.part(cuts).into_iter().map(lane).collect()
    }

    /// Takes in what changed in `lane`, since the keys weighed `before`.
    fn join(&mut self, before: Weight, lane: Self) {
        self.weight = self.weight.plus(lane.weight).minus(before);
        self.layers.join(lane.layers);
    }
}

/// What `versions`, those of `key`, weigh: nothing if there are none.
fn weight(key: &[u8], versions: &Versions) -> Weight {
    if versions.count() == 0 {
        Weight::ZERO
    } else {
        versions.weight(key)
    }
}

impl Fielded {
    /// The label of `key` in the tree over a state.
    #[must_use]
    pub fn label(key: &[u8]) -> Vec<u8> {
        label(key)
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
            kept: Some(Kept {
                fields,
                weight: Weight::ZERO,
                layers: Layers::default(),
            }),
        })
    }

    /// Makes its keys what `parts` say, no version newer than `newest`, and
    /// gives those that changed or went.
    ///
    /// # Errors
    ///
    /// When a content does not decode, and then nothing changed, or a key
    /// cannot be read.
    pub fn mend(&mut self, parts: &[Mend], newest: Version) -> Result<Vec<Vec<u8>>, PagedError> {
        let changes = mending::changes(parts, newest, |start, end| {
            let held = self.range(start, end, Depth::whole(newest));
            held.map(|record| Ok(record?.0.into_owned())).collect()
        })?;
        let mut keys = Vec::with_capacity(changes.len());
        for (key, versions) in changes {
            if versions.is_some() {
                self.set(&key, newest, versions)?;
            } else {
                let _gone = self.sweep_key(&key, newest, |_| true, |_, _| (Swept::Gone, ()))?;
            }
            keys.push(key);
        }
        Ok(keys)
    }

    /// The fields: what the keys held but for those that changed since.
    /// `None` while every key is in memory.
    #[must_use]
    pub fn fields(&self) -> Option<&Fields> {
        self.gathered().map(|kept| &kept.fields)
    }

    /// The directory, once some keys were gathered in it.
    fn gathered(&self) -> Option<&Kept> {
        self.kept.as_ref().filter(|kept| !kept.fields.is_empty())
    }

    /// The keys within `within`, bounds of labels, that changed since they
    /// were gathered, by their labels: what [`oleaph_field::tend`] takes.
    #[must_use]
    pub fn written(&self, within: &Bounds) -> Vec<Written> {
        let (start, end) = keys(within);
        let written = self.changed.0.range(start, end);
        written
            .map(|(key, versions)| (label(key), digest(&versions.into())))
            .collect()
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
                fields,
                weight: shelf.weight(),
                layers,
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
        if self.kept.is_some() {
            let mut all = Memory::default();
            let newest = Version::new(u64::MAX);
            for record in self.range(Bound::Unbounded, Bound::Unbounded, Depth::whole(newest)) {
                let (key, versions) = record?;
                let versions = versions.into_versions().into_owned();
                all.write(&key, newest, |kept| *kept = versions).sure();
            }
            self.changed = all;
        }
        let new = Self::new(dir)?;
        if let Some(kept) = &new.kept {
            kept.fields.sweep(&[])?;
        }
        self.kept = new.kept;
        Ok(())
    }

    fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        let (from, to) = (key_of(first), key_of(last));
        let from = from.map_or(Bound::Unbounded, Bound::Included);
        let to = to.map_or(Bound::Unbounded, Bound::Included);
        let changed = self.changed.0.weigh(from, to).bytes();
        let fields = self.fields();
        changed.saturating_add(fields.map_or(0, |fields| fields.extent(first, last)))
    }

    fn shelving(&mut self) -> Option<Shelving> {
        let kept = self.kept.as_mut()?;
        let gathered = (&kept.fields, kept.weight);
        Some(kept.layers.next(gathered, &self.changed.0))
    }

    fn shelved(&mut self, shelved: &Shelved) {
        if let Some(kept) = &mut self.kept {
            kept.layers.add(shelved);
        }
    }

    fn tidy(&mut self, kept: &[&Shelf]) -> Result<(), PagedError> {
        let Some(own) = &mut self.kept else {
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

    fn gathering(&self) -> Option<Gathering> {
        Gathering::most(&self.kept.as_ref()?.fields, &self.changed.0)
    }

    fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        let kept = self.kept.as_mut().ok_or(FieldError::Stale)?;
        let first = kept.fields.is_empty();
        let before: Vec<_> = kept.fields.ids().collect();
        kept.fields.install(gathered.merged())?;
        if first {
            kept.weight = self.changed.0.weigh(Bound::Unbounded, Bound::Unbounded);
            gathered.bury(&mut self.changed.0);
        }
        kept.layers.left(before, &kept.fields);
        gathered.settle(&mut self.changed.0);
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

    fn unite(&mut self, lanes: Vec<Self>) {
        let (changed, others): (_, Vec<_>) = lanes
            .into_iter()
            .map(|lane| (lane.changed, lane.kept))
            .unzip();
        self.changed.unite(changed);
        if let Some(kept) = &mut self.kept {
            let before = kept.weight;
            for lane in others.into_iter().flatten() {
                kept.join(before, lane);
            }
        }
    }
}

/// Sweeps `keys`, all in memory, and has `layers` note those that change.
fn sweep_noting(
    keys: &mut Memory,
    mut layers: Option<&mut Layers>,
    newest: Version,
    mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
) {
    let noting = |key: &[u8], versions: &mut Versions| {
        let swept = sweep(key, versions);
        if let Some(layers) = layers.as_mut().filter(|_| swept != Swept::Same) {
            layers.write(key);
        }
        swept
    };
    keys.sweep(newest, noting).sure();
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
            .map_or_else(|| self.changed.count(), |kept| kept.weight.keys())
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
                Ok(kept.weight.counted())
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
        Ok(Footprint::new(kept.weight.bytes()))
    }

    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        match self.gathered() {
            None => Ok(self.changed.reaching(bytes, newest).sure()),
            Some(_) => reaching_of_all(self, bytes, newest),
        }
    }
}

impl Medium for Fielded {
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        if let Some(kept) = &mut self.kept {
            kept.layers.write(key);
        }
        let Some(kept) = self.kept.as_mut().filter(|kept| !kept.fields.is_empty()) else {
            self.changed.write(key, newest, change).sure();
            return Ok(());
        };
        let held = match self.changed.0.get(key) {
            Some(_) => None,
            None => kept.versions(key, newest)?.map(History::into_owned),
        };
        let mut all = kept.weight;
        self.changed.0.update(key, |versions| {
            if let Some(held) = held {
                *versions = held;
            }
            all = all.minus(weight(key, versions));
            change(versions);
            all = all.plus(weight(key, versions));
        });
        kept.weight = all;
        Ok(())
    }

    fn sweep(
        &mut self,
        newest: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
        if self.gathered().is_none() {
            let layers = self.kept.as_mut().map(|kept| &mut kept.layers);
            sweep_noting(&mut self.changed, layers, newest, sweep);
            return Ok(());
        }
        sweep_in_batches(self, newest, &mut sweep, |fielded, key, versions| {
            fielded.set(key, newest, versions)
        })
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        if self.gathered().is_none() {
            let swept = self.changed.sweep_key(key, newest, due, sweep).sure();
            if let Some(kept) = self.kept.as_mut().filter(|_| swept.is_some()) {
                kept.layers.write(key);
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

    /// Writes the keys at or after `at` that are in fields into fields of
    /// `into`, and those left of the field `at` is in anew: a key changed
    /// since stays so. They go into memory if `into` has no directory.
    fn split_off(
        &mut self,
        at: &[u8],
        mut into: Self,
        newest: Version,
    ) -> Result<Self, PagedError> {
        let mut read = Memory::default();
        if self.gathered().is_some() {
            for record in self.range(Bound::Included(at), Bound::Unbounded, Depth::whole(newest)) {
                let (key, versions) = record?;
                let versions = versions.into_versions().into_owned();
                read.write(&key, newest, |kept| *kept = versions).sure();
            }
        }
        let changed = self.changed.split_off(at, Memory::default(), newest).sure();
        into.changed = changed;
        let Some(kept) = &mut self.kept else {
            return Ok(into);
        };
        let moved = read.0.weigh(Bound::Unbounded, Bound::Unbounded);
        let before: Vec<_> = kept.fields.ids().collect();
        if let Some(right) = &mut into.kept {
            kept.fields.split_off(&label(at), &mut right.fields)?;
            right.weight = moved;
        } else if !kept.fields.is_empty() {
            kept.fields.truncate(&label(at))?;
            into.changed = read;
        }
        kept.weight = kept.weight.minus(moved);
        kept.layers.left(before, &kept.fields);
        kept.layers.end();
        Ok(into)
    }

    fn refill(&mut self, keys: Memory, _: Version) -> Result<(), PagedError> {
        if let Some(kept) = &mut self.kept {
            let before: Vec<_> = kept.fields.ids().collect();
            kept.fields.clear();
            kept.weight = Weight::ZERO;
            kept.layers.left(before, &kept.fields);
            kept.layers.end();
        }
        self.changed = keys;
        Ok(())
    }
}
