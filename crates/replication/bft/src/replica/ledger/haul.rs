//! A state taken from the others, which may be larger than a member's
//! memory: the keys it took wait in a file until all of it is there.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::PathBuf;
use std::sync::Arc;

use oleaph_codec::DecodeError;
use oleaph_crypto::merkle::{Digest, Twig};
use oleaph_storage::{Fielded, Mend, Mending, PagedError, StateLeaves, Version};
use parking_lot::Mutex;

use crate::checkpoint::{Framed, Manifest};
use crate::rejection::Fault;
use crate::replica::certified::{StateTree, Touched};
use crate::replica::pieces::{read_leaves, write_leaves};
use crate::view::Height;

mod near;

pub(crate) use self::near::{Between, Near};

/// The keys that a member which takes a state has already.
pub(crate) trait Owns {
    /// Whether it has just the keys of the subtree `twig` where that lies.
    fn holds(&self, twig: &Twig) -> bool;

    /// The hashes of small subtrees that it has where `twig` lies.
    fn tips(&self, twig: &Twig) -> Vec<Digest>;

    /// Each key it has where `twig` lies, if they are few.
    fn near(&self, _twig: &Twig) -> Option<Near> {
        None
    }

    /// The height it has them as of, unless it may not know what changed
    /// since it last looked: what it said at one height is so for as long as
    /// it is at that.
    fn at(&self) -> Option<Height> {
        None
    }
}

/// One that has the subtrees it says, and names none.
#[cfg(test)]
impl<F: Fn(&Twig) -> bool> Owns for F {
    fn holds(&self, twig: &Twig) -> bool {
        self(twig)
    }

    fn tips(&self, _: &Twig) -> Vec<Digest> {
        Vec::new()
    }
}

/// How many of the subtrees that its tree keeps apart a ledger looks into at
/// most: a part of a state that is asked for by itself has fewer.
const FEW: usize = 128;

/// Of the subtrees that its tree keeps apart, as it was when it last named its
/// state.
impl Owns for super::Ledger {
    fn holds(&self, twig: &Twig) -> bool {
        self.tree.holds(twig) || {
            // It may be within one of those the tree keeps apart.
            let is_within = self.tips(twig).is_empty();
            let near = is_within.then(|| self.near(twig)).flatten();
            near.is_some_and(|near| near.holds(twig))
        }
    }

    fn tips(&self, twig: &Twig) -> Vec<Digest> {
        self.tree.tips(twig.first(), twig.last())
    }

    fn near(&self, twig: &Twig) -> Option<Near> {
        if self.tips(twig).len() > FEW {
            return None;
        }
        let keys = self.state.kv().medium();
        let leaves = keys.digests(twig.first(), twig.last());
        // One that cannot be read it does not have.
        leaves.ok().map(Near::of)
    }

    fn at(&self) -> Option<Height> {
        (self.touched == Touched::default()).then_some(self.height)
    }
}

/// Where the keys that a member took wait: the first in memory, and the rest
/// in a file that goes with the last of them.
#[derive(Debug, Default)]
pub(crate) struct Spool {
    /// Where the file is to be: without it, all of them stay in memory.
    dir: Option<PathBuf>,
    /// How many bytes may wait in memory yet.
    room: usize,
    file: Option<Arc<Mutex<File>>>,
}

/// Leaves that wait in a [`Spool`].
#[derive(Debug, Clone)]
pub(crate) enum Spooled {
    Here(StateLeaves),
    /// In the file, so many bytes from there on.
    There(Arc<Mutex<File>>, u64, usize),
}

/// How many bytes `leaves` are.
fn weigh(leaves: &StateLeaves) -> usize {
    let sizes = leaves.iter();
    sizes
        .map(|(label, content)| label.len().saturating_add(content.len()))
        .sum()
}

impl Spool {
    /// How many bytes wait in memory.
    const ROOM: usize = 16 << 20;

    /// One whose file is in the directory `dir`.
    pub(crate) const fn new(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            room: Self::ROOM,
            file: None,
        }
    }

    /// Has `leaves` wait: in memory too when the file cannot be written.
    pub(crate) fn keep(&mut self, leaves: StateLeaves) -> Spooled {
        let room = self.room.checked_sub(weigh(&leaves));
        if let (Some(room), Some(_)) = (room, &self.dir) {
            self.room = room;
            return Spooled::Here(leaves);
        }
        let written = self.write(&leaves).ok().flatten();
        written.unwrap_or(Spooled::Here(leaves))
    }

    /// Writes `leaves` at the end of the file, if it may have one.
    fn write(&mut self, leaves: &StateLeaves) -> io::Result<Option<Spooled>> {
        let Some(dir) = &self.dir else {
            return Ok(None);
        };
        let file = match &self.file {
            Some(file) => Arc::clone(file),
            None => Arc::new(Mutex::new(tempfile::tempfile_in(dir)?)),
        };
        let mut bytes = Vec::new();
        write_leaves(leaves, &mut bytes)?;
        let mut end = file.lock();
        let at = end.seek(SeekFrom::End(0))?;
        end.write_all(&bytes)?;
        drop(end);
        self.file = Some(Arc::clone(&file));
        Ok(Some(Spooled::There(file, at, bytes.len())))
    }
}

