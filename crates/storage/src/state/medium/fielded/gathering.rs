//! Taking keys that changed into fields, away from the thread that applies
//! writes.

use std::ops::Bound;

use oleaph_field::{Fields, Merged, Merging};

use super::label::{keys, label};
use crate::state::Versions;
use crate::state::medium::cow::{CowMap, Keep};
use crate::state::medium::paged::encode;
use crate::state::medium::{History, PagedError};

/// Keys side by side that changed, with what they hold now.
type Taken = Vec<(Vec<u8>, Versions)>;

/// Keys to take into fields: see
/// [`Fielded::gathering`](super::Fielded::gathering).
#[derive(Debug)]
pub struct Gathering {
    merging: Merging,
    taken: Taken,
}

impl Gathering {
    /// The keys of the field of `fields` most of whose bytes `changed`, or
    /// all there are if there is none yet: `None` when no key changed.
    pub(super) fn most(fields: &Fields, changed: &CowMap<Versions>) -> Option<Self> {
        let bounds: Vec<_> = fields.bounds().collect();
        let spans = bounds.iter().map(keys).enumerate();
        let most = spans.max_by_key(|(_, (start, end))| changed.weigh(*start, *end).bytes());
        let (which, (start, end)) = most.map_or_else(
            || (0..0, (Bound::Unbounded, Bound::Unbounded)),
            |(at, span)| (at..at.saturating_add(1), span),
        );
        let taken: Taken = changed
            .range(start, end)
            .map(|(key, versions)| (key.to_vec(), History::from(versions).into_owned()))
            .collect();
        let merging = fields.merging(which);
        (!taken.is_empty()).then_some(Self { merging, taken })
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
/// [`Fielded::install`](super::Fielded::install).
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

    /// Notes in `changed`, which held every key as the first fields were
    /// written, which of them are gone since.
    pub(super) fn bury(&self, changed: &mut CowMap<Versions>) {
        for (key, _) in &self.taken {
            changed.update(key, |_| {});
        }
    }

    /// Takes the keys out of `changed` that are as the fields took them.
    pub(super) fn settle(&self, changed: &mut CowMap<Versions>) {
        for (key, versions) in &self.taken {
            changed.prune(key, |now| now == versions, |_| Keep::Dropped);
        }
    }
}
