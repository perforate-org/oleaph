//! What a replica keeps of what its shard changed.

use std::sync::Arc;

use oleaph_shard::Shard;
use oleaph_storage::Deadline;

use crate::{Changes, Error, Forgotten, Look};

/// About how many bytes of changes are read at once.
const MOST: usize = 1 << 20;

/// How often changes are looked for that were forgotten just then.
const LOOKS: u32 = 3;

/// A shard as it is by now, and what its feed finds of what it changed, if its
/// space has that kept.
pub type Found = (Shard, Option<Result<Look, Forgotten>>);

/// What a replica knows of what its shard changed in some time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum History {
    /// The space does not have it kept.
    Unkept,
    /// It has not all of it, only what committed after this moment.
    Forgotten(Deadline),
    /// All of it up to some moment, which may be before the one asked for.
    Changed {
        /// The shard as of that moment, or later: one that was split by then
        /// is what is left of it.
        shard: Shard,
        /// What it changed.
        changes: Changes,
    },
}

impl History {
    /// Reads what `look` finds, while the replica goes on, which may forget it
    /// meanwhile.
    ///
    /// # Errors
    ///
    /// When `look` fails, or what it finds cannot be read.
    pub fn read<E: From<Error>>(mut look: impl FnMut() -> Result<Found, E>) -> Result<Self, E> {
        let mut looks = 1..LOOKS;
        loop {
            let (shard, found) = look()?;
            let found = match found {
                None => return Ok(Self::Unkept),
                Some(Err(forgotten)) => return Ok(Self::Forgotten(forgotten.since())),
                Some(Ok(found)) => found,
            };
            match found.read(MOST) {
                Ok(changes) => return Ok(Self::Changed { shard, changes }),
                Err(error) if error.is_gone() && looks.next().is_some() => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// What keeps what a shard changed, to be asked for it.
pub trait Recorded {
    /// Some of what the shard changed after the first of these moments, up to
    /// the second, as this replica applied it: it ends early where more could
    /// still commit, unless by `pledged`, up to which this replica pledged that
    /// nothing does. One that keeps none of it says that it is not kept.
    ///
    /// # Errors
    ///
    /// When what it kept cannot be read.
    fn changed(&self, _time: (Deadline, Deadline), _pledged: Deadline) -> Result<History, Error> {
        Ok(History::Unkept)
    }
}

impl<T: Recorded + ?Sized> Recorded for Arc<T> {
    fn changed(&self, time: (Deadline, Deadline), pledged: Deadline) -> Result<History, Error> {
        T::changed(self, time, pledged)
    }
}