impl Spooled {
    /// The leaves.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    fn read(&self) -> io::Result<StateLeaves> {
        match self {
            Self::Here(leaves) => Ok(leaves.clone()),
            Self::There(file, at, len) => {
                let mut bytes = vec![0; *len];
                let mut file = file.lock();
                let _at = file.seek(SeekFrom::Start(*at))?;
                file.read_exact(&mut bytes)?;
                drop(file);
                read_leaves(&bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            }
        }
    }
}

/// Some keys of a state taken from the others.
#[derive(Debug, Clone)]
pub(crate) enum Load {
    /// Those of this subtree, which the member's own tree has.
    Own(Twig),
    /// These, which it took.
    Taken(Spooled),
}

/// A [`Load`], with whether anything goes between it and the one before, for
/// one that has the keys it had.
pub(crate) type Placed = (Between, Load);

impl Load {
    /// The subtree of the keys, and what makes those of the one that takes
    /// them these, where it has just those of a subtree that `holds` says.
    ///
    /// # Errors
    ///
    /// When it does not have its own, or they cannot be read.
    fn part(&self, holds: impl Fn(&Twig) -> bool) -> io::Result<(Twig, Mend)> {
        let part = match self {
            Self::Own(twig) => holds(twig).then(|| {
                let (first, last) = (twig.first().to_vec(), twig.last().to_vec());
                (twig.clone(), Mend::Stay(first, last))
            }),
            Self::Taken(leaves) => {
                let leaves = leaves.read()?;
                Twig::over(&leaves, Fielded::named).map(|twig| (twig, Mend::Are(leaves)))
            }
        };
        part.ok_or_else(Haul::another)
    }
}

/// A state taken from the others: what its manifest names, of which it
/// has only the keys that the one that takes it does not hold.
#[derive(Debug, Clone)]
pub(crate) struct Haul {
    /// All but the keys, framed.
    framed: Vec<u8>,
    /// The root of the tree over the keys.
    keys: Digest,
    /// The keys, in their order.
    loads: Vec<Placed>,
    /// The height of the one that takes it when that had what these say it
    /// has.
    by: Option<Height>,
}

impl Haul {
    /// How many bytes of the keys it took change those of a member at once.
    const BULK: usize = 1 << 20;

    /// The state of the chunks `framed` holds, and of `loads`, the keys
    /// whose tree has the root `keys`.
    pub(crate) fn new(framed: Vec<u8>, keys: Digest, loads: Vec<Load>) -> Self {
        let loads = loads.into_iter().map(|load| (Between::Unsought, load));
        Self::placed((framed, keys), None, loads.collect())
    }

    /// The same, of `loads` that say what one that takes it has at the height
    /// `by`.
    pub(crate) fn placed(
        (framed, keys): (Vec<u8>, Digest),
        by: Option<Height>,
        loads: Vec<Placed>,
    ) -> Self {
        Self {
            framed,
            keys,
            loads,
            by,
        }
    }

    /// All but the keys, framed.
    pub(crate) fn framed(&self) -> &[u8] {
        &self.framed
    }

    /// The root of the tree over the keys.
    #[cfg(test)]
    pub(crate) const fn keys(&self) -> Digest {
        self.keys
    }

    /// The keys, in their order.
    #[cfg(test)]
    pub(crate) fn loads(&self) -> Vec<Load> {
        let loads = self.loads.iter();
        loads.map(|(_, load)| load.clone()).collect()
    }

