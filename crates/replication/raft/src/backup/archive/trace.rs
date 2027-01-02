//! Playing all that an archive holds again, to see whether this release does
//! with every command what the one that wrote the archive did.

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_cft::{Footprint, Index};
use oleaph_codec::Reader;
use oleaph_levels::Release;
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use crate::backup::archive::format::{Manifest, Section, sections};
use crate::backup::archive::library::Find;
use crate::backup::archive::{Archive, BASES, Broken, Early, LOG, Result, bases, number};
use crate::backup::rewind::deed::Deed;
use crate::backup::rewind::{Played, Rewind, Unplayable};
use crate::replica::cft::machine::Held;
use crate::snapshot::codec::Meta as _;

/// What one entry did as it played again.
#[derive(Debug)]
pub struct Trace<'a> {
    shard: ShardId,
    index: Index,
    deed: &'a Deed,
    footprint: Footprint,
    recorded: Option<Footprint>,
}

/// Whether the replica that recorded a shard came to the same by an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Likeness {
    /// It did.
    Alike,
    /// It did not: this entry, or one since the last that was alike, does
    /// something else here.
    Astray,
    /// The archive does not tell.
    Untold,
}

impl Trace<'_> {
    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// Which entry of the shard's log it was.
    #[must_use]
    pub const fn index(&self) -> u64 {
        self.index.get()
    }

    /// What it did.
    #[must_use]
    pub const fn deed(&self) -> &Deed {
        self.deed
    }

    /// All that the shard's entries did up to it, in short: two releases that
    /// give the same did the same.
    #[must_use]
    pub const fn footprint(&self) -> u128 {
        self.footprint.get()
    }

    /// Whether the replica that the archive has an image of from there came to
    /// the same.
    #[must_use]
    pub fn likeness(&self) -> Likeness {
        match self.recorded {
            None => Likeness::Untold,
            Some(recorded) if recorded == self.footprint => Likeness::Alike,
            Some(_) => Likeness::Astray,
        }
    }
}

/// A base of a shard, as far as it says what the shard's entries did.
struct Landmark {
    name: String,
    index: Index,
    footprint: Footprint,
}

/// The shards on their way, and who is told of each entry.
struct Playing<T> {
    rewind: Rewind,
    /// What the replicas that made the images came to, by where that was.
    recorded: BTreeMap<(ShardId, Index), Footprint>,
    told: T,
}

impl<T: FnMut(Trace<'_>)> Playing<T> {
    /// Plays `section`: what became of its last entry.
    fn play(&mut self, section: &Section) -> Result<Played, Unplayable> {
        let shard = section.shard();
        let mut last = Played::Known;
        for (index, entry) in section.entries() {
            last = self.rewind.play(shard, index, entry)?;
            if last == Played::Unborn {
                break;
            }
            if last == Played::Before {
                self.tell(shard, index);
            }
        }
        Ok(last)
    }

    /// Tells of the entry at `index` of `shard`, which just played.
    fn tell(&mut self, shard: ShardId, index: Index) {
        let recorded = self.recorded.get(&(shard, index)).copied();
        if let Some((deed, footprint)) = self.rewind.last(shard) {
            (self.told)(Trace {
                shard,
                index,
                deed,
                footprint,
                recorded,
            });
        }
    }
}

/// Playing an archive again.
#[derive(Debug, Clone)]
pub struct Retrace(Archive);

impl Retrace {
    /// That of `archive`.
    #[must_use]
    pub const fn of(archive: Archive) -> Self {
        Self(archive)
    }

    /// Plays all entries of every shard again, from its first image on, and
    /// tells `told` what each did.
    ///
    /// The bodies of the apps they called are those that `find` finds in the
    /// meta shard as the archive has it last. The states are made again in
    /// memory. Nothing plays of an archive that holds no such shard.
    ///
    /// # Errors
    ///
    /// When it cannot be read, a file is damaged, or entries are missing.
    pub fn play(&self, find: Find, told: impl FnMut(Trace<'_>)) -> Result<()> {
        let library = Arc::new(self.0.library(Deadline::MAX, find));
        let mut rewind = Rewind::to(Deadline::MAX).reading_from(library);
        let mut recorded = BTreeMap::new();
        for shard in self.0.vault.names(BASES)? {
            let Some(shard) = number(&shard).map(ShardId::new) else {
                continue;
            };
            let landmarks = self.landmarks(shard)?;
            if let Some(first) = landmarks.first() {
                rewind.start(&self.0.image(&bases(shard), &first.name)?)?;
            }
            let known = landmarks.into_iter();
            recorded.extend(known.map(|known| ((shard, known.index), known.footprint)));
        }
        let mut playing = Playing {
            rewind,
            recorded,
            told,
        };
        let mut early = Early::default();
        for name in self.0.pages(Deadline::from_nanos(0))? {
            early.extend(self.0.read(LOG, &name, sections)?);
            early.play(|section| playing.play(section))?;
        }
        early.missing(|section| playing.play(section))?;
        Ok(())
    }

    /// The bases of `shard`, in order.
    fn landmarks(&self, shard: ShardId) -> Result<Vec<Landmark>> {
        let folder = bases(shard);
        let names = self.0.vault.names(&folder)?.into_iter();
        let landmark = |name: String| {
            let base = self.0.read(&folder, &name, Manifest::decode)?;
            let held = Held::read(Release::OURS, &mut Reader::new(base.meta()));
            let held = held.map_err(|error| self.0.damaged(&folder, &name, error))?;
            let footprint = held.footprint();
            let (index, _) = held.into_applied();
            Ok::<_, Broken>(Landmark {
                name,
                index,
                footprint,
            })
        };
        names.map(landmark).collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_cft::{Footprint, Index};
    use oleaph_shard::ShardId;

    use super::{Likeness, Trace};
    use crate::backup::rewind::deed::{Deed, What};

    #[test]
    fn an_entry_is_held_against_the_image_taken_there() {
        let deed = Deed::new(What::Pledge);
        let here = Footprint::new(1);
        let elsewhere = Footprint::new(2);
        let like = |recorded| Trace {
            shard: ShardId::new(1),
            index: Index::new(7),
            deed: &deed,
            footprint: here,
            recorded,
        };
        assert_eq!(like(None).likeness(), Likeness::Untold);
        assert_eq!(like(Some(here)).likeness(), Likeness::Alike);
        assert_eq!(like(Some(elsewhere)).likeness(), Likeness::Astray);
        assert_eq!(like(None).footprint(), here.get());
        assert_eq!(like(None).deed().what(), What::Pledge);
    }
}
