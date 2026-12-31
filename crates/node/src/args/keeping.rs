//! Copying buckets elsewhere and bringing them back, and what a node offers to
//! keep, as the command line says it.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use oleaph_keeper::{Files, Place};
use oleaph_meta::keepers::{Keeper, Room};
use oleaph_objects::{BucketName, PlaceName};
use oleaph_raft::NodeId;

use crate::args::archival::moment::Moment;
use crate::args::archival::{self, Opening, key};
use crate::args::{Joining, Joins, Taken, UsageError, read};

pub mod forwarding;
pub mod tending;

/// Which places a bucket is copied to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assigning {
    joining: Joining,
    bucket: BucketName,
    told: Option<BTreeSet<PlaceName>>,
}

impl Assigning {
    /// Reads the arguments after `keep`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let bucket = args.next().ok_or(UsageError::Missing("keep"))?;
        let bucket = read("keep", &bucket, |name| name.parse().ok())?;
        let mut joins = Joins::default();
        let mut told: Option<BTreeSet<PlaceName>> = None;
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken {
                continue;
            }
            match arg.as_str() {
                "at" => {
                    let place = args.next().ok_or(UsageError::Missing("at"))?;
                    let place = read("at", &place, |name| name.parse().ok())?;
                    told.get_or_insert_default().extend([place]);
                }
                "nowhere" if told.is_none() => told = Some(BTreeSet::new()),
                _ => return Err(UsageError::Option(arg)),
            }
        }
        Ok(Self {
            joining: joins.joining()?,
            bucket,
            told,
        })
    }

    /// How it joins its cluster, and the space of the bucket.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The bucket.
    #[must_use]
    pub const fn bucket(&self) -> &BucketName {
        &self.bucket
    }

    /// The places it is to be copied to from now on, if they change.
    #[must_use]
    pub const fn told(&self) -> Option<&BTreeSet<PlaceName>> {
        self.told.as_ref()
    }
}

/// The file that says where the places are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed(PathBuf);

impl Listed {
    /// The one at `path`.
    pub(super) const fn new(path: PathBuf) -> Self {
        Self(path)
    }

    /// The files of each place, as it says them: what is sealed there stays
    /// so.
    ///
    /// # Errors
    ///
    /// When it does not read.
    pub fn open(&self) -> io::Result<Vec<Files>> {
        listed(&self.0, files)
    }
}

/// The places a file says, and the file of the keys that seal what is put
/// there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    list: Listed,
    seal: PathBuf,
}

impl Places {
    pub(super) fn new(list: Option<PathBuf>, seal: Option<PathBuf>) -> Result<Self, UsageError> {
        Ok(Self {
            list: Listed::new(list.ok_or(UsageError::Missing("<places>"))?),
            seal: seal.ok_or(UsageError::Missing("--seal"))?,
        })
    }

    /// The places, as the file says them.
    ///
    /// # Errors
    ///
    /// When a file does not read.
    pub fn open(&self) -> io::Result<Vec<Place>> {
        let ring = Arc::new(key::read(&self.seal)?);
        let places = self.list.open()?.into_iter();
        Ok(places
            .map(|files| Place::new(files, Arc::clone(&ring)))
            .collect())
    }
}

/// A line of a file that says where places are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row<'a> {
    /// What the place is called.
    pub name: PlaceName,
    pub address: &'a str,
    /// The file that says what opens it.
    pub keys: Option<&'a Path>,
    /// How long after something is put there the next is, at the least.
    pub period: Option<Duration>,
}

impl<'a> Row<'a> {
    fn read(line: &'a str) -> io::Result<Self> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let (place, period) = match words.as_slice() {
            [place @ .., "every", minutes] => {
                let minutes: NonZeroU32 = minutes.parse().map_err(|_| {
                    io::Error::other(format!("{minutes:?} is no number of minutes"))
                })?;
                (place, Some(lasting(minutes)))
            }
            place => (place, None),
        };
        let (name, address, keys) = match place {
            [name, address] => (name, address, None),
            [name, address, keys] => (name, address, Some(Path::new(*keys))),
            _ => {
                return Err(io::Error::other(
                    "a place is its name, its address and the file of its access key",
                ));
            }
        };
        Ok(Self {
            name: name.parse().map_err(io::Error::other)?,
            address,
            keys,
            period,
        })
    }
}

