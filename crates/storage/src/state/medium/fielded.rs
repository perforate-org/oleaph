//! Keys kept in fields on disk, but for those changed since: see
//! [`oleaph_field`].

use std::borrow::Cow;
use std::ops::Bound;
use std::path::Path;

use oleaph_crypto::merkle::Digest;
use oleaph_field::{Changes, Fields};

pub use self::gathering::{Gathered, Gathering};
use self::label::{from, key_of, label, labels};
pub use self::range::FieldedRange;
use super::cow::{CowMap, Weigh as _, Weight};
use super::paged::decode;
use super::sweeping::sweep_in_batches;
use super::{
    History, Keeping, Keys, Medium, Memory, PagedError, Swept, holding_of_all, reaching_of_all,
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
#[derive(Debug)]
pub struct Fielded {
    fields: Fields,
    /// What the keys changed since they were gathered hold now: no
    /// versions at all for a key that is gone, which the fields may have.
    changed: CowMap<Versions>,
    /// What all the keys weigh together.
    weight: Weight,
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
            fields,
            changed: CowMap::default(),
            weight: Weight::ZERO,
        })
    }

    /// The fields: what the keys held but for those that changed since.
    #[must_use]
    pub const fn fields(&self) -> &Fields {
        &self.fields
    }

    /// How many bytes the keys changed since they were gathered take, as
    /// [`Footprint`] counts them: about what they take in memory.
    #[must_use]
    pub fn changed(&self) -> Footprint {
        Footprint::new(self.changed.bytes())
    }

    /// The keys of the field most of whose bytes changed, to take into new
    /// ones in its place: `None` when no key changed. The first takes all
    /// there are.
    ///
    /// It copies those that changed. They go on changing meanwhile: only
    /// what is still as it was then leaves memory in the end.
    #[must_use]
    pub fn gathering(&self) -> Option<Gathering> {
        Gathering::most(&self.fields, &self.changed)
    }

    /// Puts the fields that took some keys in place of those they were in,
    /// and leaves what they took out of memory. It holds the same after.
    ///
    /// # Errors
    ///
    /// When the fields those keys were in are no longer there: it is left
    /// as it was.
    pub fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        self.fields.install(gathered.merged())?;
        gathered.settle(&mut self.changed);
        Ok(())
    }

    /// The versions of `key` in the fields, if they hold it.
    fn gathered(&self, key: &[u8], newest: Version) -> Result<Option<Versions>, PagedError> {
        let content = self.fields.get(&label(key))?;
        content.map(|bytes| decode(&bytes, newest)).transpose()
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

/// By their labels, as a tree over the state asks.
impl Changes for Fielded {
    fn since(&self, start: &[u8]) -> impl Iterator<Item = (Vec<u8>, Option<Digest>)> {
        from(start)
            .into_iter()
            .flat_map(|from| self.changed.range(from, Bound::Unbounded))
            .map(|(key, versions)| (label(key), digest(&versions.into())))
    }

    fn of(&self, key: &[u8]) -> Option<Digest> {
        digest(&self.changed.get(key_of(key)?)?.into())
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
        match self.changed.get(key) {
            Some(changed) => Ok(Some(History::from(changed)).filter(|kept| kept.count() > 0)),
            None => Ok(self.gathered(key, newest)?.map(History::from)),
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
            (self.changed.range(start, end), self.fields.leaves(first))
        })
    }

    fn count(&self) -> u64 {
        self.weight.keys()
    }

    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> Result<u64, PagedError> {
        if (start, end) == (Bound::Unbounded, Bound::Unbounded) {
            Ok(self.weight.counted())
        } else {
            holding_of_all(self, (start, end), newest)
        }
    }

    fn keeping(&self) -> Keeping {
        Keeping::InPages
    }

    fn footprint(&self, _: Version) -> Result<Footprint, PagedError> {
        Ok(Footprint::new(self.weight.bytes()))
    }

    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        reaching_of_all(self, bytes, newest)
    }
}

impl Medium for Fielded {
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        let gathered = match self.changed.get(key) {
            Some(_) => None,
            None => self.gathered(key, newest)?,
        };
        let mut without = self.weight;
        let mut now = Weight::ZERO;
        self.changed.update(key, |kept| {
            if let Some(gathered) = gathered {
                *kept = gathered;
            }
            without = without.minus(weight(key, kept));
            change(kept);
            now = weight(key, kept);
        });
        self.weight = without.plus(now);
        Ok(())
    }

    fn sweep(
        &mut self,
        newest: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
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
    /// since stays so.
    fn split_off(
        &mut self,
        at: &[u8],
        mut into: Self,
        newest: Version,
    ) -> Result<Self, PagedError> {
        let mut moved = Weight::ZERO;
        for record in self.range(Bound::Included(at), Bound::Unbounded, newest) {
            let (key, versions) = record?;
            moved = moved.plus(weight(&key, &versions.into_versions()));
        }
        self.fields.split_off(&label(at), &mut into.fields)?;
        into.changed = self.changed.split_off(at);
        into.weight = moved;
        self.weight = self.weight.minus(moved);
        Ok(into)
    }

    fn refill(&mut self, keys: Memory, _: Version) -> Result<(), PagedError> {
        self.fields.clear();
        self.weight = keys.0.weigh(Bound::Unbounded, Bound::Unbounded);
        self.changed = keys.0;
        Ok(())
    }
}
