//! The chunks a node keeps on its disk, beside its replicas of the shards
//! whose catalogs name them: a file each, named by its hash, under its
//! namespace's directory. A chunk is written once, to a file of its own
//! that is then renamed into place, so a crash leaves it whole or absent.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_client::{Chunk, ChunkName};
use oleaph_shard::NamespaceId;

/// The chunks under one directory: `<namespace>/<first byte>/<name>`, in
/// hexadecimal.
#[derive(Debug)]
pub struct Depot {
    dir: PathBuf,
    /// Tells apart the files that holds being written at once write to.
    writes: AtomicU64,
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
        })
    }

    /// Keeps `chunk` of `namespace` durably: once it returns, a crash does
    /// not lose it. A chunk it keeps already is not written again.
    ///
    /// # Errors
    ///
    /// When it could not write it.
    pub fn hold(&self, namespace: NamespaceId, chunk: &Chunk) -> io::Result<()> {
        let name = chunk.name();
        let path = self.path(namespace, name);
        if path.is_file() {
            return Ok(());
        }
        let Some(dir) = path.parent() else {
            return Err(io::Error::other("a chunk's path has no directory"));
        };
        made(&self.dir, dir)?;
        let write = self.writes.fetch_add(1, Ordering::Relaxed);
        let partial = dir.join(format!("{name}.{}.{write}.partial", std::process::id()));
        let written = write_whole(&partial, chunk.as_bytes())
            .and_then(|()| fs::rename(&partial, &path))
            .and_then(|()| File::open(dir)?.sync_all());
        if written.is_err() {
            let _gone = fs::remove_file(&partial);
        }
        written
    }

    /// The chunk of `namespace` named `name`, if it keeps one whose bytes
    /// still hash to the name: a file whose bytes do not is as good as
    /// gone.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    pub fn chunk(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Option<Chunk>> {
        let bytes = match fs::read(self.path(namespace, name)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Chunk::new(bytes).filter(|chunk| chunk.name() == name))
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
    use std::fs;

    use oleaph_client::{Chunk, ChunkName};
    use oleaph_shard::NamespaceId;

    use super::Depot;

    fn chunk(bytes: &[u8]) -> Chunk {
        Chunk::new(bytes.to_vec()).unwrap()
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
