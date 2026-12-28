//! A state taken from the others, which may be larger than a member's
//! memory: the keys it took wait in a file until all of it is there.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::PathBuf;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::{Digest, Twig};
use oleaph_storage::{Mend, StateLeaves};
use parking_lot::Mutex;

use crate::checkpoint::{Framed, Manifest};
use crate::wire::{put_count, read_count};

/// `leaves` as a part of a state holds them: each its label, then its
/// content, after their count, `u32`.
///
/// # Errors
///
/// When there are too many of them, or one is too long, for their count.
pub(crate) fn write_leaves(leaves: &StateLeaves) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_count(&mut out, leaves.len())?;
    for (label, content) in leaves {
        put_bytes(&mut out, label)?;
        put_bytes(&mut out, content)?;
    }
    Ok(out)
}

/// What [`write_leaves`] wrote.
///
/// # Errors
///
/// When the bytes end early or do not parse.
pub(crate) fn read_leaves(bytes: &[u8]) -> Result<StateLeaves, DecodeError> {
    let mut reader = Reader::new(bytes);
    let leaves = (0..read_count(&mut reader)?).map(|_| {
        let label = reader.bytes()?.to_vec();
        Ok((label, reader.bytes()?.to_vec()))
    });
    let leaves = leaves.collect::<Result<_, _>>()?;
    reader.finish()?;
    Ok(leaves)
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
        let sizes = leaves
            .iter()
            .map(|(label, content)| label.len().saturating_add(content.len()));
        let room = self.room.checked_sub(sizes.sum());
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
        let bytes = write_leaves(leaves)?;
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
                let leaves = read_leaves(&bytes);
                leaves.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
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

/// A state taken from the others: what its manifest names, of which it
/// has only the keys that the one that takes it does not hold.
#[derive(Debug, Clone)]
pub(crate) struct Haul {
    /// All but the keys, framed.
    framed: Vec<u8>,
    /// The root of the tree over the keys.
    keys: Digest,
    /// The keys, in their order.
    loads: Vec<Load>,
}

impl Haul {
    /// The state of the chunks `framed` holds, and of `loads`, the keys
    /// whose tree has the root `keys`.
    pub(crate) const fn new(framed: Vec<u8>, keys: Digest, loads: Vec<Load>) -> Self {
        Self {
            framed,
            keys,
            loads,
        }
    }

    /// All but the keys, framed.
    pub(crate) fn framed(&self) -> &[u8] {
        &self.framed
    }

    /// The root of the tree over the keys.
    pub(crate) const fn keys(&self) -> Digest {
        self.keys
    }

    /// The keys, in their order.
    #[cfg(test)]
    pub(crate) fn loads(&self) -> &[Load] {
        &self.loads
    }

    /// What makes the keys of the one that takes it these, in their order.
    /// One that cannot be read is an error.
    pub(crate) fn parts(&self) -> impl Iterator<Item = io::Result<Mend>> + '_ {
        self.loads.iter().map(|load| match load {
            Load::Own(twig) => Ok(Mend::Stay(twig.first().to_vec(), twig.last().to_vec())),
            Load::Taken(leaves) => leaves.read().map(Mend::Are),
        })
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
        let is_here = |kept: &Spooled| matches!(kept, Spooled::Here(_));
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
