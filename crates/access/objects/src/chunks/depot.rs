//! The chunks a node keeps on its disk, and the pieces of chunks: a file
//! each, named by the chunk's hash, and by which piece it is, under its
//! namespace's directory ([`Filed`]). One is written once, to a file of its
//! own that is then renamed into place, so a crash leaves it whole or
//! absent.
//!
//! A file is as old as the last time what it holds was held: holding a
//! chunk or piece kept already makes its file new again, so a sweep, which
//! removes only those of chunks no catalog names that are older than its
//! moment, never removes one a put is holding.
//!
//! A disk may rot a file: what a file holds is trusted only once it is
//! read, and is what its name says ([`filed`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};

use oleaph_client::{Chunk, ChunkName, Part, Share};
use oleaph_shard::NamespaceId;

use self::filed::{Filed, Read};
use super::marking::Marks;

mod filed;

/// The end of the name of a file a chunk is written to before it is
/// renamed into place.
const PARTIAL: &str = ".partial";

/// The chunks and pieces under one directory: `<namespace>/<first byte of the
/// chunk's name>/<file name>`.
#[derive(Debug)]
pub struct Depot {
    dir: PathBuf,
    /// Tells apart the files that holds being written at once write to.
    writes: AtomicU64,
    /// What is being let go of and was not held since ([`Leaving`]).
    /// Locked while a hold finds a file kept already and makes it new, or
    /// while a sweep looks at a file and removes it, so that neither comes
    /// between the other's look and what it does.
    looking: Mutex<BTreeSet<(NamespaceId, Filed)>>,
    /// The chunks held lately, or pieces of them, once someone asked for
    /// them.
    fresh: Mutex<Option<BTreeSet<(NamespaceId, ChunkName)>>>,
    /// The files that the disk did not read back when they were read last.
    unread: Mutex<BTreeSet<(NamespaceId, Filed)>>,
    /// How many files it found bad, and removed.
    rotted: AtomicU64,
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
            looking: Mutex::default(),
            fresh: Mutex::new(None),
            unread: Mutex::default(),
            rotted: AtomicU64::new(0),
        })
    }

    /// Keeps `share` of a chunk of `namespace` durably: once it returns, a
    /// crash does not lose it. What it keeps already, whole, is not written
    /// again, but made new, as if held now.
    ///
    /// # Errors
    ///
    /// When it could not write it.
    pub fn hold(&self, namespace: NamespaceId, share: &Share) -> io::Result<()> {
        let filed = Filed::of(share);
        self.keep(namespace, filed, share)?;
        let _was = self.unread().remove(&(namespace, filed));
        let mut fresh = self.fresh.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(fresh) = fresh.as_mut() {
            let _new = fresh.insert((namespace, filed.chunk()));
        }
        drop(fresh);
        Ok(())
    }

    /// The chunks held, or pieces of them, since this was asked last: none
    /// the first time, as it notes them from then on.
    pub fn fresh(&self) -> BTreeSet<(NamespaceId, ChunkName)> {
        let mut fresh = self.fresh.lock().unwrap_or_else(PoisonError::into_inner);
        fresh.replace(BTreeSet::new()).unwrap_or_default()
    }

    /// Has [`Depot::fresh`] give `chunks` once more.
    pub fn renew(&self, chunks: BTreeSet<(NamespaceId, ChunkName)>) {
        let mut fresh = self.fresh.lock().unwrap_or_else(PoisonError::into_inner);
        fresh.get_or_insert_default().extend(chunks);
    }

    fn keep(&self, namespace: NamespaceId, filed: Filed, share: &Share) -> io::Result<()> {
        let path = self.path(namespace, filed);
        self.renewed(namespace, filed)?;
        if matches!(filed.read(&path), Ok(Read::Good(kept)) if kept == *share) {
            return Ok(());
        }
        let Some(dir) = path.parent() else {
            return Err(io::Error::other("a chunk's path has no directory"));
        };
        made(&self.dir, dir)?;
        let write = self.writes.fetch_add(1, Ordering::Relaxed);
        let partial = dir.join(format!("{filed}.{}.{write}{PARTIAL}", std::process::id()));
        let written = write_whole(&partial, &filed::contents(share)?)
            .and_then(|()| fs::rename(&partial, &path))
            .and_then(|()| File::open(dir)?.sync_all());
        if written.is_err() {
            let _gone = fs::remove_file(&partial);
        }
        written
    }

    /// Makes the file `filed` of `namespace` new, as one held now, if there
    /// is one, so that no sweep begun removes it, and nothing lets go of it.
    fn renewed(&self, namespace: NamespaceId, filed: Filed) -> io::Result<()> {
        let mut leaving = self
            .looking
            .lock()
            .map_err(|_| io::Error::other("a sweep panicked"))?;
        let _was = leaving.remove(&(namespace, filed));
        let file = File::options()
            .append(true)
            .open(self.path(namespace, filed));
        let renewed = match file {
            Ok(file) => file.set_modified(SystemTime::now()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
        drop(leaving);
        renewed
    }

    /// `name`, if it keeps `part` of the chunk of `namespace` named so, once
    /// it read it whole: from then on it keeps it as one held now. If it
    /// keeps the chunk whole instead, it cuts the part from it first.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    pub fn affirm(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<ChunkName>> {
        // Made new before it is read: nothing removes it in between.
        self.renewed(namespace, Filed::new(name, part))?;
        if self.share(namespace, name, part)?.is_some() {
            return Ok(Some(name));
        }
        let Some(cut) = self.give(namespace, name, part)? else {
            return Ok(None);
        };
        self.hold(namespace, &cut)?;
        Ok(Some(name))
    }

    /// Begins to let go of `part` of the chunk of `namespace` named `name`,
    /// which it then removes with [`Leaving::go`], unless it is held in
    /// between: `None` when it keeps none.
    ///
    /// # Errors
    ///
    /// When a hold panicked.
    pub fn leave(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<Leaving<'_>>> {
        let filed = Filed::new(name, part);
        let mut leaving = self
            .looking
            .lock()
            .map_err(|_| io::Error::other("a hold panicked"))?;
        let kept = self.path(namespace, filed).exists();
        if kept {
            let _new = leaving.insert((namespace, filed));
        }
        drop(leaving);
        Ok(kept.then_some(Leaving {
            depot: self,
            at: (namespace, filed),
        }))
    }

    /// The chunk of `namespace` named `name`, if it keeps it whole; see
    /// [`Depot::share`].
    ///
    /// # Errors
    ///
    /// When it could not read it.
    pub fn chunk(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Option<Chunk>> {
        Ok(match self.share(namespace, name, Part::Whole)? {
            Some(Share::Whole(chunk)) => Some(chunk),
            Some(_) | None => None,
        })
    }

    /// `part` of the chunk of `namespace` named `name`, if it keeps it and
    /// its file still holds it. A file that does not is as good as gone, and
    /// is removed, so that holding the same again writes it anew. One that the
    /// disk cannot read back is not kept either until it can, but stays: all
    /// of them may be so for a while, as when a volume is cut off, here and on
    /// other nodes at once. Holding the same again takes its place.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    pub fn share(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<Share>> {
        let filed = Filed::new(name, part);
        let path = self.path(namespace, filed);
        let read = filed.read(&path)?;
        let _was = if matches!(read, Read::Unread) {
            self.unread().insert((namespace, filed))
        } else {
            self.unread().remove(&(namespace, filed))
        };
        match read {
            Read::Good(share) => return Ok(Some(share)),
            Read::Absent | Read::Unread => return Ok(None),
            Read::Bad => {}
        }
        let looking = self
            .looking
            .lock()
            .map_err(|_| io::Error::other("a hold panicked"))?;
        // A hold may have written it anew since.
        let held = match filed.read(&path)? {
            Read::Good(share) => Some(share),
            Read::Absent | Read::Unread => None,
            Read::Bad => {
                // A file that could not be removed is found bad, and
                // removed, on the next read.
                if fs::remove_file(&path).is_ok() {
                    let _before = self.rotted.fetch_add(1, Ordering::Relaxed);
                }
                None
            }
        };
        drop(looking);
        Ok(held)
    }

    /// The files that the disk did not read back.
    fn unread(&self) -> MutexGuard<'_, BTreeSet<(NamespaceId, Filed)>> {
        self.unread.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `part` of the chunk of `namespace` named `name`, if it keeps it, or
    /// keeps the chunk whole, to cut it from.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    pub fn give(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<Share>> {
        if let Some(share) = self.share(namespace, name, part)? {
            return Ok(Some(share));
        }
        let whole = self.chunk(namespace, name)?;
        Ok(whole.and_then(|chunk| Share::of(&chunk, [part]).pop()))
    }

    /// Whatever it keeps of the chunk of `namespace` named `name`: the chunk
    /// alone, or else every piece.
    ///
    /// # Errors
    ///
    /// When it could not read a directory or a file.
    pub fn shares(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Vec<Share>> {
        if let Some(whole) = self.share(namespace, name, Part::Whole)? {
            return Ok(vec![whole]);
        }
        let near = filed::files_in(&self.shelf(namespace, name))?;
        let mut shares = Vec::new();
        for filed in near.into_iter().filter(|filed| filed.chunk() == name) {
            shares.extend(self.share(namespace, name, filed.part())?);
        }
        Ok(shares)
    }

    /// Reads what it keeps of every chunk whose name starts with `first`, and
    /// removes the bad files: how many it read. It rests after each for as
    /// long as reading it took, so that it takes at most half of what the disk
    /// gives.
    ///
    /// # Errors
    ///
    /// When it could not read a directory or a file.
    pub fn scrub(&self, first: u8) -> io::Result<u64> {
        let mut read = 0_u64;
        for namespace in self.namespaces()? {
            for filed in filed::files_in(&self.under(namespace).join(format!("{first:02x}")))? {
                let began = Instant::now();
                let _share = self.share(namespace, filed.chunk(), filed.part())?;
                read = read.saturating_add(1);
                std::thread::sleep(began.elapsed());
            }
        }
        Ok(read)
    }

    /// How many files it found bad, and removed, since it was opened.
    #[must_use]
    pub fn rotted(&self) -> u64 {
        self.rotted.load(Ordering::Relaxed)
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

    /// The chunks of `namespace` it keeps a part of, with each part, but for
    /// those that the disk did not read back when they were read last.
    ///
    /// # Errors
    ///
    /// When it could not read a directory.
    pub fn kept(&self, namespace: NamespaceId) -> io::Result<BTreeMap<ChunkName, BTreeSet<Part>>> {
        let unread = self.unread().clone();
        let mut kept = BTreeMap::<ChunkName, BTreeSet<Part>>::new();
        let firsts = match fs::read_dir(self.under(namespace)) {
            Ok(firsts) => firsts,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(kept),
            Err(error) => return Err(error),
        };
        for first in firsts {
            let first = first?.path();
            if !first.is_dir() {
                continue;
            }
            let files = filed::files_in(&first)?.into_iter();
            for filed in files.filter(|filed| !unread.contains(&(namespace, *filed))) {
                let _new = kept.entry(filed.chunk()).or_default().insert(filed.part());
            }
        }
        Ok(kept)
    }

    /// Removes what it keeps of the chunks of `namespace` that `marks` does
    /// not name, where it was last held before `before`, and the files left
    /// from writes begun before it: how many files it removed.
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
        let under = self.under(namespace);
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

    /// Removes the file at `path` if it is of a chunk `marks` does not
    /// name or a partial write, last written before `before`.
    fn swept(&self, path: &Path, marks: &Marks, before: SystemTime) -> io::Result<Swept> {
        let Some(file) = path.file_name().and_then(|name| name.to_str()) else {
            return Ok(Swept::Kept);
        };
        let unnamed = file.ends_with(PARTIAL)
            || file
                .parse::<Filed>()
                .is_ok_and(|filed| !marks.names(filed.chunk()));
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

    /// Where the chunks of `namespace` lie.
    fn under(&self, namespace: NamespaceId) -> PathBuf {
        self.dir.join(namespace.get().to_string())
    }

    /// Where what is kept of the chunk of `namespace` named `name` lies,
    /// among what is of others.
    fn shelf(&self, namespace: NamespaceId, name: ChunkName) -> PathBuf {
        let [first, ..] = name.as_bytes();
        self.under(namespace).join(format!("{first:02x}"))
    }

    /// Where the file `filed` of `namespace` lies.
    fn path(&self, namespace: NamespaceId, filed: Filed) -> PathBuf {
        let dir = self.shelf(namespace, filed.chunk());
        dir.join(filed.to_string())
    }
}

/// What a [`Depot`] is about to let go of, unless it is held first.
#[derive(Debug)]
pub struct Leaving<'depot> {
    depot: &'depot Depot,
    at: (NamespaceId, Filed),
}

impl Leaving<'_> {
    /// Removes it, unless it was held, or affirmed, since
    /// [`Depot::leave`]: whether it did.
    ///
    /// # Errors
    ///
    /// When it could not remove the file.
    pub fn go(self) -> io::Result<bool> {
        let (namespace, filed) = self.at;
        let mut leaving = self
            .depot
            .looking
            .lock()
            .map_err(|_| io::Error::other("a hold panicked"))?;
        let goes = leaving.remove(&self.at);
        let gone = if goes {
            fs::remove_file(self.depot.path(namespace, filed))
        } else {
            Ok(())
        };
        drop(leaving);
        gone.map(|()| goes)
    }
}

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        if let Ok(mut leaving) = self.depot.looking.lock() {
            let _was = leaving.remove(&self.at);
        }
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
    use std::io;
    use std::time::{Duration, SystemTime};

    use oleaph_client::{Chunk, ChunkName, Part, Share};
    use oleaph_shard::NamespaceId;

    use super::super::marking::Marks;
    use super::Depot;

    fn chunk(bytes: &[u8]) -> Chunk {
        Chunk::new(bytes.to_vec()).unwrap()
    }

    /// Has `depot` keep `chunk` whole.
    fn hold(depot: &Depot, namespace: NamespaceId, chunk: &Chunk) -> io::Result<()> {
        depot.hold(namespace, &Share::Whole(chunk.clone()))
    }

    /// The chunks of `namespace` that `depot` keeps a part of.
    fn names(depot: &Depot, namespace: NamespaceId) -> Vec<ChunkName> {
        depot.kept(namespace).unwrap().into_keys().collect()
    }

    #[test]
    fn a_depot_tells_which_chunks_were_held_lately() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let (notes, mail) = (NamespaceId::new(7), NamespaceId::new(8));
        let (one, other) = (chunk(b"one"), chunk(b"other"));
        hold(&depot, notes, &one).unwrap();
        assert_eq!(depot.fresh(), BTreeSet::new(), "from now on");
        hold(&depot, notes, &one).unwrap();
        hold(&depot, mail, &other).unwrap();
        let fresh = BTreeSet::from([(notes, one.name()), (mail, other.name())]);
        assert_eq!(depot.fresh(), fresh, "held again counts");
        assert_eq!(depot.fresh(), BTreeSet::new(), "told once");
        depot.renew(fresh.clone());
        assert_eq!(depot.fresh(), fresh);
        hold(&depot, notes, &other).unwrap();
        fs::write(dir.path().join("7").join("stray"), "").unwrap();
        let mut both = [one.name(), other.name()];
        both.sort_unstable();
        assert_eq!(names(&depot, notes), both);
        assert_eq!(names(&depot, NamespaceId::new(9)), []);
    }

    #[test]
    fn a_held_chunk_is_read_back_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"a chunk of a long note");
        hold(&depot, notes, &held).unwrap();
        hold(&depot, notes, &held).unwrap();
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
        hold(&depot, notes, &held).unwrap();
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
            hold(&depot, notes, held).unwrap();
        }
        let then = written(&path_of(dir.path(), young.name()));
        for held in [&named, &old, &held_again] {
            age(&path_of(dir.path(), held.name()), then);
        }
        hold(&depot, notes, &held_again).unwrap();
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
        hold(&depot, notes, &held).unwrap();
        fs::write(path_of(dir.path(), held.name()), b"rot").unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), None);
        hold(&depot, notes, &held).unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), Some(held));
    }

    #[test]
    fn no_partial_file_is_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let held = chunk(b"whole");
        hold(&depot, NamespaceId::new(1), &held).unwrap();
        let hex = held.name().to_string();
        let names: Vec<_> =
            fs::read_dir(dir.path().join("1").join(hex.get(..2).unwrap_or_default()))
                .unwrap()
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<Result<_, _>>()
                .unwrap();
        assert_eq!(names, vec![std::ffi::OsString::from(hex)]);
    }
    #[test]
    fn a_hold_mends_a_chunk_gone_bad_that_nothing_read() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"what was held");
        hold(&depot, notes, &held).unwrap();
        fs::write(path_of(dir.path(), held.name()), b"rot").unwrap();
        hold(&depot, notes, &held).unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), Some(held));
        assert_eq!(depot.rotted(), 0, "it was written over");
    }

    #[test]
    fn a_chunk_is_affirmed_once_read_whole_and_is_then_new() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"what was held");
        let name = held.name();
        assert_eq!(
            depot.affirm(notes, name, Part::Whole).unwrap(),
            None,
            "none kept"
        );
        hold(&depot, notes, &held).unwrap();
        let path = path_of(dir.path(), name);
        let then = written(&path);
        age(&path, then);
        assert_eq!(depot.affirm(notes, name, Part::Whole).unwrap(), Some(name));
        assert!(written(&path) >= then, "as one held now");
        fs::write(&path, b"rot").unwrap();
        assert_eq!(
            depot.affirm(notes, name, Part::Whole).unwrap(),
            None,
            "gone bad"
        );
        assert!(!path.exists());
        assert_eq!(depot.rotted(), 1);
    }

    #[test]
    fn a_chunk_let_go_of_stays_if_it_is_held_first() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"leaves");
        let name = held.name();
        assert!(
            depot.leave(notes, name, Part::Whole).unwrap().is_none(),
            "none kept"
        );
        hold(&depot, notes, &held).unwrap();
        let leaving = depot.leave(notes, name, Part::Whole).unwrap().unwrap();
        hold(&depot, notes, &held).unwrap();
        assert!(!leaving.go().unwrap(), "held since");
        let again = depot.leave(notes, name, Part::Whole).unwrap().unwrap();
        assert_eq!(depot.affirm(notes, name, Part::Whole).unwrap(), Some(name));
        assert!(!again.go().unwrap(), "affirmed since");
        drop(depot.leave(notes, name, Part::Whole).unwrap());
        assert!(depot.looking.lock().unwrap().is_empty(), "given up");
        assert_eq!(names(&depot, notes), [name]);
        let last = depot.leave(notes, name, Part::Whole).unwrap().unwrap();
        assert_eq!(depot.chunk(notes, name).unwrap(), Some(held), "a read");
        assert!(last.go().unwrap());
        assert_eq!(names(&depot, notes), []);
    }

    /// Linux says of its own memory at address 0, which no program has, what it
    /// says of a file on a bad sector.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_the_disk_cannot_read_back_is_not_kept_until_it_can() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let held = chunk(b"a chunk");
        hold(&depot, notes, &held).unwrap();
        let path = path_of(dir.path(), held.name());
        let aside = dir.path().join("aside");
        fs::rename(&path, &aside).unwrap();
        std::os::unix::fs::symlink("/proc/self/mem", &path).unwrap();
        assert_eq!(fs::read(&path).unwrap_err().raw_os_error(), Some(5));
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), None);
        assert_eq!(names(&depot, notes), [], "to be pulled");
        assert!(path.is_symlink() && depot.rotted() == 0, "but not removed");
        // The disk is back.
        fs::rename(&aside, &path).unwrap();
        assert_eq!(
            depot.chunk(notes, held.name()).unwrap().as_ref(),
            Some(&held)
        );
        assert_eq!(names(&depot, notes), [held.name()]);
        // Or the same is held again before it is.
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/proc/self/mem", &path).unwrap();
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), None);
        hold(&depot, notes, &held).unwrap();
        assert_eq!(names(&depot, notes), [held.name()]);
        assert_eq!(depot.chunk(notes, held.name()).unwrap(), Some(held));
    }

    #[test]
    fn what_fails_a_read_but_the_disk_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let (notes, name) = (NamespaceId::new(7), ChunkName::of(b"a chunk"));
        // A directory is there and cannot be read as a file.
        fs::create_dir_all(path_of(dir.path(), name)).unwrap();
        assert!(depot.chunk(notes, name).is_err());
        assert_eq!(names(&depot, notes), [name], "no word on the disk");
    }

    #[test]
    fn a_scrub_removes_the_bad_chunks_of_its_share() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let (good, bad) = (chunk(b"good"), chunk(b"bad"));
        let [mine, ..] = *bad.name().as_bytes();
        for held in [&good, &bad] {
            hold(&depot, notes, held).unwrap();
        }
        fs::write(path_of(dir.path(), bad.name()), b"rot").unwrap();
        assert_eq!(depot.scrub(mine.wrapping_add(1)).unwrap(), 0, "none");
        assert_eq!(names(&depot, notes).len(), 2);
        assert_eq!(depot.scrub(mine).unwrap(), 1);
        assert_eq!(names(&depot, notes), [good.name()]);
        assert_eq!(depot.rotted(), 1);
    }

    /// The pieces 4+2 makes of `chunk`.
    fn pieces(chunk: &Chunk) -> Vec<Share> {
        let parts = (0..6).map(|at| format!("4+2.{at}").parse().unwrap());
        Share::of(chunk, parts)
    }

    #[test]
    fn a_piece_is_kept_beside_others_and_the_whole() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let whole = chunk(b"in pieces");
        let (name, pieces) = (whole.name(), pieces(&whole));
        for piece in &pieces[1..3] {
            depot.hold(notes, piece).unwrap();
        }
        let parts = [pieces[1].part(), pieces[2].part()];
        let kept = depot.kept(notes).unwrap();
        assert_eq!(kept, [(name, parts.into())].into());
        let get = |at: usize| depot.share(notes, name, pieces[at].part()).unwrap();
        assert_eq!(get(1).as_ref(), Some(&pieces[1]));
        assert_eq!(get(0), None);
        assert_eq!(depot.chunk(notes, name).unwrap(), None);
        let mut shares = depot.shares(notes, name).unwrap();
        shares.sort_by_key(Share::part);
        assert_eq!(shares, pieces[1..3]);
        let give = |at: usize| depot.give(notes, name, pieces[at].part()).unwrap();
        assert_eq!(give(0), None);
        let affirm = |at: usize| depot.affirm(notes, name, pieces[at].part()).unwrap();
        assert_eq!((affirm(0), affirm(1)), (None, Some(name)), "not kept");
        hold(&depot, notes, &whole).unwrap();
        assert_eq!(give(0).as_ref(), Some(&pieces[0]), "cut from the whole");
        assert_eq!(depot.kept(notes).unwrap()[&name].len(), 3, "and not kept");
        assert_eq!(affirm(0), Some(name), "cut, and kept from now on");
        assert_eq!(get(0).as_ref(), Some(&pieces[0]));
        assert_eq!(depot.shares(notes, name).unwrap(), [Share::Whole(whole)]);
        let gone = depot.leave(notes, name, parts[0]).unwrap().unwrap();
        assert!(gone.go().unwrap());
        assert_eq!(depot.kept(notes).unwrap()[&name].len(), 3);
    }

    #[test]
    fn a_piece_whose_file_changed_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let whole = chunk(b"in pieces");
        let (name, pieces) = (whole.name(), pieces(&whole));
        let path = path_of(dir.path(), name).with_file_name(format!("{name}.4+2.0"));
        let mut file = {
            depot.hold(notes, &pieces[0]).unwrap();
            fs::read(&path).unwrap()
        };
        // A sibling's hash, which the piece's own does not cover.
        file[100] ^= 1;
        fs::write(&path, &file).unwrap();
        assert_eq!(depot.share(notes, name, pieces[0].part()).unwrap(), None);
        assert_eq!((path.exists(), depot.rotted()), (false, 1));
        // Another piece under its name.
        depot.hold(notes, &pieces[1]).unwrap();
        fs::rename(path.with_file_name(format!("{name}.4+2.1")), &path).unwrap();
        let [first, ..] = *name.as_bytes();
        assert_eq!(depot.scrub(first).unwrap(), 1);
        assert_eq!((path.exists(), depot.rotted()), (false, 2));
    }

    #[test]
    fn pieces_of_chunks_nothing_names_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let depot = Depot::open(dir.path()).unwrap();
        let notes = NamespaceId::new(7);
        let whole = chunk(b"in pieces");
        for piece in pieces(&whole) {
            depot.hold(notes, &piece).unwrap();
        }
        let later = SystemTime::UNIX_EPOCH + Duration::from_secs(1 << 40);
        let named: Marks = std::iter::once((whole.name(), Vec::new())).collect();
        assert_eq!(depot.sweep(notes, &named, later).unwrap(), 0);
        let none: Marks = std::iter::empty().collect();
        assert_eq!(depot.sweep(notes, &none, later).unwrap(), 6);
        assert!(depot.kept(notes).unwrap().is_empty());
    }
}
