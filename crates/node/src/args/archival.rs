//! Where a cluster's archive is, as the command line says it.

use std::fmt;
use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_filecoin::{Account, Filecoin};
use oleaph_keeper::Files;
use oleaph_objects::PlaceName;
use oleaph_objects::s3::{Address, Remote};
use oleaph_raft::{Archive, Broken, Vault};
use oleaph_vault::Ranged;

use crate::args::UsageError;

use self::sealed::Sealed;

pub mod key;
pub mod moment;
pub mod program;
pub mod recovery;
pub mod replay;
pub mod rewinding;
mod sealed;

pub use sealed::Resealed;

/// Where an archive is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    /// In a directory that every node of the cluster reaches.
    Directory(PathBuf),
    /// In a bucket of an S3 server, reached with the access key in a file.
    Bucket(Address, PathBuf),
    /// At another place, its files sealed with the keys in a file.
    Sealed(Box<Self>, PathBuf),
}

/// The files that open an archive, as the command line names them.
#[derive(Debug, Clone, Default)]
pub(super) struct Opening {
    keys: Option<PathBuf>,
    seal: Option<PathBuf>,
}

impl Opening {
    /// Notes the `value` of `option`, `--archive-keys` or `--archive-seal`.
    pub(super) fn note(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--archive-keys" => self.keys = Some(value("--archive-keys")?.into()),
            "--archive-seal" => self.seal = Some(value("--archive-seal")?.into()),
            other => return Err(UsageError::Option(other.to_owned())),
        }
        Ok(())
    }

    /// An option that was given, if any was.
    pub(super) fn unused(&self) -> Option<&'static str> {
        let keys = self.keys.as_ref().map(|_| "--archive-keys");
        keys.or_else(|| self.seal.as_ref().map(|_| "--archive-seal"))
    }
}

impl Place {
    /// The place `text` names, the value of `option`: a bucket when it is
    /// a URL, with the files of `opening`.
    pub(super) fn of(
        option: &'static str,
        text: String,
        opening: &Opening,
    ) -> Result<Self, UsageError> {
        let place = Self::bare(option, text, opening.keys.as_deref())?;
        Ok(match &opening.seal {
            Some(seal) => Self::Sealed(Box::new(place), seal.clone()),
            None => place,
        })
    }

    /// The place `text` names, reached with the access key in `keys`.
    fn bare(option: &'static str, text: String, keys: Option<&Path>) -> Result<Self, UsageError> {
        match Site::of(&text) {
            Some(Site::Directory(dir)) => Ok(Self::Directory(dir)),
            Some(Site::Bucket(address)) => {
                let keys = keys.ok_or(UsageError::Without(option, "--archive-keys"))?;
                Ok(Self::Bucket(address, keys.to_owned()))
            }
            // An archive has too many short files, each of which costs a fee.
            Some(Site::Filecoin(_)) | None => Err(UsageError::Value {
                option,
                value: text,
            }),
        }
    }

    /// The archive there, which need not hold anything yet.
    ///
    /// # Errors
    ///
    /// When the file of the access key, or that of the keys that seal it,
    /// does not read.
    pub fn open(&self) -> io::Result<Archive> {
        Ok(match self {
            Self::Directory(dir) => Archive::new(dir.clone()),
            Self::Bucket(address, keys) => Archive::on(Shelf::open(address, keys)?),
            Self::Sealed(place, seal) => Archive::on(sealed(place, seal)?),
        })
    }

    /// The archive there, to read.
    ///
    /// # Errors
    ///
    /// As [`Place::open`], and when another release wrote it.
    pub fn read(&self) -> Result<Archive, Broken> {
        let archive = self.open()?;
        archive.check()?;
        Ok(archive)
    }

    /// Seals the archive there with the first of its keys alone.
    ///
    /// # Errors
    ///
    /// Those of [`Place::open`], when a file cannot be read or written, or
    /// no key opens it, when nothing is there, and when no key seals it at
    /// all.
    pub fn reseal(&self) -> io::Result<Resealed> {
        match self {
            Self::Sealed(place, seal) => sealed(place, seal)?.reseal(SystemTime::now()),
            Self::Directory(_) | Self::Bucket(..) => Err(io::Error::other("no key seals it")),
        }
    }

    /// Whether an access key opens it.
    fn is_bucket(&self) -> bool {
        match self {
            Self::Directory(_) => false,
            Self::Bucket(..) => true,
            Self::Sealed(place, _) => place.is_bucket(),
        }
    }
}

/// What a text that says where files are names: a bucket when it is a URL,
/// unless it is one of files on Filecoin.
#[derive(Debug)]
enum Site {
    Directory(PathBuf),
    Bucket(Address),
    Filecoin(oleaph_filecoin::Site),
}

