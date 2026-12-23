//! Keys kept in fields on disk, but for those changed since: see
//! [`oleaph_field`].

use std::borrow::Cow;
use std::ops::Bound;
use std::path::Path;

use oleaph_crypto::merkle::Digest;
use oleaph_field::{Changes, FieldError, Fields};

pub use self::gathering::{Gathered, Gathering};
use self::label::{from, key_of, label, labels};
pub use self::range::FieldedRange;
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
mod range;

/// Keys kept in [`Fields`], a tree over the state among them: each key's
/// [`Versions`] as [`Versions::encode`] writes them, under its
/// [label](Fielded::label) in that tree.
///
/// What changes stays in memory until it is [gathered](Fielded::gathering)
/// into new fields. A field is written whole, so gathering a key costs
/// less the more keys near it changed: the longer changes stay, the less
/// is written, and the more memory they take.
///
/// Without a directory for its fields, as by [`Default`], it keeps every
/// key in memory for good, as [`Memory`] does.
///
/// A clone shares its fields and its keys with it, and each goes on with
/// what it changes and gathers after.
#[derive(Debug, Clone, Default)]
pub struct Fielded {
    /// What the keys changed since they were gathered hold now: no
    /// versions at all for a key that is gone, which the fields may have.
    /// Without fields, all there is.
    changed: Memory,
    gathered: Option<Kept>,
}

/// Keys kept in fields.
#[derive(Debug, Clone)]
struct Kept {
    fields: Fields,
    /// What all the keys weigh together, those changed since as they are.
    weight: Weight,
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
            gathered: Some(Kept {
                fields,
                weight: Weight::ZERO,
            }),
        })
    }

    /// The fields: what the keys held but for those that changed since.
    /// `None` when it keeps every key in memory.
    #[must_use]
    pub fn fields(&self) -> Option<&Fields> {
        self.gathered.as_ref().map(|kept| &kept.fields)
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
        Gathering::most(self.fields()?, &self.changed.0)
    }

    /// Puts the fields that took some keys in place of those they were in,
    /// and leaves what they took out of memory. It holds the same after.
    ///
    /// # Errors
    ///
    /// When the fields those keys were in are no longer there: it is left
    /// as it was.
    pub fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        let kept = self.gathered.as_mut().ok_or(FieldError::Stale)?;
        kept.fields.install(gathered.merged())?;
        gathered.settle(&mut self.changed.0);
        Ok(())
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
            gathered: None,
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

/// The digest of the leaf of a key that holds `versions`, if it holds any.
fn digest(versions: &History<'_>) -> Option<Digest> {
    (versions.count() > 0).then(|| versions.digest())
}

impl Keys for Fielded {
    type Error = PagedError;
    type Range<'a> = FieldedRange<'a>;

    fn versions(&self, key: &[u8], newest: Version) -> Result<Option<History<'_>>, PagedError> {
        match (self.changed.0.get(key), &self.gathered) {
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
        self.gathered
            .as_ref()
            .map_or_else(|| self.changed.count(), |kept| kept.weight.keys())
    }

    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> Result<u64, PagedError> {
        match &self.gathered {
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
        match &self.gathered {
            None => Ok(self.changed.nth_holding(start, index, newest).sure()),
            Some(_) => nth_holding_of_all(self, start, index, newest),
        }
    }

    fn keeping(&self) -> Keeping {
        self.gathered
            .as_ref()
            .map_or(Keeping::InMemory, |_| Keeping::InPages)
    }

    fn footprint(&self, newest: Version) -> Result<Footprint, PagedError> {
        let Some(kept) = &self.gathered else {
            return Ok(self.changed.footprint(newest).sure());
        };
        Ok(Footprint::new(kept.weight.bytes()))
    }

    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        match &self.gathered {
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
        let Some(kept) = &mut self.gathered else {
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
        if self.gathered.is_none() {
            self.changed.sweep(newest, sweep).sure();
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
        if self.gathered.is_none() {
            return Ok(self.changed.sweep_key(key, newest, due, sweep).sure());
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
    /// since stays so. `into` is to have a directory too, or neither.
    fn split_off(
        &mut self,
        at: &[u8],
        mut into: Self,
        newest: Version,
    ) -> Result<Self, PagedError> {
        let mut moved = Weight::ZERO;
        if self.gathered.is_some() {
            for record in self.range(Bound::Included(at), Bound::Unbounded, newest) {
                let (key, versions) = record?;
                moved = moved.plus(weight(&key, &versions.into_versions()));
            }
        }
        match (&mut self.gathered, &mut into.gathered) {
            (None, None) => {}
            (Some(kept), Some(right)) => {
                kept.fields.split_off(&label(at), &mut right.fields)?;
                kept.weight = kept.weight.minus(moved);
                right.weight = moved;
            }
            (Some(_), None) | (None, Some(_)) => return Err(FieldError::Order.into()),
        }
        into.changed = self.changed.split_off(at, into.changed, newest).sure();
        Ok(into)
    }

    fn refill(&mut self, keys: Memory, _: Version) -> Result<(), PagedError> {
        if let Some(kept) = &mut self.gathered {
            kept.fields.clear();
            kept.weight = keys.0.weigh(Bound::Unbounded, Bound::Unbounded);
        }
        self.changed = keys;
        Ok(())
    }
}
