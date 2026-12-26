//! Whole files at a place that whoever needs them reaches, such as the
//! archive of a cluster or the copies of its buckets: a [`Directory`], or what
//! else is a [`Vault`].

use std::fmt;
use std::fs;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use oleaph_wal::disk;

mod excerpt;

pub use excerpt::{Excerpt, Proof};

/// Files by folder and name: each is put whole or not at all, and whoever looks
/// after it was put finds it.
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

/// A [`Vault`] that reads parts of its files alone, where only some of a long
/// one is needed.
pub trait Ranged: Vault {
    /// The bytes of `name` in `folder` in `range`, from where on and how many,
    /// or as many as there are, if it is there. Whoever asks checks them.
    ///
    /// # Errors
    ///
    /// When the file cannot be reached.
    fn part(&self, folder: &str, name: &str, range: (u64, u64)) -> io::Result<Option<Vec<u8>>>;

    /// Returns once what was put stays there, and what was removed is gone for
    /// everyone. Where each request costs a fee, files may be taken, and
    /// removed, some at a time, in the order in which they were put and
    /// removed. Whoever ends before this may find them not put.
    ///
    /// # Errors
    ///
    /// When some may not stay: they are as good as not put then, or not
    /// removed.
    fn settle(&self) -> io::Result<()>;

    /// Until when the files are kept as things are, where someone has to pay
    /// more by then, and it is known.
    ///
    /// # Errors
    ///
    /// When the place cannot be asked.
    fn paid(&self) -> io::Result<Option<SystemTime>> {
        Ok(None)
    }
}

/// What the name of a file not whole yet starts with.
const TEMP_PREFIX: &str = ".part-";

/// The files in a directory, such as one of a network file system.
#[derive(Debug, Clone)]
pub struct Directory {
    root: PathBuf,
}

impl Directory {
    /// The files under `root`, which need not exist yet.
    #[must_use]
    pub const fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn path(&self, folder: &str, name: &str) -> PathBuf {
        self.root.join(Path::new(folder)).join(name)
    }

    /// The file `name` in `folder`, if it is there.
    fn open(&self, folder: &str, name: &str) -> io::Result<Option<fs::File>> {
        missing(fs::File::open(self.path(folder, name)))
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
            dated.extend(put_last(&entry)?.map(|put| (name, put)));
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

impl Ranged for Directory {
    fn part(
        &self,
        folder: &str,
        name: &str,
        (start, len): (u64, u64),
    ) -> io::Result<Option<Vec<u8>>> {
        let Some(mut file) = self.open(folder, name)? else {
            return Ok(None);
        };
        let _at = file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        let _read = file.take(len).read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    /// Each file stays from when it was put.
    fn settle(&self) -> io::Result<()> {
        Ok(())
    }
}

/// When the file `entry` was put last: `None` for a folder, and for what
/// another removed since.
fn put_last(entry: &fs::DirEntry) -> io::Result<Option<SystemTime>> {
    let file = missing(entry.metadata())?.filter(fs::Metadata::is_file);
    file.map(|file| file.modified()).transpose()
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
    use std::time::{Duration, SystemTime};

    use super::{Directory, Ranged as _, Vault as _};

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

    #[test]
    fn a_file_is_as_old_as_its_last_put() {
        let root = tempfile::tempdir().unwrap();
        let vault = Directory::new(root.path().to_owned());
        vault.put("log", "a", b"one").unwrap();
        vault.put("log/deeper", "b", b"two").unwrap();
        let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(9);
        let file = fs::File::options().write(true).open(vault.path("log", "a"));
        file.unwrap().set_modified(long_ago).unwrap();
        let dated = vault.dated("log").unwrap();
        assert_eq!(dated, [("a".to_owned(), long_ago)], "not the folder");
        assert_eq!(vault.names("log").unwrap(), ["a", "deeper"]);
        assert_eq!(vault.dated("none").unwrap(), []);
    }

    #[test]
    fn a_file_is_removed_from_where_it_is() {
        let root = tempfile::tempdir().unwrap();
        let vault = Directory::new(root.path().to_owned());
        vault.put("log", "a", b"one").unwrap();
        let place = vault.place("log", "a");
        assert_eq!(fs::read(&place).unwrap(), b"one");
        vault.remove("log", "a").unwrap();
        assert!(!vault.holds("log", "a").unwrap());
        vault.remove("log", "a").unwrap();
        vault.put("log/deeper", "b", b"two").unwrap();
        assert!(vault.remove("log", "deeper").is_err(), "no file");
        assert!(vault.get("log", "deeper").is_err(), "nor to read");
    }

    #[test]
    fn a_part_of_a_file_is_read_alone() {
        let root = tempfile::tempdir().unwrap();
        let vault = Directory::new(root.path().to_owned());
        vault.put("log", "a", b"abcdef").unwrap();
        let part = |start, len| vault.part("log", "a", (start, len)).unwrap().unwrap();
        assert_eq!(part(0, 2), b"ab");
        assert_eq!(part(2, 3), b"cde");
        assert_eq!(part(4, 9), b"ef", "as many as there are");
        assert_eq!(part(9, 1), b"");
        assert_eq!(part(1, u64::MAX), b"bcdef");
        assert_eq!(vault.part("log", "b", (0, 1)).unwrap(), None);
    }
}
