//! The chunks a node keeps on its disk, beside its replicas of the shards
//! whose catalogs name them: a file each, named by its hash, under its
//! namespace's directory. A chunk is written once, to a file of its own
//! that is then renamed into place, so a crash leaves it whole or absent.
//!
//! A chunk's file is as old as the last time it was held: holding a
//! chunk kept already makes its file new again, so a sweep, which removes
//! only the chunks no catalog names that are older than its moment, never
//! removes one a put is holding.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use oleaph_client::{Chunk, ChunkName};
use oleaph_shard::NamespaceId;

use crate::marking::Marks;

/// The end of the name of a file a chunk is written to before it is
/// renamed into place.
const PARTIAL: &str = ".partial";

/// The chunks under one directory: `<namespace>/<first byte>/<name>`, in
/// hexadecimal.
#[derive(Debug)]
pub struct Depot {
    dir: PathBuf,
    /// Tells apart the files that holds being written at once write to.
    writes: AtomicU64,
    /// Held while a hold finds a chunk kept already and makes it new, or
    /// while a sweep looks at a chunk and removes it, so that neither
    /// comes between the other's look and what it does.
    looking: Mutex<()>,
    /// The chunks held lately, once someone asked for them.
    fresh: Mutex<Option<BTreeSet<(NamespaceId, ChunkName)>>>,
}