/// The files of the place that `row` says.
fn files(row: &Row<'_>) -> io::Result<Files> {
    let files = archival::files(row.name.clone(), row.address, row.keys)?;
    Ok(match row.period {
        Some(period) => files.every(period),
        None => files,
    })
}

/// What `open` makes of each place that the file at `path` says, a line for
/// each, and none twice.
pub(super) fn listed<T>(
    path: &Path,
    open: impl Fn(&Row<'_>) -> io::Result<T>,
) -> io::Result<Vec<T>> {
    let unread = |error: String| io::Error::other(format!("places {}: {error}", path.display()));
    let text = fs::read_to_string(path).map_err(|error| unread(error.to_string()))?;
    let mut names = BTreeSet::new();
    let mut places = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let row = Row::read(line).and_then(|row| open(&row).map(|place| (row.name, place)));
        let (name, place) = row.map_err(|error| unread(format!("{line:?}: {error}")))?;
        if names.contains(&name) {
            return Err(unread(format!("it names {name} twice")));
        }
        let _new = names.insert(name);
        places.push(place);
    }
    if places.is_empty() {
        return Err(unread("it names no place".to_owned()));
    }
    Ok(places)
}

/// The options that a copy is read with, one at a time.
#[derive(Debug, Default)]
struct Given {
    list: Option<PathBuf>,
    seal: Option<PathBuf>,
    at: Option<Moment>,
}

/// An archive on a command line that may name a cluster instead, one option at
/// a time.
#[derive(Debug, Default)]
struct Archived {
    place: Option<String>,
    opening: Opening,
}

impl Archived {
    /// Takes `arg`, with its value from `args`, if it is one of the options.
    fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg {
            "--archive" => self.place = Some(value("--archive")?),
            "--archive-keys" | "--archive-seal" => self.opening.note(arg, value)?,
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    /// The archive, if one is named, which then `joins` joins no cluster.
    fn place(self, joins: &Joins) -> Result<Option<archival::Place>, UsageError> {
        let place = self
            .place
            .map(|place| archival::Place::of("--archive", place, &self.opening))
            .transpose()?;
        match (&place, joins.named()) {
            (Some(_), Some(option)) => Err(UsageError::Both("--archive", option)),
            (None, _) => self.opening.unused().map_or(Ok(None), |option| {
                Err(UsageError::Without(option, "--archive"))
            }),
            (Some(_), None) => Ok(place),
        }
    }
}

/// What a keeper copies.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Copied {
    /// The buckets of a space, of the cluster it joins like this.
    Buckets(Joining),
    /// An archive, called by a name.
    Archive(archival::Place, String),
}

/// A keeper of the buckets of a space, or of an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rounds {
    copied: Copied,
    places: Places,
    pace: Pace,
}

/// How often a keeper copies what is to be copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pace {
    /// Once.
    Once,
    /// Again and again, one start as long after the other.
    Every(Duration),
}

/// How many minutes lie between two rounds of a keeper unless told: an hour,
/// and a day for an archive, which keeps the moments between by itself.
const EVERY: NonZeroU32 = NonZeroU32::MIN.saturating_add(59);
const EVERY_DAY: NonZeroU32 = NonZeroU32::MIN.saturating_add(24 * 60 - 1);

impl Rounds {
    /// Reads the arguments after `keeper`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let list = args.next().map(PathBuf::from);
        let (mut joins, mut archived) = (Joins::default(), Archived::default());
        let (mut seal, mut pace, mut called) = (None, None, None);
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken
                || archived.take(&arg, &mut args)? == Taken::Taken
            {
                continue;
            }
            let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
            match arg.as_str() {
                "--seal" => seal = Some(value("--seal")?.into()),
                "--as" => called = Some(value("--as")?),
                "--once" if pace.is_none() => pace = Some(Pace::Once),
                "--every" if pace.is_none() => {
                    let minutes = read("--every", &value("--every")?, |text| text.parse().ok())?;
                    pace = Some(every(minutes));
                }
                _ => return Err(UsageError::Option(arg)),
            }
        }
        let places = Places::new(list, seal)?;
        let (copied, usual) = match (archived.place(&joins)?, called) {
            (Some(archive), Some(name)) => (Copied::Archive(archive, name), EVERY_DAY),
            (Some(_), None) => return Err(UsageError::Missing("--as")),
            (None, Some(_)) => return Err(UsageError::Without("--as", "--archive")),
            (None, None) => (Copied::Buckets(joins.joining()?), EVERY),
        };
        Ok(Self {
            copied,
            places,
            pace: pace.unwrap_or_else(|| every(usual)),
        })
    }

    /// What it copies.
    #[must_use]
    pub const fn copied(&self) -> &Copied {
        &self.copied
    }

    /// The places it knows.
    #[must_use]
    pub const fn places(&self) -> &Places {
        &self.places
    }

    /// How often it copies.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.pace
    }
}