impl Site {
    /// The site `text` names, unless it is a URL of none.
    fn of(text: &str) -> Option<Self> {
        if text.starts_with(oleaph_filecoin::Site::SCHEME) {
            text.parse().ok().map(Self::Filecoin)
        } else if text.contains("://") {
            text.parse().ok().map(Self::Bucket)
        } else {
            Some(Self::Directory(text.into()))
        }
    }
}

/// The files of the place called `name`, which `text` says where it is, not
/// sealed, reached with what is in the file `keys` unless it is a directory.
pub(in crate::args) fn files(
    name: PlaceName,
    text: &str,
    keys: Option<&Path>,
) -> io::Result<Files> {
    match (Site::of(text), keys) {
        (Some(Site::Directory(dir)), None) => Ok(Files::new(
            name,
            Arc::new(oleaph_vault::Directory::new(dir)),
        )),
        (Some(Site::Bucket(address)), Some(keys)) => {
            Ok(Files::new(name, Arc::new(Shelf::open(&address, keys)?)))
        }
        (Some(Site::Filecoin(site)), Some(keys)) => {
            let account: Account = access(keys)?;
            let vault = Arc::new(Filecoin::open(site, account)?);
            // Each copy costs a fee, however little changed.
            Ok(Files::new(name, vault).every(DAY))
        }
        (Some(Site::Directory(_)), Some(_)) => {
            Err(io::Error::other("a directory takes no access key"))
        }
        (Some(Site::Bucket(_)), None) => Err(io::Error::other(
            "a bucket needs the file of its access key",
        )),
        (Some(Site::Filecoin(_)), None) => Err(io::Error::other(
            "files on Filecoin need the file of the account that pays",
        )),
        (None, _) => Err(io::Error::other(
            "its address is no URL of a bucket or of files on Filecoin",
        )),
    }
}

/// What the file `path` says that opens a place.
pub(in crate::args) fn access<T: FromStr<Err: fmt::Display>>(path: &Path) -> io::Result<T> {
    let unread =
        |error: String| io::Error::other(format!("access key {}: {error}", path.display()));
    let text = fs::read_to_string(path).map_err(|error| unread(error.to_string()))?;
    text.parse()
        .map_err(|error: T::Err| unread(error.to_string()))
}

/// The files at `place`, sealed with the keys in the file `seal`.
fn sealed(place: &Place, seal: &Path) -> io::Result<Sealed> {
    Ok(Sealed::new(place.open()?, key::read(seal)?))
}

/// Where the cluster's archive is, and which moments it keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archival {
    place: Place,
    days: NonZeroU32,
}

impl Archival {
    /// Where it is.
    #[must_use]
    pub const fn place(&self) -> &Place {
        &self.place
    }

    /// How long before now the moments it keeps begin.
    #[must_use]
    pub const fn kept(&self) -> Duration {
        DAY.saturating_mul(self.days.get())
    }

    /// How many days that is.
    #[must_use]
    pub const fn days(&self) -> NonZeroU32 {
        self.days
    }
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How many days an archive keeps unless told: a week.
const ARCHIVED: NonZeroU32 = NonZeroU32::MIN.saturating_add(6);

/// What the options about the archive say.
#[derive(Debug, Default)]
pub(super) struct Told {
    place: Option<String>,
    days: Option<NonZeroU32>,
    opening: Opening,
}

impl Told {
    /// Notes the value of `--archive`.
    pub(super) fn at(&mut self, place: String) {
        self.place = Some(place);
    }

    /// Notes the value of `--archive-days`.
    pub(super) const fn keeping(&mut self, days: NonZeroU32) {
        self.days = Some(days);
    }

    /// The files that open it.
    pub(super) const fn opening(&mut self) -> &mut Opening {
        &mut self.opening
    }

    /// The archive the node sends to, if any. It may start from the one at
    /// `from`.
    pub(super) fn archival(self, from: Option<&Place>) -> Result<Option<Archival>, UsageError> {
        let place = self
            .place
            .map(|place| Place::of("--archive", place, &self.opening))
            .transpose()?;
        let mut places = place.iter().chain(from);
        if self.opening.keys.is_some() && !places.clone().any(Place::is_bucket) {
            return Err(UsageError::Without("--archive-keys", "--archive"));
        }
        if self.opening.seal.is_some() && places.next().is_none() {
            return Err(UsageError::Without("--archive-seal", "--archive"));
        }
        match (place, self.days) {
            (Some(place), days) => Ok(Some(Archival {
                place,
                days: days.unwrap_or(ARCHIVED),
            })),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(UsageError::Without("--archive-days", "--archive")),
        }
    }
}

/// The files of an archive in a bucket: `<folder>/<name>` is a key.
#[derive(Debug)]
struct Shelf(Remote);

impl Shelf {
    /// The bucket at `address`, reached with the access key in the file
    /// `keys`.
    fn open(address: &Address, keys: &Path) -> io::Result<Self> {
        Ok(Self(Remote::new(address.clone(), access(keys)?)?))
    }
}

impl Vault for Shelf {
    fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.0.put(&key(folder, name), bytes)
    }

    fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.0.get(&key(folder, name))
    }

    fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
        self.0.holds(&key(folder, name))
    }

    fn names(&self, folder: &str) -> io::Result<Vec<String>> {
        let listing = self.0.list(&key(folder, ""))?;
        let files = listing.objects.into_iter().map(|(name, _)| name);
        let mut names: Vec<String> = files.chain(listing.folders).collect();
        names.sort_unstable();
        Ok(names)
    }

    fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
        Ok(self.0.list(&key(folder, ""))?.objects)
    }

    fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
        self.0.remove(&key(folder, name))
    }

    fn place(&self, folder: &str, name: &str) -> String {
        self.0.place(&key(folder, name))
    }
}

impl Ranged for Shelf {
    fn part(&self, folder: &str, name: &str, range: (u64, u64)) -> io::Result<Option<Vec<u8>>> {
        self.0.part(&key(folder, name), range)
    }

    /// Each object stays from when it was put.
    fn settle(&self) -> io::Result<()> {
        Ok(())
    }
}

/// The key of `name` in `folder`.
fn key(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, ErrorKind, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, UNIX_EPOCH};

    use oleaph_objects::s3::Remote;
    use oleaph_raft::Vault as _;
    use oleaph_vault::Ranged as _;

    use super::{Place, Shelf};

    /// What a server of S3 says is under `log/`.
    const LISTED: &str = "<ListBucketResult><IsTruncated>false</IsTruncated>\
        <Contents><Key>db/log/b</Key><LastModified>1970-01-01T00:00:09Z</LastModified></Contents>\
        <CommonPrefixes><Prefix>db/log/a/</Prefix></CommonPrefixes></ListBucketResult>";

    #[test]
    fn an_archive_is_sealed_anew_where_one_is() {
        let root = tempfile::tempdir().unwrap();
        let keys = root.path().join("keys");
        std::fs::write(&keys, "01".repeat(32)).unwrap();
        let dir = root.path().join("archive");
        let bare = Place::Directory(dir.clone());
        assert!(bare.reseal().is_err(), "no key seals it");
        let place = Place::Sealed(Box::new(bare), keys);
        let error = place.reseal().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
        assert!(!dir.exists(), "nothing is left where none is");

        place.open().unwrap().vault().put("log", "1", b"").unwrap();
        let told = place.reseal().unwrap().to_string();
        assert!(told.contains("had sealed 1\n"), "{told}");
    }

    #[test]
    fn a_file_of_an_archive_is_an_object_whose_key_names_its_folder() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let answers = [
            ("200 OK", ""),
            ("200 OK", "hi"),
            ("206 Partial Content", "i"),
            ("200 OK", ""),
            ("200 OK", LISTED),
            ("200 OK", LISTED),
            ("200 OK", ""),
        ];
        let (asks, asked) = mpsc::channel();
        let _answering = thread::spawn(move || {
            for (status, answer) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                asks.send(lines.next().unwrap()).unwrap();
                let _headers = lines.take_while(|line| !line.is_empty()).count();
                let len = answer.len();
                let whole = format!(
                    "HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: {len}\r\n\r\n{answer}"
                );
                (&stream).write_all(whole.as_bytes()).unwrap();
            }
        });
        let address = format!("{server}/b/db").parse().unwrap();
        let shelf = Shelf(Remote::new(address, "ME hush".parse().unwrap()).unwrap());

        shelf.put("log", "b", b"").unwrap();
        assert_eq!(shelf.get("log", "b").unwrap(), Some(b"hi".to_vec()));
        let part = shelf.part("log", "b", (1, 9)).unwrap();
        assert_eq!(part, Some(b"i".to_vec()));
        assert!(shelf.holds("log", "b").unwrap());
        assert_eq!(shelf.names("log").unwrap(), ["a", "b"], "folders too");
        let put = UNIX_EPOCH + Duration::from_secs(9);
        assert_eq!(shelf.dated("log").unwrap(), [("b".to_owned(), put)]);
        shelf.remove("log", "b").unwrap();
        assert_eq!(shelf.place("log", "b"), format!("{server}/b/db/log/b"));

        let listed = "GET /b?delimiter=%2F&list-type=2&prefix=db%2Flog%2F HTTP/1.1";
        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [
                "PUT /b/db/log/b HTTP/1.1",
                "GET /b/db/log/b HTTP/1.1",
                "GET /b/db/log/b HTTP/1.1",
                "HEAD /b/db/log/b HTTP/1.1",
                listed,
                listed,
                "DELETE /b/db/log/b HTTP/1.1",
            ]
        );
    }
}
