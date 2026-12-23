//! Keys kept in fields on disk, but for those changed since: see
//! [`oleaph_field`].

use std::borrow::Cow;
use std::ops::Bound;
use std::path::Path;

use oleaph_crypto::merkle::{Digest, Plot};
use oleaph_field::{Changes, FieldError, Fields};

pub use self::gathering::{Gathered, Gathering};
use self::label::{from, key_of, label, labels};
use self::layers::Layers;
pub use self::layers::{Shelf, Shelved, Shelving};
pub use self::mending::Mend;
pub use self::range::FieldedRange;
pub use self::stock::{StateLeaves, Stock};
use super::cow::{Weigh as _, Weight};
use super::paged::decode;
use super::sweeping::sweep_in_batches;
use super::{
    History, Keeping, Keys, Medium, Memory, PagedError, Sure as _, Swept, holding_of_all,
    nth_holding_of_all, reaching_of_all,
};
use crate::state::{Footprint, Version, Versions};

mod gathering;
mod label;
mod layers;
mod mending;
mod range;
mod stock;

/// Keys kept in [`Fields`], a tree over the state among them: each key's
/// [`Versions`] as [`Versions::encode`] writes them, under its
/// [label](Fielded::label) in that tree.
///
/// What changes stays in memory until it is [gathered](Fielded::gathering)
/// into new fields. A field is written whole, so gathering a key costs
/// less the more keys near it changed: the longer changes stay, the less
/// is written, and the more memory they take.
///
/// Until the first are gathered it keeps every key in memory, as [`Memory`]
/// does: for good, if none ever are.
///
/// With a directory, it is kept through a restart by
/// [layers](Fielded::shelving) over its fields: each holds what the keys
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
    fn versions(&self, key: &[u8], newest: Version) -> Result<Option<Versions>, PagedError> {
        let content = self.fields.get(&label(key))?;
        content.map(|bytes| decode(&bytes, newest)).transpose()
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

    /// No keys yet, whose fields are to be in the directory `dir`.
    ///
    /// # Errors
    ///
    /// When the directory cannot be read.
    pub fn new(dir: &Path) -> Result<Self, PagedError> {
        let (fields, _) = Fields::open(dir, labels(), &[])?;
        Ok(Self {
            changed: Memory::default(),
            kept: Some(Kept {
                fields,
                weight: Weight::ZERO,
                layers: Layers::default(),
            }),
        })
    }

    /// The same keys, those it adds or takes into fields from now on in the
    /// directory `dir`: for one that has none.
    ///
    /// # Errors
    ///
    /// When it has a directory, or `dir` cannot be read.
    pub fn housed(self, dir: &Path) -> Result<Self, PagedError> {
        if self.kept.is_some() {
            return Err(FieldError::Stale.into());
        }
        let Self { kept, .. } = Self::new(dir)?;
        Ok(Self { kept, ..self })
    }

    /// About how many bytes the keys take whose [labels](Self::label) are
    /// from `first` to `last`.
    #[must_use]
    pub fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        let (from, to) = (key_of(first), key_of(last));
        let from = from.map_or(Bound::Unbounded, Bound::Included);
        let to = to.map_or(Bound::Unbounded, Bound::Included);
        let changed = self.changed.0.weigh(from, to).bytes();
        let fields = self.fields();
        changed.saturating_add(fields.map_or(0, |fields| fields.extent(first, last)))
    }

    /// Makes its keys what `parts` say, no version newer than `newest`, and
    /// gives those that changed or went.
    ///
    /// # Errors
    ///
    /// When a content does not decode, and then nothing changed, or a key
    /// cannot be read.
    pub fn mend(&mut self, parts: &[Mend], newest: Version) -> Result<Vec<Vec<u8>>, PagedError> {
        let changes = mending::changes(self, parts, newest)?;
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

    /// How many bytes the keys changed since they were gathered take, as
    /// [`Footprint`] counts them: about what they take in memory.
    #[must_use]
    pub fn changed(&self) -> Footprint {
        Footprint::new(self.changed.0.bytes())
    }

    /// The keys of the field most of whose bytes changed, to take into new
    /// ones in its place: `None` when no key changed, or all are to stay in
    /// memory. The first takes all there are.
    ///
    /// It copies those that changed. They go on changing meanwhile: only
    /// what is still as it was then leaves memory in the end.
    #[must_use]
    pub fn gathering(&self) -> Option<Gathering> {
        Gathering::most(&self.kept.as_ref()?.fields, &self.changed.0)
    }

    /// Puts the fields that took some keys in place of those they were in,
    /// and leaves what they took out of memory. It holds the same after.
    ///
    /// # Errors
    ///
    /// When the fields those keys were in are no longer there: it is left
    /// as it was.
    pub fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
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

    /// What changed since the last layer, to be written as the next: from
    /// then on a [`Shelf`] names all it held now. `None` without a
    /// directory.
    ///
    /// It copies nothing but the names of the keys: writing it goes on
    /// apart. Another started before it is [added](Fielded::shelved) goes by
    /// none: it holds every key in memory, and the first is not added
    /// anymore.
    #[must_use]
    pub fn shelving(&mut self) -> Option<Shelving> {
        let kept = self.kept.as_mut()?;
        let gathered = (&kept.fields, kept.weight);
        Some(kept.layers.next(gathered, &self.changed.0))
    }

    /// Adds the layer that was written, which later ones go by, unless
    /// another was started or the keys split since.
    pub fn shelved(&mut self, shelved: &Shelved) {
        if let Some(kept) = &mut self.kept {
            kept.layers.add(shelved);
        }
    }

    /// Takes the files out of the directory that neither it needs nor
    /// `last`, what it was last kept as: none while a layer is being
    /// written, which may need others.
    ///
    /// # Errors
    ///
    /// When a file cannot be taken out.
    pub fn clear(&mut self, last: &Shelf) -> Result<(), PagedError> {
        let Some(kept) = &mut self.kept else {
            return Ok(());
        };
        Ok(kept.layers.clear(&kept.fields, last)?)
    }

    /// The keys that `shelf` names in the directory `dir`, with the plots
    /// of its fields, in order: a tree over the state has them, and then
    /// what [changed](oleaph_field::Changes) since. No version is newer than
    /// `newest`. It takes every other file out of the directory.
    ///
    /// # Errors
    ///
    /// When a file is missing or cannot be read.
    pub fn open(
        dir: &Path,
        shelf: &Shelf,
        newest: Version,
    ) -> Result<(Self, Vec<Plot>), PagedError> {
        let (fields, plots) = Fields::open(dir, labels(), shelf.fields())?;
        let (layers, changed) = Layers::open(&fields, shelf, newest)?;
        fields.sweep(&shelf.ids().collect::<Vec<_>>())?;
        let opened = Self {
            changed: Memory(changed),
            kept: Some(Kept {
                fields,
                weight: shelf.weight(),
                layers,
            }),
        };
        Ok((opened, plots))
    }

    /// Every key and its versions, in order, or `None` where one cannot be
    /// read.
    fn held(&self) -> impl Iterator<Item = Option<(Cow<'_, [u8]>, History<'_>)>> {
        self.range(Bound::Unbounded, Bound::Unbounded, Version::new(u64::MAX))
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

/// By their labels, as a tree over the state asks.
impl Changes for Fielded {
    fn since(&self, start: &[u8]) -> impl Iterator<Item = (Vec<u8>, Option<Digest>)> {
        from(start)
            .into_iter()
            .flat_map(|from| self.changed.0.range(from, Bound::Unbounded))
            .map(|(key, versions)| (label(key), digest(&versions.into())))
    }

    fn of(&self, key: &[u8]) -> Option<Digest> {
        digest(&self.changed.0.get(key_of(key)?)?.into())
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

    fn versions(&self, key: &[u8], newest: Version) -> Result<Option<History<'_>>, PagedError> {
        match (self.changed.0.get(key), self.gathered()) {
            (Some(changed), _) => Ok(Some(History::from(changed)).filter(|kept| kept.count() > 0)),
            (None, Some(kept)) => Ok(kept.versions(key, newest)?.map(History::from)),
            (None, None) => Ok(None),
        }
    }

    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> FieldedRange<'a> {
        let first = match start {
            Bound::Included(key) => Bound::Included(label(key)),
            Bound::Excluded(key) => Bound::Excluded(label(key)),
            Bound::Unbounded => Bound::Unbounded,
        };
        let first = first.as_ref().map(Vec::as_slice);
        FieldedRange::new((start, end), newest, || {
            let gathered = self.fields().map(|fields| fields.leaves(first));
            (self.changed.0.range(start, end), gathered)
        })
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
            None => kept.versions(key, newest)?,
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
            .versions(key, newest)?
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
            for record in self.range(Bound::Included(at), Bound::Unbounded, newest) {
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
            let (mut right, _) = kept.fields.beside(&[])?;
            kept.fields.split_off(&label(at), &mut right)?;
            kept.layers.left(right.ids().collect(), &kept.fields);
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