/// How long `minutes` last.
fn lasting(minutes: NonZeroU32) -> Duration {
    Duration::from_secs(u64::from(minutes.get()).saturating_mul(60))
}

/// Rounds that start `minutes` after each other.
pub(super) fn every(minutes: NonZeroU32) -> Pace {
    Pace::Every(lasting(minutes))
}

/// The copies to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Showing {
    places: Places,
    at: Option<Moment>,
}

impl Given {
    /// Takes `arg`, with its value from `args`, if it is one of the options.
    fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg {
            "--seal" => self.seal = Some(value("--seal")?.into()),
            "--at" => self.at = Some(read("--at", &value("--at")?, |at| at.parse().ok())?),
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    fn showing(self) -> Result<Showing, UsageError> {
        Ok(Showing {
            places: Places::new(self.list, self.seal)?,
            at: self.at,
        })
    }
}

impl Showing {
    /// Reads the arguments after `kept`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let mut given = Given {
            list: args.next().map(PathBuf::from),
            ..Given::default()
        };
        while let Some(arg) = args.next() {
            if given.take(&arg, &mut args)? == Taken::Other {
                return Err(UsageError::Option(arg));
            }
        }
        given.showing()
    }

    /// The places they are at.
    #[must_use]
    pub const fn places(&self) -> &Places {
        &self.places
    }

    /// The moment they are of, or the last there is.
    #[must_use]
    pub const fn at(&self) -> Option<Moment> {
        self.at
    }
}

/// Where a copy is brought back to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    /// A bucket of the space, and of the cluster, it joins like this.
    Bucket(Joining, BucketName),
    /// An archive.
    Archive(archival::Place),
}

/// A copy to bring back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bringing {
    from: Showing,
    copy: String,
    to: Target,
}

impl Bringing {
    /// Reads the arguments after `bring`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let copy = args.next().ok_or(UsageError::Missing("bring"))?;
        let (mut joins, mut archived) = (Joins::default(), Archived::default());
        let (mut given, mut to) = (Given::default(), None);
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken
                || archived.take(&arg, &mut args)? == Taken::Taken
                || given.take(&arg, &mut args)? == Taken::Taken
            {
                continue;
            }
            let mut value = |word: &'static str| args.next().ok_or(UsageError::Missing(word));
            match arg.as_str() {
                "from" => given.list = Some(value("from")?.into()),
                "to" => to = Some(read("to", &value("to")?, |name| name.parse().ok())?),
                _ => return Err(UsageError::Option(arg)),
            }
        }
        let from = given.showing()?;
        let to = match (archived.place(&joins)?, to) {
            (Some(place), None) => Target::Archive(place),
            (Some(_), Some(_)) => return Err(UsageError::Both("--archive", "to")),
            (None, Some(bucket)) => Target::Bucket(joins.joining()?, bucket),
            (None, None) => return Err(UsageError::Missing("to")),
        };
        Ok(Self { from, copy, to })
    }

    /// Where the copy is, and the moment it is brought back as of.
    #[must_use]
    pub const fn from(&self) -> &Showing {
        &self.from
    }

    /// What the copy is called.
    #[must_use]
    pub fn copy(&self) -> &str {
        &self.copy
    }

    /// Where it goes to.
    #[must_use]
    pub const fn to(&self) -> &Target {
        &self.to
    }
}

/// What a node offers to keep of large objects, `--room` and `--place`, as the
/// arguments say it so far.
#[derive(Debug, Default)]
pub(super) struct Offer {
    room: Option<Room>,
    place: Option<oleaph_meta::Place>,
}

