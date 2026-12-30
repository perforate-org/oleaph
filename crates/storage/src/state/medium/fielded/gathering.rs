//! Taking keys that changed into fields, away from the thread that applies
//! writes.

use std::ops::Bound;

use oleaph_cow::{CowMap, Keep, Weigh as _};
use oleaph_crypto::merkle::between;
use oleaph_field::{FieldError, Fields, Leaf, Merged, Merging};

use super::label::{key_of, keys, label};
use crate::state::medium::PagedError;
use crate::state::medium::paged::{decode, encode};
use crate::state::{Footprint, Version, Versions};

/// What takes the keys that changed into [`Fields`], some at a time. None of
/// this changes what it holds.
pub trait Gathers {
    /// How many bytes the keys changed since they were gathered take, as
    /// [`Footprint`] counts them: about what they take in memory.
    #[must_use]
    fn changed(&self) -> Footprint;

    /// How many keys those are.
    #[must_use]
    fn waiting(&self) -> usize;

    /// The keys of the field most of whose bytes changed, to take into new
    /// ones in its place, or the first of them if they are many: `None` when
    /// no key changed, or all are to stay in memory.
    ///
    /// It copies those that changed. They go on changing meanwhile: only
    /// what is still as it was then leaves memory in the end.
    #[must_use]
    fn gathering(&self) -> Option<Gathering>;

    /// Puts the fields that took some keys in place of those they were in,
    /// and leaves what they took out of memory.
    ///
    /// # Errors
    ///
    /// When the fields those keys were in are no longer there: it is left
    /// as it was.
    fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError>;
}

/// Keys in no field any more, with what they hold.
pub(super) type Freed = Vec<(Vec<u8>, Versions)>;

/// What `leaves` of fields hold of keys.
///
/// # Errors
///
/// When one does not decode.
pub(super) fn freed(leaves: &[Leaf]) -> Result<Freed, PagedError> {
    let newest = Version::new(u64::MAX);
    let each = leaves.iter().map(|(label, content)| {
        let key = key_of(label).ok_or(FieldError::Order)?;
        Ok((key.to_vec(), decode(content, newest)?))
    });
    each.collect()
}

/// About how many bytes of changes are taken into fields at once: putting
/// those in place takes a busy thread longer the more there are.
pub(super) const MOST: u64 = 2 << 20;

/// Keys side by side that changed, with what they hold now.
type Taken = Vec<(Vec<u8>, Versions)>;

/// Keys to take into fields: see
/// [`Gathers::gathering`].
#[derive(Debug)]
pub struct Gathering {
    merging: Merging,
    taken: Taken,
}

impl Gathering {
    /// The keys of the field of `fields` most of whose bytes `changed`, or
    /// all there are if there is none yet, and the first of those if they
    /// are of more than `most` bytes: `None` when no key changed.
    pub(super) fn most(fields: &Fields, changed: &CowMap<Versions>, most: u64) -> Option<Self> {
        let bounds: Vec<_> = fields.bounds().collect();
        let spans = bounds.iter().map(keys).enumerate();
        let fullest = spans.max_by_key(|(_, (start, end))| changed.weigh(*start, *end).bytes());
        let (which, (start, end)) = fullest.map_or_else(
            || (0..0, (Bound::Unbounded, Bound::Unbounded)),
            |(at, span)| (at..at.saturating_add(1), span),
        );
        let mut room = most;
        let mut within = changed.range(start, end).peekable();
        let mut taken = Taken::new();
        while let Some((key, versions)) = within.next_if(|_| room > 0) {
            let versions = versions.whole().into_owned();
            room = room.saturating_sub(versions.weight(key).bytes());
            taken.push((key.to_vec(), versions));
        }
        let (last, _) = taken.last()?;
        let merging = fields.merging(which);
        // The rest are for another time.
        let merging = match within.next() {
            Some((next, _)) => merging.until(between(&label(last), &label(next))),
            None => merging,
        };
        Some(Self { merging, taken })
    }

    /// Writes the fields that take them, and has them on the disk. It takes
    /// as long as reading and writing some MiB does.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written: nothing is changed.
    pub fn write(self) -> Result<Gathered, PagedError> {
        let Self { merging, taken } = self;
        let changes: Vec<_> = taken
            .iter()
            .map(|(key, versions)| {
                let held = (versions.count() > 0).then(|| encode(versions));
                Ok((label(key), held.transpose()?))
            })
            .collect::<Result<_, PagedError>>()?;
        let merged = merging.write(changes)?;
        Ok(Gathered { merged, taken })
    }
}

/// Fields that took what changed: see
/// [`Gathers::install`].
#[derive(Debug)]
pub struct Gathered {
    merged: Merged,
    taken: Taken,
}

impl Gathered {
    /// The fields, which a tree over the state is to
    /// [name](oleaph_field::replant) once they are installed.
    #[must_use]
    pub const fn merged(&self) -> &Merged {
        &self.merged
    }

    /// The keys after those it took that are in no field any more.
    ///
    /// # Errors
    ///
    /// When what one holds does not decode.
    pub(super) fn freed(&self) -> Result<Freed, PagedError> {
        freed(self.merged.freed())
    }

    /// Notes in `changed`, which held every key as the first fields were
    /// written, which of them are gone since, and tells `noted` each.
    pub(super) fn bury(&self, changed: &mut CowMap<Versions>, mut noted: impl FnMut(&[u8])) {
        for (key, _) in &self.taken {
            if changed.get(key).is_some() {
                continue;
            }
            changed.update(key, |_| {});
            noted(key);
        }
    }

    /// Takes the keys out of `changed` that are as the fields took them.
    pub(super) fn settle(&self, changed: &mut CowMap<Versions>) {
        for (key, versions) in &self.taken {
            changed.prune(key, |now| now == versions, |_| Keep::Dropped);
        }
    }
}
