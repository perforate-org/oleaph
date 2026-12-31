//! The files of a node's logs, and which are removed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, DirEntry, OpenOptions};
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use crate::moment::Hour;
use crate::{Limits, Moment, Owner, Place};

/// The name of a file: the hour in which the calls in it began, and when it
/// was begun itself, in milliseconds: no two of an owner were at once, and
/// nothing is appended to one once a later one is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Name {
    hour: Hour,
    begun: u64,
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.hour.get(), self.begun)
    }
}

impl Name {
    /// The hour in which the calls in it began.
    pub(crate) const fn hour(self) -> Hour {
        self.hour
    }

    /// When it was begun itself.
    pub(crate) const fn begun(self) -> u64 {
        self.begun
    }

    /// The file named `text`, if a file of ours is named so.
    fn read(text: &str) -> Option<Self> {
        let (hour, begun) = text.split_once('-')?;
        let name = Self {
            hour: Hour::new(hour.parse().ok()?),
            begun: begun.parse().ok()?,
        };
        // Only one text names each.
        (name.to_string() == text).then_some(name)
    }
}

/// What lies in `dir`: nothing, if there is no such folder.
fn listed(dir: &Path) -> io::Result<Vec<DirEntry>> {
    match fs::read_dir(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        entries => entries?.collect(),
    }
}

/// The files in `folder`, the oldest first.
pub(crate) fn files(folder: &Path) -> io::Result<BTreeMap<Name, PathBuf>> {
    let entries = listed(folder)?.into_iter();
    let files = entries.filter_map(|entry| {
        let name = Name::read(entry.file_name().to_str()?)?;
        Some((name, entry.path()))
    });
    Ok(files.collect())
}

/// Removes what `remove` removes: there is nothing to do if it is gone.
fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Those that have a folder in `dir`.
pub(crate) fn owners(dir: &Path) -> io::Result<Vec<Owner>> {
    let mut owners = Vec::new();
    for space in listed(dir)? {
        let name = space.file_name();
        if name == Owner::NODE {
            owners.push(Owner::node());
        }
        let place = name.to_str().and_then(|text| text.parse::<Place>().ok());
        let Some(place) = place else { continue };
        let apps = listed(&space.path())?.into_iter();
        let owned = |app: DirEntry| Owner::within(place.clone(), app.file_name().to_str()?);
        owners.extend(apps.filter_map(owned));
    }
    Ok(owners)
}

/// What a file is named, in the folder of a place, that says whose the place is:
/// no app is named so.
const WHOSE: &str = "@whose";

/// What the logs in `dir` say of whose `place` is, if they do.
pub(crate) fn whose(dir: &Path, place: &Place) -> io::Result<Option<Vec<u8>>> {
    match fs::read(dir.join(place.to_string()).join(WHOSE)) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        whose => whose.map(Some),
    }
}

/// Has the logs in `dir` say `whose` place `place` is, for as long as any of it
/// are there.
pub(crate) fn own(dir: &Path, place: &Place, whose: &[u8]) -> io::Result<()> {
    let folder = dir.join(place.to_string());
    let new = folder.join("@new");
    fs::write(&new, whose)?;
    fs::rename(new, folder.join(WHOSE))
}

/// The files of an app.
#[derive(Debug, Default)]
struct Shelf {
    /// How many bytes each has.
    sizes: BTreeMap<Name, u64>,
    /// The one that this process appends to, if any.
    open: Option<Name>,
}

impl Shelf {
    /// The files that lie in `folder`.
    fn read(folder: &Path) -> io::Result<Self> {
        let mut sizes = BTreeMap::new();
        for (name, path) in files(folder)? {
            let _new = sizes.insert(name, fs::metadata(path)?.len());
        }
        Ok(Self { sizes, open: None })
    }

    /// Takes out the oldest file, if it is of an
    /// hour before `since`, or all have too many bytes for `limits`.
    fn outlived(&mut self, since: Hour, limits: &Limits) -> Option<Name> {
        let size = self.size();
        let oldest = self.sizes.first_entry()?;
        let is_old = oldest.key().hour < since;
        (is_old || limits.is_much_of_one(size)).then(|| oldest.remove_entry().0)
    }

    fn size(&self) -> u64 {
        self.sizes
            .values()
            .fold(0, |sum, size| sum.saturating_add(*size))
    }

