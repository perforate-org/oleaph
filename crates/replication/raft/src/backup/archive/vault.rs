//! Where an archive's files are: a directory every node of the cluster
//! reaches.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use oleaph_wal::disk;

/// What the name of a file not whole yet starts with.
const TEMP_PREFIX: &str = ".part-";

/// Files by name, each put whole or not at all.
#[derive(Debug, Clone)]
pub(super) struct Vault {
    root: PathBuf,
}

impl Vault {
    /// The files under `root`, which need not exist yet.
    pub(super) const fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Puts `bytes` as `name` in `folder`, durably, in place of what was
    /// there.
    pub(super) fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        let dir = self.root.join(folder);
        disk::create_dir_all(&dir)?;
        disk::replace(&dir, &dir.join(name), TEMP_PREFIX, |file| {
            file.write_all(bytes)
        })
    }

    /// Whether `name` is in `folder`.
    pub(super) fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
        self.path(folder, name).try_exists()
    }

    /// The bytes of `name` in `folder`, if it is there.
    pub(super) fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
        missing(fs::read(self.path(folder, name)))
    }

    /// The names in `folder`, in order: none, when there is no such folder.
    pub(super) fn names(&self, folder: &str) -> io::Result<Vec<String>> {
        let Some(entries) = missing(fs::read_dir(self.root.join(folder)))? else {
            return Ok(Vec::new());
        };
        let mut names = Vec::new();
        for entry in entries {
            if let Some(name) = entry?.file_name().to_str()
                && !name.starts_with(TEMP_PREFIX)
            {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// Where `name` in `folder` is.
    pub(super) fn path(&self, folder: &str, name: &str) -> PathBuf {
        self.root.join(Path::new(folder)).join(name)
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

    use super::Vault;

    #[test]
    fn a_vault_holds_what_was_put_whole() {
        let root = tempfile::tempdir().unwrap();
        let vault = Vault::new(root.path().join("archive"));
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