impl Offer {
    /// Notes the `value` of `--room`.
    pub(super) fn room(&mut self, value: &str) -> Result<(), UsageError> {
        self.room = Some(read("--room", value, |text| text.parse().ok())?);
        Ok(())
    }

    /// Notes the `value` of `--place`.
    pub(super) fn stand(&mut self, value: &str) -> Result<(), UsageError> {
        self.place = Some(read("--place", value, |text| text.parse().ok())?);
        Ok(())
    }

    /// The keeper that the node `id` is, if it offers room: where it stands
    /// means nothing otherwise.
    pub(super) fn of(self, id: NodeId) -> Result<Option<Keeper>, UsageError> {
        match (self.room, self.place) {
            (Some(room), place) => Ok(Some(Keeper::new(id, room, place))),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(UsageError::Without("--place", "--room")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use oleaph_crypto::{KeyPurpose, NodeSecret};

    use super::{
        Assigning, Bringing, Copied, Listed, Pace, Places, Rounds, Row, Showing, Target, files,
    };
    use crate::args::UsageError;
    use crate::args::archival;

    /// What a client names to join.
    const JOINS: &str = " --dir d --charter c --space app";

    fn words(line: &str) -> impl Iterator<Item = String> {
        line.split(' ')
            .map(str::to_owned)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn a_bucket_is_kept_where_the_command_says() {
        let keep = |line: &str| Assigning::parse(words(&[line, JOINS].concat()));
        let names = |keeping: Assigning| {
            let told = keeping.told()?.iter().map(ToString::to_string);
            Some(told.collect::<Vec<_>>())
        };
        let kept = keep("photos at b2 at fil-one").unwrap();
        assert_eq!(kept.bucket().to_string(), "photos");
        assert_eq!(kept.joining().space().to_string(), "app");
        assert_eq!(
            names(kept),
            Some(vec!["b2".to_owned(), "fil-one".to_owned()])
        );
        assert_eq!(names(keep("photos nowhere").unwrap()), Some(Vec::new()));
        assert_eq!(names(keep("photos").unwrap()), None);
        for wrong in ["photos at", "Photos", "photos at b2 nowhere", "photos b2"] {
            assert!(keep(wrong).is_err(), "{wrong}");
        }
        assert_eq!(
            Assigning::parse(words("photos")),
            Err(UsageError::Missing("--peer"))
        );
    }

    #[test]
    fn a_keeper_copies_hourly_unless_told() {
        let pace = |line: &str| {
            let rounds = Rounds::parse(words(&[line, JOINS].concat()))?;
            let Copied::Buckets(joining) = rounds.copied() else {
                panic!("it copies buckets: {rounds:?}");
            };
            assert_eq!(joining.space().to_string(), "app");
            Ok::<_, UsageError>(rounds.pace())
        };
        let every = |minutes: u64| Ok(Pace::Every(Duration::from_secs(60 * minutes)));
        assert_eq!(pace("places --seal keys"), every(60));
        assert_eq!(pace("places --seal keys --every 5"), every(5));
        assert_eq!(pace("places --seal keys --once"), Ok(Pace::Once));
        assert_eq!(pace("places"), Err(UsageError::Missing("--seal")));
        for wrong in [
            "--every 0",
            "--once --every 5",
            "--every 5 --once",
            "--at x",
        ] {
            assert!(
                pace(&format!("places --seal keys {wrong}")).is_err(),
                "{wrong}"
            );
        }
    }

    #[test]
    fn copies_are_shown_and_brought_as_of_a_moment() {
        let at = "2026-12-23T15:00:00Z";
        let line = format!("places --seal keys --at {at}");
        let showing = Showing::parse(words(&line)).unwrap();
        assert_eq!(showing.at(), Some(at.parse().unwrap()));
        assert!(Showing::parse(words("places --seal keys --once")).is_err());

        let bring = format!("0a from places --seal keys --at {at} to photos{JOINS}");
        let bringing = Bringing::parse(words(&bring)).unwrap();
        assert_eq!(*bringing.from(), showing);
        let Target::Bucket(joining, bucket) = bringing.to() else {
            panic!("it goes to a bucket: {bringing:?}");
        };
        assert_eq!((bringing.copy(), &*bucket.to_string()), ("0a", "photos"));
        assert_eq!(joining.space().to_string(), "app");
        for missing in [
            "0a from places --seal keys",
            "0a --seal keys to photos",
            "0a to",
        ] {
            assert!(Bringing::parse(words(&[missing, JOINS].concat())).is_err());
        }
        assert!(Bringing::parse(words(&format!("{bring} --once"))).is_err());
    }

    #[test]
    fn an_archive_is_copied_daily_and_brought_back() {
        let sealed = |place: &str| {
            let bare = Box::new(archival::Place::Directory(place.into()));
            archival::Place::Sealed(bare, "shut".into())
        };
        let copy = "places --seal keys --archive db --archive-seal shut --as tokyo";
        let rounds = Rounds::parse(words(copy)).unwrap();
        let copied = Copied::Archive(sealed("db"), "tokyo".to_owned());
        assert_eq!(rounds.copied(), &copied);
        let day = Duration::from_secs(24 * 60 * 60);
        assert_eq!(rounds.pace(), Pace::Every(day));
        let bring = "0a from places --seal keys --archive db --archive-seal shut";
        let bringing = Bringing::parse(words(bring)).unwrap();
        assert_eq!(bringing.to(), &Target::Archive(sealed("db")));

        let both = |other| UsageError::Both("--archive", other);
        let without = |option| UsageError::Without(option, "--archive");
        let places = |more: &str| Rounds::parse(words(&format!("places --seal keys {more}")));
        assert_eq!(places("--archive db"), Err(UsageError::Missing("--as")));
        assert_eq!(places("--archive db --as a --dir d"), Err(both("--dir")));
        assert_eq!(places("--as a --dir d"), Err(without("--as")));
        for option in ["--archive-seal", "--archive-keys"] {
            assert_eq!(places(&format!("{option} x")), Err(without(option)));
        }
        let to = Bringing::parse(words(&format!("{bring} to photos")));
        assert_eq!(to, Err(both("to")));
        let key = NodeSecret::from_seed([2; 32]).public_key(KeyPurpose::Transport);
        for option in ["--peer", "--charter", "--space"] {
            let value = match option {
                "--peer" => &*format!("1=127.0.0.1:1,{key}"),
                _ => "app",
            };
            let joined = Bringing::parse(words(&format!("{bring} {option} {value}")));
            assert_eq!(joined, Err(both(option)));
        }
    }

    #[test]
    fn places_are_lines_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        fs::write(path("seal"), "01".repeat(32)).unwrap();
        fs::write(path("key"), "ME hush").unwrap();
        let places = Places {
            list: Listed::new(path("places")),
            seal: path("seal"),
        };
        let read = |text: &str| {
            fs::write(path("places"), text).unwrap();
            let places = places.open().map_err(|error| error.to_string())?;
            let names = places.iter().map(|place| place.name().to_string());
            Ok::<Vec<_>, String>(names.collect())
        };
        let key = path("key").display().to_string();
        let text = format!("# ours\n\nb2 https://b2.example/bucket/oleaph {key}\n nas /mnt/nas\n");
        assert_eq!(read(&text), Ok(vec!["b2".to_owned(), "nas".to_owned()]));
        assert_eq!(read("nas /a every 5"), Ok(vec!["nas".to_owned()]));
        let open = |line| Row::read(line).and_then(|row| files(&row)).unwrap();
        assert_eq!(open("nas /a every 5").period(), Duration::from_secs(300));
        assert_eq!(open("nas /a").period(), Duration::ZERO);
        for (wrong, why) in [
            ("# none", "no place"),
            ("nas /a\nnas /b", "nas twice"),
            ("nas", "a place is"),
            ("nas /a key more", "a place is"),
            ("NAS! /a", "NAS!"),
            ("b2 https://b2.example/bucket", "needs the file"),
            ("nas /a key", "takes no access key"),
            ("b2 ftp://b2.example", "no URL"),
            ("fil filecoin://mainnet/4 key", "no URL"),
            ("fil filecoin://mainnet/4/db", "account that pays"),
            (&format!("fil filecoin://mainnet/4/db {key}"), "address of"),
            ("nas /a every", "a directory takes"),
            ("nas /a every day", "\"day\" is no number"),
            ("nas /a every 0", "\"0\" is no number"),
            ("nas every 5", "a place is"),
        ] {
            let error = read(wrong).unwrap_err();
            assert!(error.contains(why), "{wrong}: {error}");
        }
    }
}