    /// The file that calls of `hour` are to be appended to, which may be begun
    /// `now`.
    fn at(&mut self, hour: Hour, now: Moment, limits: &Limits) -> Name {
        let open = self.open.filter(|open| {
            let size = self.sizes.get(open);
            open.hour == hour && size.is_some_and(|size| !limits.is_full(*size))
        });
        let name = open.unwrap_or_else(|| {
            let last = self.sizes.keys().map(|name| name.begun).max();
            let next = last.map_or(0, |last| last.saturating_add(1));
            Name {
                hour,
                begun: now.millis().max(next),
            }
        });
        self.open = Some(name);
        name
    }
}

/// The files of all the apps of a node, which one thread alone changes.
#[derive(Debug)]
pub(crate) struct Shelves {
    dir: PathBuf,
    limits: Limits,
    of: BTreeMap<Owner, Shelf>,
}

impl Shelves {
    /// The files that lie in `dir`.
    pub(crate) fn open(dir: PathBuf, limits: Limits) -> io::Result<Self> {
        let owners = owners(&dir)?.into_iter();
        let shelves = owners.map(|owner| {
            let shelf = Shelf::read(&owner.folder(&dir))?;
            Ok((owner, shelf))
        });
        let of = shelves.collect::<io::Result<_>>()?;
        Ok(Self { dir, limits, of })
    }

    /// Appends `block`, of calls of `owner` that began in the hour of `at`, as
    /// it is `now`.
    pub(crate) fn append(
        &mut self,
        owner: &Owner,
        (at, now): (Moment, Moment),
        block: &[u8],
    ) -> io::Result<()> {
        let folder = owner.folder(&self.dir);
        let files = self.of.entry(owner.clone()).or_default();
        let name = files.at(at.hour(), now, &self.limits);
        let path = folder.join(name.to_string());
        let mut options = OpenOptions::new();
        let written = if files.sizes.contains_key(&name) {
            options.append(true)
        } else {
            fs::create_dir_all(&folder)?;
            options.write(true).create_new(true)
        }
        .open(path)
        .and_then(|mut file| file.write_all(block));
        let size = files.sizes.entry(name).or_default();
        *size = size.saturating_add(u64::try_from(block.len()).unwrap_or(u64::MAX));
        if written.is_err() {
            // What is behind a torn block is not read.
            files.open = None;
        }
        written
    }

    /// The areas of which there are files.
    fn areas(&self) -> BTreeSet<Place> {
        let places = self.of.keys().filter_map(Owner::place);
        places
            .filter(|place| matches!(place, Place::Area { .. }))
            .cloned()
            .collect()
    }

    /// Takes out the oldest files of the apps that are `among` those meant, for
    /// as long as what they have together `is_much`.
    fn thin(
        &mut self,
        among: impl Fn(&Owner) -> bool,
        is_much: impl Fn(u64) -> bool,
    ) -> Vec<(Owner, Name)> {
        let meant = self.of.iter().filter(|(owner, _)| among(owner));
        let mut size = meant.fold(0_u64, |sum, (_, shelf)| sum.saturating_add(shelf.size()));
        let mut gone = Vec::new();
        while is_much(size) {
            let Some((file, bytes)) = self.oldest(&among, |_| true) else {
                break;
            };
            size = size.saturating_sub(bytes);
            gone.push(file);
        }
        gone
    }

    /// Removes the files that are too old at `now`, and the oldest of those
    /// that take too much room.
    pub(crate) fn prune(&mut self, now: Moment) -> io::Result<()> {
        let since = self.limits.since(now).hour();
        let mut removed = Vec::new();
        for (owner, shelf) in &mut self.of {
            while let Some(name) = shelf.outlived(since, &self.limits) {
                removed.push((owner.clone(), name));
            }
        }
        let limits = self.limits;
        for place in self.areas() {
            let limits = limits.of(&place);
            removed.extend(self.thin(
                |owner| owner.place() == Some(&place),
                |size| limits.is_much_of_one(size),
            ));
        }
        removed.extend(self.thin(|_| true, |size| limits.is_much_of_all(size)));
        self.remove(removed)
    }

