//! Where a cluster's archive is, as the command line says it.

use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use oleaph_objects::s3::{Address, Remote};
use oleaph_raft::{Archive, Vault};

use crate::args::UsageError;

/// Where an archive is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    /// In a directory that every node of the cluster reaches.
    Directory(PathBuf),
    /// In a bucket of an S3 server, reached with the access key in a file.
    Bucket(Address, PathBuf),
}

impl Place {
    /// The place `text` names, the value of `option`: a bucket when it is
    /// a URL, reached with the access key in `keys`.
    pub(super) fn of(
        option: &'static str,
        text: String,
        keys: Option<&Path>,
    ) -> Result<Self, UsageError> {
        if !text.contains("://") {
            return Ok(Self::Directory(text.into()));
        }
        let Ok(address) = text.parse() else {
            return Err(UsageError::Value {
                option,
                value: text,
            });
        };
        let keys = keys.ok_or(UsageError::Without(option, "--archive-keys"))?;
        Ok(Self::Bucket(address, keys.to_owned()))
    }

    /// The archive there, which need not hold anything yet.
    ///
    /// # Errors
    ///
    /// When the file of the access key does not read.
    pub fn open(&self) -> io::Result<Archive> {
        match self {
            Self::Directory(dir) => Ok(Archive::new(dir.clone())),
            Self::Bucket(address, keys) => {
                let unread = |error: String| {
                    io::Error::other(format!("access key {}: {error}", keys.display()))
                };
                let text = fs::read_to_string(keys).map_err(|error| unread(error.to_string()))?;
                let credentials = text.parse().map_err(|error| unread(format!("{error}")))?;
                let remote = Remote::new(address.clone(), credentials)?;
                Ok(Archive::on(Shelf(remote)))
            }
        }
    }
}

/// Where the cluster's archive is, and which moments it keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archival {
    place: Place,
    kept: Duration,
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
        self.kept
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
    keys: Option<PathBuf>,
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

    /// Notes the value of `--archive-keys`.
    pub(super) fn opened_by(&mut self, keys: PathBuf) {
        self.keys = Some(keys);
    }

    /// The value of `--archive-keys`.
    pub(super) fn keys(&self) -> Option<&Path> {
        self.keys.as_deref()
    }

    /// The archive the node sends to, if any. It may start from the one at
    /// `from`.
    pub(super) fn archival(self, from: Option<&Place>) -> Result<Option<Archival>, UsageError> {
        let place = self
            .place
            .map(|place| Place::of("--archive", place, self.keys.as_deref()))
            .transpose()?;
        let mut places = place.iter().chain(from);
        if self.keys.is_some() && !places.any(|at| matches!(at, Place::Bucket(..))) {
            return Err(UsageError::Without("--archive-keys", "--archive"));
        }
        match (place, self.days) {
            (Some(place), days) => Ok(Some(Archival {
                place,
                kept: DAY.saturating_mul(days.unwrap_or(ARCHIVED).get()),
            })),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(UsageError::Without("--archive-days", "--archive")),
        }
    }
}

/// The files of an archive in a bucket: `<folder>/<name>` is a key.
#[derive(Debug)]
struct Shelf(Remote);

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

/// The key of `name` in `folder`.
fn key(folder: &str, name: &str) -> String {
    format!("{folder}/{name}")
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, UNIX_EPOCH};

    use oleaph_objects::s3::Remote;
    use oleaph_raft::Vault as _;

    use super::Shelf;

    /// What a server of S3 says is under `log/`.
    const LISTED: &str = "<ListBucketResult><IsTruncated>false</IsTruncated>\
        <Contents><Key>db/log/b</Key><LastModified>1970-01-01T00:00:09Z</LastModified></Contents>\
        <CommonPrefixes><Prefix>db/log/a/</Prefix></CommonPrefixes></ListBucketResult>";

    #[test]
    fn a_file_of_an_archive_is_an_object_whose_key_names_its_folder() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let answers = ["", "hi", "", LISTED, LISTED, ""];
        let (asks, asked) = mpsc::channel();
        let _answering = thread::spawn(move || {
            for answer in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                asks.send(lines.next().unwrap()).unwrap();
                let _headers = lines.take_while(|line| !line.is_empty()).count();
                let len = answer.len();
                let whole = format!(
                    "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {len}\r\n\r\n{answer}"
                );
                (&stream).write_all(whole.as_bytes()).unwrap();
            }
        });
        let address = format!("{server}/b/db").parse().unwrap();
        let shelf = Shelf(Remote::new(address, "ME hush".parse().unwrap()).unwrap());

        shelf.put("log", "b", b"").unwrap();
        assert_eq!(shelf.get("log", "b").unwrap(), Some(b"hi".to_vec()));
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
                "HEAD /b/db/log/b HTTP/1.1",
                listed,
                listed,
                "DELETE /b/db/log/b HTTP/1.1",
            ]
        );
    }
}