impl Depot {
    /// The chunks under `dir`, which it makes if it is not there.
    ///
    /// # Errors
    ///
    /// When it cannot make `dir`.
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            writes: AtomicU64::new(0),
            looking: Mutex::new(()),
            fresh: Mutex::new(None),
        })
    }

    /// Keeps `chunk` of `namespace` durably: once it returns, a crash does
    /// not lose it. A chunk it keeps already is not written again, but
    /// made new, as if held now.
    ///
    /// # Errors
    ///
    /// When it could not write it.
    pub fn hold(&self, namespace: NamespaceId, chunk: &Chunk) -> io::Result<()> {
        self.keep(namespace, chunk)?;
        let mut fresh = self.fresh.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(fresh) = fresh.as_mut() {
            let _new = fresh.insert((namespace, chunk.name()));
        }
        drop(fresh);
        Ok(())
    }

    /// The chunks held since this was asked last: none the first time, as
    /// it notes them from then on.
    pub fn fresh(&self) -> BTreeSet<(NamespaceId, ChunkName)> {
        let mut fresh = self.fresh.lock().unwrap_or_else(PoisonError::into_inner);
        fresh.replace(BTreeSet::new()).unwrap_or_default()
    }

    /// Has [`Depot::fresh`] give `chunks` once more.
    pub fn renew(&self, chunks: BTreeSet<(NamespaceId, ChunkName)>) {
        let mut fresh = self.fresh.lock().unwrap_or_else(PoisonError::into_inner);
        fresh.get_or_insert_default().extend(chunks);
    }

    fn keep(&self, namespace: NamespaceId, chunk: &Chunk) -> io::Result<()> {
        let name = chunk.name();
        let path = self.path(namespace, name);
        {
            let _looking = self
                .looking
                .lock()
                .map_err(|_| io::Error::other("a sweep panicked"))?;
            match File::options().append(true).open(&path) {
                Ok(file) => return file.set_modified(SystemTime::now()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let Some(dir) = path.parent() else {
            return Err(io::Error::other("a chunk's path has no directory"));
        };
        made(&self.dir, dir)?;
        let write = self.writes.fetch_add(1, Ordering::Relaxed);
        let partial = dir.join(format!("{name}.{}.{write}{PARTIAL}", std::process::id()));
        let written = write_whole(&partial, chunk.as_bytes())
            .and_then(|()| fs::rename(&partial, &path))
            .and_then(|()| File::open(dir)?.sync_all());
        if written.is_err() {
            let _gone = fs::remove_file(&partial);
        }
        written
    }

    /// The chunk of `namespace` named `name`, if it keeps one whose bytes
    /// still hash to the name. A file whose bytes do not is as good as
    /// gone, and is removed, so that holding the chunk again writes it
    /// anew.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    pub fn chunk(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Option<Chunk>> {
        let path = self.path(namespace, name);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let held = Chunk::new(bytes).filter(|chunk| chunk.name() == name);
        if held.is_none() {
            let _looking = self
                .looking
                .lock()
                .map_err(|_| io::Error::other("a hold panicked"))?;
            // A file that could not be removed is found bad, and removed,
            // on the next read.
            let _gone = fs::remove_file(&path);
        }
        Ok(held)
    }

    /// The namespaces it keeps chunks of.
    ///
    /// # Errors
    ///
    /// When it could not read its directory.
    pub fn namespaces(&self) -> io::Result<Vec<NamespaceId>> {
        let mut namespaces = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let named = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok());
            if let Some(id) = named.filter(|_| entry.path().is_dir()) {
                namespaces.push(NamespaceId::new(id));
            }
        }
        namespaces.sort_unstable();
        Ok(namespaces)
    }

    /// The names of the chunks of `namespace` it keeps.
    ///
    /// # Errors
    ///
    /// When it could not read a directory.
    pub fn names(&self, namespace: NamespaceId) -> io::Result<Vec<ChunkName>> {
        let mut names = Vec::new();
        let firsts = match fs::read_dir(self.dir.join(namespace.get().to_string())) {
            Ok(firsts) => firsts,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(names),
            Err(error) => return Err(error),
        };
        for first in firsts {
            let first = first?.path();
            if !first.is_dir() {
                continue;
            }
            for file in fs::read_dir(first)? {
                let file = file?.file_name();
                names.extend(
                    file.to_str()
                        .and_then(|name| name.parse::<ChunkName>().ok()),
                );
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// Removes the chunks of `namespace` that `marks` does not name and
    /// that were last held before `before`, and the files left from
    /// writes begun before it: how many files it removed.
    ///
    /// # Errors
    ///
    /// When it could not read a directory or remove a file.
    pub fn sweep(
        &self,
        namespace: NamespaceId,
        marks: &Marks,
        before: SystemTime,
    ) -> io::Result<u64> {
        let under = self.dir.join(namespace.get().to_string());
        let mut removed = 0_u64;
        let firsts = match fs::read_dir(&under) {
            Ok(firsts) => firsts,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        for first in firsts {
            let first = first?.path();
            if first.is_dir() {
                removed = removed.saturating_add(self.sweep_in(&first, marks, before)?);
            }
        }
        Ok(removed)
    }

    /// Sweeps the files in `dir` as [`Depot::sweep`] does: how many it
    /// removed.
    fn sweep_in(&self, dir: &Path, marks: &Marks, before: SystemTime) -> io::Result<u64> {
        let mut removed = 0_u64;
        for file in fs::read_dir(dir)? {
            if self.swept(&file?.path(), marks, before)? == Swept::Removed {
                removed = removed.saturating_add(1);
            }
        }
        Ok(removed)
    }

    /// Removes the file at `path` if it is a chunk `marks` does not name
    /// or a partial write, last written before `before`.
    fn swept(&self, path: &Path, marks: &Marks, before: SystemTime) -> io::Result<Swept> {
        let Some(file) = path.file_name().and_then(|name| name.to_str()) else {
            return Ok(Swept::Kept);
        };
        let unnamed = file.ends_with(PARTIAL)
            || file
                .parse::<ChunkName>()
                .is_ok_and(|name| !marks.names(name));
        if !unnamed {
            return Ok(Swept::Kept);
        }
        let _looking = self
            .looking
            .lock()
            .map_err(|_| io::Error::other("a hold panicked"))?;
        if fs::metadata(path)?.modified()? >= before {
            return Ok(Swept::Kept);
        }
        fs::remove_file(path)?;
        Ok(Swept::Removed)
    }

    /// Where the chunk of `namespace` named `name` lies.
    fn path(&self, namespace: NamespaceId, name: ChunkName) -> PathBuf {
        let hex = name.to_string();
        let first = hex.get(..2).unwrap_or_default();
        self.dir
            .join(namespace.get().to_string())
            .join(first)
            .join(hex)
    }
}

/// What a sweep did with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Swept {
    /// It left it.
    Kept,
    /// It removed it.
    Removed,
}

/// Makes `dir`, under `root`, which is there, a directory at a time,
/// with each new one's parent synced, so that it outlasts a crash.
fn made(root: &Path, dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let Some(parent) = dir.parent().filter(|parent| parent.starts_with(root)) else {
        return Err(io::Error::other(
            "a chunk's directory lies outside the depot",
        ));
    };
    made(root, parent)?;
    // Its parent is there, so this makes `dir` alone.
    fs::create_dir_all(dir)?;
    File::open(parent)?.sync_all()
}

/// Writes `bytes` to a new file at `path`, and syncs it.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::time::{Duration, SystemTime};

    use oleaph_client::{Chunk, ChunkName};
    use oleaph_shard::NamespaceId;

    use super::Depot;
    use crate::marking::Marks;

    fn chunk(bytes: &[u8]) -> Chunk {
        Chunk::new(bytes.to_vec()).unwrap()
    }

    #[test]
    fn a_depot_tells_which_chunks_were_held_lately() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let (notes, mail) = (NamespaceId::new(7), NamespaceId::new(8));
        let (one, other) = (chunk(b"one"), chunk(b"other"));
        depot.hold(notes, &one).unwrap();
        assert_eq!(depot.fresh(), BTreeSet::new(), "from now on");
        depot.hold(notes, &one).unwrap();
        depot.hold(mail, &other).unwrap();
        let fresh = BTreeSet::from([(notes, one.name()), (mail, other.name())]);
        assert_eq!(depot.fresh(), fresh, "held again counts");
        assert_eq!(depot.fresh(), BTreeSet::new(), "told once");
        depot.renew(fresh.clone());
        assert_eq!(depot.fresh(), fresh);
        depot.hold(notes, &other).unwrap();
        fs::write(dir.path().join("7").join("stray"), "").unwrap();
        let mut names = [one.name(), other.name()];
        names.sort_unstable();
        assert_eq!(depot.names(notes).unwrap(), names);
        assert_eq!(depot.names(NamespaceId::new(9)).unwrap(), []);
    }

    #[test]
    fn a_held_chunk_is_read_back_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"a chunk of a long note");
        depot.hold(notes, &held).unwrap();
        depot.hold(notes, &held).unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), Some(held.clone()));
        assert_eq!(
            depot.chunk(NamespaceId::new(8), held.name()).unwrap(),
            None,
            "another namespace keeps its own"
        );
        assert_eq!(depot.chunk(notes, ChunkName::of(b"other")).unwrap(), None);
        let again = Depot::open(dir.path()).unwrap();
        assert_eq!(
            again.chunk(notes, held.name()).unwrap(),
            Some(held),
            "it outlasts the depot"
        );
    }

    #[test]
    fn a_chunk_whose_bytes_changed_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"what was held");
        depot.hold(notes, &held).unwrap();
        let hex = held.name().to_string();
        let path = dir
            .path()
            .join("7")
            .join(hex.get(..2).unwrap_or_default())
            .join(&hex);
        fs::write(&path, b"what is there now").unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), None);
    }

    /// Where `depot`'s chunk of namespace 7 named `name` lies, under `dir`.
    fn path_of(dir: &std::path::Path, name: ChunkName) -> std::path::PathBuf {
        let hex = name.to_string();
        dir.join("7")
            .join(hex.get(..2).unwrap_or_default())
            .join(&hex)
    }

    /// When the file at `path` was last written.
    fn written(path: &std::path::Path) -> SystemTime {
        fs::metadata(path).unwrap().modified().unwrap()
    }

    /// Makes the file at `path` as old as a day before `then`.
    fn age(path: &std::path::Path, then: SystemTime) {
        let day_before = then.checked_sub(Duration::from_secs(24 * 60 * 60)).unwrap();
        fs::File::options()
            .append(true)
            .open(path)
            .unwrap()
            .set_modified(day_before)
            .unwrap();
    }

    #[test]
    fn a_sweep_removes_only_old_chunks_no_catalog_names() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let named = chunk(b"named");
        let old = chunk(b"old and unnamed");
        let young = chunk(b"young and unnamed");
        let held_again = chunk(b"old, unnamed, held again");
        for held in [&named, &old, &young, &held_again] {
            depot.hold(notes, held).unwrap();
        }
        let then = written(&path_of(dir.path(), young.name()));
        for held in [&named, &old, &held_again] {
            age(&path_of(dir.path(), held.name()), then);
        }
        depot.hold(notes, &held_again).unwrap();
        let first = path_of(dir.path(), old.name());
        let partial = first.with_file_name("left.1.2.partial");
        fs::write(&partial, b"cut short").unwrap();
        age(&partial, then);
        let stray = first.with_file_name("not a chunk");
        fs::write(&stray, b"someone else's").unwrap();
        age(&stray, then);

        let marks: Marks = std::iter::once((named.name(), Vec::new())).collect();
        let hour_before = then.checked_sub(Duration::from_secs(60 * 60)).unwrap();
        assert_eq!(
            depot.sweep(notes, &marks, hour_before).unwrap(),
            2,
            "old and partial"
        );
        assert_eq!(depot.chunk(notes, named.name()).unwrap(), Some(named));
        assert_eq!(depot.chunk(notes, old.name()).unwrap(), None);
        assert_eq!(depot.chunk(notes, young.name()).unwrap(), Some(young));
        assert_eq!(
            depot.chunk(notes, held_again.name()).unwrap(),
            Some(held_again)
        );
        assert!(!partial.exists());
        assert!(stray.exists(), "a file not named as a chunk is left");
        assert_eq!(
            depot
                .sweep(NamespaceId::new(9), &marks, hour_before)
                .unwrap(),
            0,
            "a namespace it keeps nothing of"
        );
        assert_eq!(depot.namespaces().unwrap(), vec![notes]);
    }

    #[test]
    fn a_chunk_gone_bad_is_written_anew_when_held_again() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"what was held");
        depot.hold(notes, &held).unwrap();
        fs::write(path_of(dir.path(), held.name()), b"rot").unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), None);
        depot.hold(notes, &held).unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), Some(held));
    }

    #[test]
    fn no_partial_file_is_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let held = chunk(b"whole");
        depot.hold(NamespaceId::new(1), &held).unwrap();
        let hex = held.name().to_string();
        let names: Vec<_> =
            fs::read_dir(dir.path().join("1").join(hex.get(..2).unwrap_or_default()))
                .unwrap()
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<Result<_, _>>()
                .unwrap();
        assert_eq!(names, vec![std::ffi::OsString::from(hex)]);
    }
}