    /// Removes the oldest files until they gave back `bytes`, but none of the
    /// hour that it is `now`. Tells how many they gave back.
    pub(crate) fn shed(&mut self, now: Moment, bytes: u64) -> io::Result<u64> {
        let (mut freed, mut removed) = (0_u64, Vec::new());
        while freed < bytes {
            let Some((file, size)) = self.oldest(|_| true, |hour| hour < now.hour()) else {
                break;
            };
            freed = freed.saturating_add(size);
            removed.push(file);
        }
        self.remove(removed).map(|()| freed)
    }

    /// Takes out the oldest file of those that are `among` the ones meant, if
    /// it is of an hour that `may` go, and how many bytes it has.
    fn oldest(
        &mut self,
        among: impl Fn(&Owner) -> bool,
        may: impl Fn(Hour) -> bool,
    ) -> Option<((Owner, Name), u64)> {
        let shelves = self.of.iter_mut().filter(|(owner, _)| among(owner));
        let (owner, file) = shelves
            .filter_map(|(owner, shelf)| Some((owner, shelf.sizes.first_entry()?)))
            .filter(|(_, file)| may(file.key().hour))
            .min_by_key(|(_, file)| *file.key())?;
        let (name, bytes) = file.remove_entry();
        Some(((owner.clone(), name), bytes))
    }

    /// Removes the files `removed`, which were taken out already.
    fn remove(&mut self, removed: Vec<(Owner, Name)>) -> io::Result<()> {
        let mut done = Ok(());
        for (owner, name) in removed {
            let path = owner.folder(&self.dir).join(name.to_string());
            // One that cannot be removed holds none of the others back.
            let this = gone(fs::remove_file(path));
            done = done.and(this);
        }
        let before = self.areas();
        let left = self.leave(&before);
        done.and(left)
    }

    /// Removes the folders of the areas, of those `before`, that have no files
    /// any more: spaces come and go there.
    fn leave(&mut self, before: &BTreeSet<Place>) -> io::Result<()> {
        let gone = |owner: &Owner, shelf: &Shelf| {
            matches!(owner.place(), Some(Place::Area { .. })) && shelf.sizes.is_empty()
        };
        self.of.retain(|owner, shelf| !gone(owner, shelf));
        let mut done = Ok(());
        for place in before.difference(&self.areas()) {
            let folder = self.dir.join(place.to_string());
            let this = self::gone(fs::remove_dir_all(folder));
            done = done.and(this);
        }
        done
    }

    /// Removes all the files of `owner`.
    pub(crate) fn forget(&mut self, owner: &Owner) -> io::Result<()> {
        let before = self.areas();
        let _shelf = self.of.remove(owner);
        gone(fs::remove_dir_all(owner.folder(&self.dir)))?;
        self.leave(&before)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::{ErrorKind, Name, Shelves, files, gone, own, owners, whose};
    use crate::limits::tests::SMALL;
    use crate::{Moment, Owner, Place};

    const HOUR: u64 = 3_600_000;

    fn owner(app: &str) -> Owner {
        Owner::new(Place::Space(1), app).unwrap()
    }

    /// The hours of the files, the oldest first.
    fn names(dir: &Path, owner: &Owner) -> Vec<String> {
        let files = files(&owner.folder(dir)).unwrap();
        files
            .keys()
            .map(|name| name.hour().get().to_string())
            .collect()
    }

    fn at(hour: u64) -> Moment {
        Moment::from_millis(hour.saturating_mul(HOUR)).after(1)
    }

    #[test]
    fn only_files_of_ours_have_names() {
        let name = Name::read("12-3").unwrap();
        assert_eq!((name.hour().get(), name.to_string().as_str()), (12, "12-3"));
        for other in ["12", "12-", "-3", "012-3", "12-+3", "a-b", "12-3.tmp"] {
            assert_eq!(Name::read(other), None, "{other}");
        }
    }

    #[test]
    fn what_is_gone_needs_no_removal_and_what_stays_is_told() {
        let of = |kind: ErrorKind| gone(Err(kind.into()));
        assert!(of(ErrorKind::NotFound).is_ok());
        assert!(of(ErrorKind::PermissionDenied).is_err());
    }

    #[test]
    fn a_file_is_of_an_hour_and_of_one_process() {
        let dir = tempfile::tempdir().unwrap();
        let app = owner("shop");
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        shelves.append(&app, (at(5), at(5)), &[1; 15]).unwrap();
        shelves.append(&app, (at(5), at(5)), &[2; 15]).unwrap();
        assert_eq!(names(dir.path(), &app), ["5"]);
        shelves.append(&app, (at(5), at(5)), &[3; 5]).unwrap();
        shelves.append(&app, (at(6), at(6)), &[4; 5]).unwrap();
        shelves.append(&app, (at(5), at(5)), &[5; 5]).unwrap();
        assert_eq!(names(dir.path(), &app), ["5", "5", "5", "6"]);
        let all = files(&app.folder(dir.path())).unwrap();
        let first = fs::read(all.values().next().unwrap()).unwrap();
        assert_eq!(first, [[1; 15], [2; 15]].concat());
        let mut again = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        again.append(&app, (at(6), at(6)), &[6; 5]).unwrap();
        assert_eq!(names(dir.path(), &app), ["5", "5", "5", "6", "6"]);
        let mut begun: Vec<_> = files(&app.folder(dir.path()))
            .unwrap()
            .into_keys()
            .collect();
        begun.sort_unstable_by_key(|name| name.begun());
        let hours: Vec<_> = begun.iter().map(|name| name.hour().get()).collect();
        assert_eq!(hours, [5, 5, 6, 5, 6], "each after the one before");
    }

    #[test]
    fn what_is_too_old_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let app = owner("shop");
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        for hour in [9, 10, 20] {
            shelves.append(&app, (at(hour), at(hour)), &[1; 5]).unwrap();
        }
        shelves.prune(at(19)).unwrap();
        assert_eq!(names(dir.path(), &app), ["9", "10", "20"]);
        shelves.prune(at(20)).unwrap();
        assert_eq!(
            names(dir.path(), &app),
            ["10", "20"],
            "a part of it is young"
        );
    }

