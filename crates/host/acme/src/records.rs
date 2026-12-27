//! What is kept from one certificate to the next, and where.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;

use parking_lot::Mutex;

/// What a file ends with that is still being written.
const DRAFT: &str = ".new";

/// What [`Records`] answer, once they do.
pub type Told<'asked, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'asked>>;

/// What becomes of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Next {
    /// It stays as it is.
    Keep,
    /// It says this.
    Put(Vec<u8>),
    /// It is no more.
    Delete,
}

/// Says what becomes of a record, given what it says, if there is one. It may
/// be asked more than once: the last time counts.
pub type Change<'asked> = &'asked mut (dyn FnMut(Option<&[u8]>) -> Next + Send);

/// Where an issuer keeps the account at an authority and the certificates
/// made there, with their keys: whoever reads them can pass for the names.
///
/// Issuers that share them make each certificate once, and any of them shows
/// the authority what another was asked to. Each record goes by a name of
/// letters, digits, dots and dashes.
pub trait Records: Send + Sync + 'static {
    /// What the one of `name` says, if there is one.
    fn read<'asked>(&'asked self, name: &'asked str) -> Told<'asked, Option<Vec<u8>>>;

    /// The names of all.
    fn names(&self) -> Told<'_, Vec<String>>;

    /// Has `change` say what becomes of the one of `name`, which nobody else
    /// changes in between.
    fn change<'asked>(&'asked self, name: &'asked str, change: Change<'asked>) -> Told<'asked, ()>;
}

/// Records in files of a directory, which only their owner reads, for one
/// process.
#[derive(Debug)]
pub struct Files {
    dir: PathBuf,
    /// Held by whoever changes one.
    changing: Mutex<()>,
}

impl Files {
    /// Those in `dir`, which is made if it is not there.
    ///
    /// # Errors
    ///
    /// When it cannot be.
    pub fn at(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let changing = Mutex::default();
        Ok(Self { dir, changing })
    }

    fn found(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        there(fs::read(self.dir.join(name)))
    }

    fn listed(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let name = entry?.file_name().into_string();
            names.extend(name.ok().filter(|name| !name.ends_with(DRAFT)));
        }
        Ok(names)
    }

    fn changed(&self, name: &str, change: Change<'_>) -> io::Result<()> {
        let _alone = self.changing.lock();
        match change(self.found(name)?.as_deref()) {
            Next::Keep => Ok(()),
            Next::Put(said) => self.write(name, &said),
            Next::Delete => there(fs::remove_file(self.dir.join(name))).map(drop),
        }
    }

    /// Puts `said` in the file `name` at once: whoever reads it finds all of
    /// it, or what was there before.
    fn write(&self, name: &str, said: &[u8]) -> io::Result<()> {
        let draft = self.dir.join(format!("{name}{DRAFT}"));
        let mut file = private(&draft)?;
        file.write_all(said)?;
        file.sync_all()?;
        fs::rename(draft, self.dir.join(name))
    }
}

impl Records for Files {
    fn read<'asked>(&'asked self, name: &'asked str) -> Told<'asked, Option<Vec<u8>>> {
        Box::pin(async move { self.found(name) })
    }

    fn names(&self) -> Told<'_, Vec<String>> {
        Box::pin(async move { self.listed() })
    }

    fn change<'asked>(&'asked self, name: &'asked str, change: Change<'asked>) -> Told<'asked, ()> {
        Box::pin(async move { self.changed(name, change) })
    }
}

/// What came of asking for a file: `None` when there is none.
fn there<T>(asked: io::Result<T>) -> io::Result<Option<T>> {
    match asked {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// An empty file at `path` that only the owner reads.
fn private(path: &Path) -> io::Result<File> {
    let _before = there(fs::remove_file(path))?;
    let mut options = OpenOptions::new();
    let _new = options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _private = options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::{Files, Next, Records as _};

    #[tokio::test]
    async fn files_keep_the_last_of_each_for_their_owner() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("certificates").join("one");
        let files = Files::at(at.clone()).unwrap();
        assert_eq!(files.read("a.pem").await.unwrap(), None);
        for (name, said) in [("a.pem", "1"), ("b.pem", "2"), ("a.pem", "3")] {
            let mut put = |_: Option<&[u8]>| Next::Put(said.into());
            files.change(name, &mut put).await.unwrap();
        }
        // One that was being written as the process ended.
        std::fs::write(at.join("c.pem.new"), "4").unwrap();
        let mut before = None;
        let mut look = |found: Option<&[u8]>| {
            before = found.map(<[u8]>::to_vec);
            Next::Keep
        };
        files.change("a.pem", &mut look).await.unwrap();
        assert_eq!(before.as_deref(), Some(b"3".as_slice()));
        assert_eq!(files.read("a.pem").await.unwrap(), before);
        let mut names = files.names().await.unwrap();
        names.sort();
        assert_eq!(names, ["a.pem", "b.pem"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(at.join("a.pem")).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600, "owner only");
        }
        for _ in 0..2 {
            files.change("a.pem", &mut |_| Next::Delete).await.unwrap();
        }
        let again = Files::at(at).unwrap();
        assert_eq!(again.names().await.unwrap(), ["b.pem"]);
    }
}