    /// What makes the keys of one that has its own these.
    #[cfg(test)]
    pub(crate) fn parts(&self) -> impl Iterator<Item = io::Result<Mend>> + '_ {
        let parts = self.loads.iter().map(|(_, load)| load.part(|_| true));
        parts.map(|part| Ok(part?.1))
    }

    /// The keys, as one without any takes them.
    #[cfg(test)]
    pub(crate) fn all(&self) -> Fielded {
        let own = super::Ledger::new(oleaph_shard::ShardState::default());
        let given = self.given(Fielded::default(), &own, |_| false);
        given.unwrap().0
    }

    /// `keys`, those of `own`, which takes it, made its own, and the tree over
    /// them: that of `own` is up to date.
    ///
    /// They are written into files on the way, some at a time, whenever
    /// `is_due` says so: all of them may be more than its memory.
    ///
    /// # Errors
    ///
    /// When they are not the keys of the state, or one cannot be read or
    /// written.
    pub(crate) fn given(
        &self,
        keys: Fielded,
        own: &super::Ledger,
        is_due: impl Fn(&Mending) -> bool,
    ) -> io::Result<(Fielded, StateTree)> {
        let mut mending = Mending::new(keys, Version::new(u64::MAX));
        let mut tree = own.tree.clone();
        // What it says that `own` has is so, or to be looked at again.
        let is_so = self.by == Some(own.height());
        let mut twigs: Vec<Twig> = Vec::with_capacity(self.loads.len());
        // What it took goes together: each time, the keys that are between
        // are looked for.
        let (mut taken, mut bytes) = (StateLeaves::new(), 0_usize);
        let mut together = Between::Nothing;
        for (between, load) in &self.loads {
            let is_clear = is_so && *between == Between::Nothing;
            let (twig, part) = load.part(|twig| is_so || own.holds(twig))?;
            let other = if let Mend::Are(leaves) = part {
                bytes = bytes.saturating_add(weigh(&leaves));
                taken.extend(leaves);
                if !is_clear {
                    together = Between::Unsought;
                }
                None
            } else {
                let adjoins = |before: &Twig| own.tree.adjoins(before.last(), twig.first());
                let further = is_clear || twigs.last().is_some_and(adjoins);
                // To look for keys between them would read a page or two.
                let further = further.then(|| Mend::Further(twig.last().to_vec()));
                Some(further.unwrap_or(part))
            };
            twigs.push(twig);
            if other.is_none() && bytes < Self::BULK {
                continue;
            }
            bytes = 0;
            let are = together.mend(std::mem::take(&mut taken));
            together = Between::Nothing;
            for next in std::iter::once(are).chain(other) {
                mending.take(next).map_err(Fault::from)?;
            }
            if is_due(&mending) {
                relieve(&mut mending, &mut tree).map_err(Fault::from)?;
            }
        }
        mending.take(together.mend(taken)).map_err(Fault::from)?;
        mending.end().map_err(Fault::from)?;
        tree.write(&mending.written(), mending.keys())
            .map_err(Fault::from)?;
        let whole = [Twig::root(&twigs), tree.whole()];
        if whole != [Some(self.keys); 2] {
            return Err(Self::another());
        }
        Ok((mending.finish(), tree))
    }

    /// That it is not the state it was to be.
    pub(crate) fn another() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "the state is not the one named")
    }

    /// Its manifest.
    ///
    /// # Errors
    ///
    /// When the chunks are not framed.
    pub(crate) fn manifest(&self) -> Result<Manifest, DecodeError> {
        let chunks = Framed::read(&self.framed)?.chunks();
        Ok(Manifest::over(chunks, self.keys))
    }
}

/// Writes what `mending` changed into files, if that is much, and lets it go
/// from memory: `tree`, that over its keys, goes by them then.
///
/// # Errors
///
/// When a file cannot be read or written: both are then of no use.
fn relieve(mending: &mut Mending, tree: &mut StateTree) -> Result<(), PagedError> {
    while let Some(gathering) = mending.gathering() {
        tree.write(&mending.written(), mending.keys())?;
        let gathered = gathering.write()?;
        mending.install(&gathered)?;
        tree.replant(&gathered, mending.keys())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use oleaph_storage::StateLeaves;

    use super::{Spool, Spooled};

    fn leaves(content: u8) -> StateLeaves {
        vec![(vec![content], vec![content; 60]), (vec![200], Vec::new())]
    }

    #[test]
    fn what_has_no_room_in_memory_waits_in_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut spool = Spool {
            room: 2 * 62,
            ..Spool::new(dir.path().to_path_buf())
        };
        let kept: Vec<_> = (0..5).map(|at| spool.keep(leaves(at))).collect();
        let is_here = |one: &Spooled| matches!(one, Spooled::Here(_));
        let here: Vec<_> = kept.iter().map(is_here).collect();
        assert_eq!(here, [true, true, false, false, false]);
        drop(spool);
        // In any order, and again.
        for at in [4_u8, 0, 2, 3, 2] {
            assert_eq!(kept[usize::from(at)].read().unwrap(), leaves(at));
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 0, "it has no name");
    }

    #[test]
    fn without_a_file_all_wait_in_memory() {
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let nowhere = Spool {
            room: 0,
            ..Spool::new(gone)
        };
        for mut spool in [Spool::default(), nowhere] {
            let kept = spool.keep(leaves(1));
            assert!(matches!(&kept, Spooled::Here(_)));
            assert_eq!(kept.read().unwrap(), leaves(1));
        }
    }
}