    #[test]
    fn the_oldest_makes_room() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (owner("one"), owner("two"));
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        for hour in 11..=15 {
            shelves
                .append(&one, (at(hour), at(hour)), &[1; 20])
                .unwrap();
        }
        for hour in 12..=13 {
            shelves
                .append(&two, (at(hour), at(hour)), &[1; 25])
                .unwrap();
        }
        shelves.prune(at(15)).unwrap();
        assert_eq!(names(dir.path(), &one).len(), 5, "as much as there may be");
        assert_eq!(names(dir.path(), &two).len(), 2);
        // Another process counts what it finds.
        shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        shelves.append(&one, (at(15), at(15)), &[1; 1]).unwrap();
        shelves.prune(at(15)).unwrap();
        assert_eq!(
            names(dir.path(), &one)[0],
            "12",
            "over what one app may have"
        );
        assert_eq!(names(dir.path(), &two).len(), 2);
        shelves.append(&two, (at(14), at(14)), &[1; 20]).unwrap();
        shelves.prune(at(15)).unwrap();
        assert_eq!(names(dir.path(), &one)[0], "13", "over what all may have");
        assert_eq!(names(dir.path(), &two), ["12", "13", "14"]);
    }

    //= docs/apps.md#read-its-logs
    //# When less than 5% of the disk is free, the oldest go first.
    #[test]
    fn the_oldest_goes_when_the_disk_is_short_but_not_what_was_just_logged() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (owner("one"), Owner::node());
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        for hour in 11..=13 {
            shelves
                .append(&one, (at(hour), at(hour)), &[1; 10])
                .unwrap();
            shelves.append(&two, (at(hour), at(hour)), &[1; 7]).unwrap();
        }
        assert_eq!(shelves.shed(at(13), 0).unwrap(), 0);
        assert_eq!(shelves.shed(at(13), 18).unwrap(), 27, "no less than asked");
        assert_eq!(
            names(dir.path(), &one).len() + names(dir.path(), &two).len(),
            3
        );
        assert_eq!(shelves.shed(at(13), 1000).unwrap(), 7);
        assert_eq!(names(dir.path(), &one), ["13"]);
        assert_eq!(names(dir.path(), &two), ["13"]);
    }

    #[test]
    fn the_apps_of_an_area_have_room_together() {
        let dir = tempfile::tempdir().unwrap();
        let of = |prefix, app| {
            let prefix = [prefix].into();
            Owner::new(Place::Area { shard: 1, prefix }, app).unwrap()
        };
        let (one, two, other) = (of(7, "one"), of(7, "two"), of(8, "one"));
        let third = of(9, "one");
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        let blocks = [
            (&one, 11),
            (&two, 12),
            (&other, 11),
            (&one, 13),
            (&third, 14),
        ];
        for (app, hour) in blocks {
            shelves.append(app, (at(hour), at(hour)), &[1; 3]).unwrap();
        }
        shelves.prune(at(15)).unwrap();
        assert_eq!(names(dir.path(), &one), ["13"], "7 bytes for an area");
        assert_eq!(names(dir.path(), &two), ["12"]);
        assert_eq!(names(dir.path(), &other), ["11"]);
        assert_eq!(names(dir.path(), &third), ["14"]);
    }

    #[test]
    fn whose_an_area_is_goes_with_the_last_of_its_logs() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = [7].into();
        let place = Place::Area { shard: 1, prefix };
        let (one, two) = ["one", "two"]
            .map(|app| Owner::new(place.clone(), app).unwrap())
            .into();
        let space = owner("shop");
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        assert!(own(dir.path(), &place, b"ann").is_err(), "nothing is there");
        shelves.append(&one, (at(1), at(1)), &[1; 3]).unwrap();
        shelves.append(&two, (at(5), at(5)), &[1; 3]).unwrap();
        shelves.append(&space, (at(1), at(1)), &[1; 3]).unwrap();
        assert_eq!(whose(dir.path(), &place).unwrap(), None);
        own(dir.path(), &place, b"ann").unwrap();
        let told = || whose(dir.path(), &place).unwrap();
        assert_eq!(told().as_deref(), Some(&b"ann"[..]));
        assert_eq!(owners(dir.path()).unwrap().len(), 3, "no app is named so");
        shelves.prune(at(12)).unwrap();
        assert_eq!(told().as_deref(), Some(&b"ann"[..]), "one app is left");
        shelves.prune(at(100)).unwrap();
        assert_eq!(told(), None);
        assert_eq!(owners(dir.path()).unwrap(), [space], "it may log again");
        shelves.append(&one, (at(100), at(100)), &[1; 3]).unwrap();
        assert_eq!(names(dir.path(), &one), ["100"]);
        own(dir.path(), &place, b"ann").unwrap();
        shelves.forget(&one).unwrap();
        assert_eq!(told(), None, "its last app is gone");
        fs::create_dir_all(dir.path().join(place.to_string()).join(super::WHOSE)).unwrap();
        assert!(whose(dir.path(), &place).is_err(), "it cannot be read");
    }

    #[test]
    fn an_app_that_is_gone_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (owner("one"), owner("two"));
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        shelves.append(&one, (at(1), at(1)), &[1; 5]).unwrap();
        shelves.append(&two, (at(1), at(1)), &[1; 5]).unwrap();
        shelves.forget(&one).unwrap();
        shelves.forget(&one).unwrap();
        assert_eq!(names(dir.path(), &one), [""; 0]);
        assert_eq!(names(dir.path(), &two), ["1"]);
        shelves.append(&one, (at(1), at(1)), &[1; 5]).unwrap();
        assert_eq!(names(dir.path(), &one), ["1"], "installed again");
    }

    #[test]
    fn what_is_not_ours_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("x/shop")).unwrap();
        fs::create_dir_all(dir.path().join("1/shop")).unwrap();
        fs::create_dir_all(dir.path().join("1/Shop")).unwrap();
        fs::write(dir.path().join("1/shop/notes"), [1; 500]).unwrap();
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        assert_eq!(shelves.of.len(), 1);
        shelves.prune(at(1000)).unwrap();
        assert!(dir.path().join("1/shop/notes").exists());
        fs::write(dir.path().join("2"), "").unwrap();
        assert!(Shelves::open(dir.path().to_owned(), SMALL).is_err());
    }

    #[test]
    fn a_block_that_was_not_written_is_followed_by_none() {
        let dir = tempfile::tempdir().unwrap();
        let app = owner("shop");
        let mut shelves = Shelves::open(dir.path().to_owned(), SMALL).unwrap();
        shelves.append(&app, (at(5), at(5)), &[1; 5]).unwrap();
        fs::remove_dir_all(dir.path().join("1")).unwrap();
        assert!(shelves.append(&app, (at(5), at(5)), &[1; 5]).is_err());
        shelves.append(&app, (at(5), at(5)), &[1; 5]).unwrap();
        assert_eq!(names(dir.path(), &app), ["5"]);
        // One that is gone already is as good as removed.
        shelves.prune(at(100)).unwrap();
        assert_eq!(names(dir.path(), &app), [""; 0]);
    }
}
