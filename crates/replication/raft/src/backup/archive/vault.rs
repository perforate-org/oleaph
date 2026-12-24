//! Where an archive's files are.

use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use oleaph_wal::disk;

/// Files by folder and name, that every node of a cluster reaches: each is
/// put whole or not at all, and whoever looks after it was put finds it.
///
/// A folder may hold folders, `<folder>/<name>`. Folders need not be made
/// before something is put into them. Each call may take long: make them
/// where that holds up nothing.
#[expect(
    clippy::missing_errors_doc,
    reason = "each fails when the files cannot be reached"
)]
pub trait Vault: fmt::Debug + Send + Sync {
    /// Puts `bytes` as `name` in `folder`, durably, in place of what was
    /// there.
    fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()>;

    /// The bytes of `name` in `folder`, if it is there: an error of the
    /// kind [`io::ErrorKind::InvalidData`] when they are not those put.
    fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>>;

    /// Whether `name` is in `folder`.
    fn holds(&self, folder: &str, name: &str) -> io::Result<bool>;

    /// The names of the files and folders in `folder`, in order: none, when
    /// there is no such folder.
    fn names(&self, folder: &str) -> io::Result<Vec<String>>;

    /// The files in `folder`, in order, and when each was put last.
    fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>>;

    /// Removes `name` from `folder`, if it is there. A crash may bring it
    /// back.
    fn remove(&self, folder: &str, name: &str) -> io::Result<()>;

    /// Where `name` in `folder` is, in words.
    fn place(&self, folder: &str, name: &str) -> String;
}

/// What the name of a file not whole yet starts with.
const TEMP_PREFIX: &str = ".part-";

/// The files in a directory, such as one of a network file system.
#[derive(Debug, Clone)]
pub(super) struct Directory {
    root: PathBuf,
}

impl Directory {
    /// The files under `root`, which need not exist yet.
    pub(super) const fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn path(&self, folder: &str, name: &str) -> PathBuf {
        self.root.join(Path::new(folder)).join(name)
    }

    /// The whole files and the folders in `folder`, by name, in order.
    fn entries(&self, folder: &str) -> io::Result<Vec<(String, fs::DirEntry)>> {
        let Some(entries) = missing(fs::read_dir(self.root.join(folder)))? else {
            return Ok(Vec::new());
        };
        let mut named = Vec::new();
        for entry in entries {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str()
                && !name.starts_with(TEMP_PREFIX)
            {
                named.push((name.to_owned(), entry));
            }
        }
        named.sort_unstable_by(|(one, _), (other, _)| one.cmp(other));
        Ok(named)
    }
}

impl Vault for Directory {
    fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        let dir = self.root.join(folder);
        disk::create_dir_all(&dir)?;
        disk::replace(&dir, &dir.join(name), TEMP_PREFIX, |file| {
            file.write_all(bytes)
        })
    }

    fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
        missing(fs::read(self.path(folder, name)))
    }

    fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
        self.path(folder, name).try_exists()
    }

    fn names(&self, folder: &str) -> io::Result<Vec<String>> {
        let entries = self.entries(folder)?;
        Ok(entries.into_iter().map(|(name, _)| name).collect())
    }

    fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
        let mut dated = Vec::new();
        for (name, entry) in self.entries(folder)? {
            // Another may have removed it since.
            if let Some(about) = missing(entry.metadata())?
                && about.is_file()
            {
                dated.push((name, about.modified()?));
            }
        }
        Ok(dated)
    }

    fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
        missing(fs::remove_file(self.path(folder, name))).map(drop)
    }

    fn place(&self, folder: &str, name: &str) -> String {
        self.path(folder, name).display().to_string()
    }
}

/// `found`, or `None` when there was nothing to find.
fn missing<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Directory, Vault as _};

    #[test]
    fn a_vault_holds_what_was_put_whole() {
        let root = tempfile::tempdir().unwrap();
        let vault = Directory::new(root.path().join("archive"));
        assert!(!vault.holds("log", "b").unwrap());
        assert_eq!(vault.names("log").unwrap(), [""; 0]);
        vault.put("log", "b", b"two").unwrap();
        vault.put("log", "a", b"one").unwrap();
        fs::write(vault.path("log", ".part-c"), b"th").unwrap();
        assert!(vault.holds("log", "b").unwrap());
        assert_eq!(vault.names("log").unwrap(), ["a", "b"], "in order");
        assert_eq!(vault.get("log", "a").unwrap(), Some(b"one".to_vec()));
        assert_eq!(vault.get("log", "c").unwrap(), None);
    }
}
