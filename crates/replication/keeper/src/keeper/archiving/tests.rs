//! Files of an archive, copied to directories and brought back to another.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use oleaph_objects::{Moment, ObjectKey};
use oleaph_vault::{Directory, Excerpt, Vault};
use tempfile::TempDir;

use crate::tests::{MIB, Unhurried, at, body, ring};
use crate::{Archiving, Brought, Copies, Files, Filing, Holds, Identity, Place, Trouble};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// An archive, the places it is copied to, and what it is copied by.
struct World {
    root: TempDir,
    archive: Arc<Directory>,
    archiving: Archiving,
}

/// A file of this name begins with its name once it is put.
fn begins(name: &str, bytes: &[u8]) -> bool {
    bytes.starts_with(name.as_bytes())
}

impl World {
    /// An archive that is copied to `here`, at any time, and to `there`, no
    /// more than daily.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let archive = Arc::new(Directory::new(root.path().join("archive")));
        let mut world = Self {
            root,
            archive,
            archiving: Archiving::new(String::new(), Vec::new()),
        };
        world.archiving = Archiving::new("tokyo".to_owned(), world.places());
        world
    }

    fn places(&self) -> Vec<Place> {
        let files = |name: &str| {
            let vault = Unhurried::at(Directory::new(self.root.path().join(name)));
            Files::new(name.parse().unwrap(), Arc::new(vault))
        };
        let there = files("there").every(DAY);
        [files("here"), there]
            .map(|files| Place::new(files, ring("01")))
            .to_vec()
    }

    /// Puts a file of `len` bytes in the archive.
    fn put(&self, folder: &str, name: &str, len: usize) {
        let bytes = [name.as_bytes(), &body(1, len)].concat();
        self.archive.put(folder, name, &bytes).unwrap();
    }

    /// Copies `once` and a mark that says `mark`, as of `now`, a second after
    /// the moment the files are of.
    async fn copy(&mut self, once: &[(&str, &str)], mark: &str, now: u64) -> Filing {
        let mut files = Excerpt::default();
        for (folder, name) in once {
            files.add(folder, (*name).to_owned(), begins);
        }
        files.add_as("mark", "1".to_owned(), mark.as_bytes().to_vec());
        let due = self.archiving.due(at(now)).await;
        let archive: Arc<dyn Vault> = Arc::<Directory>::clone(&self.archive);
        let what = (archive, files, Moment::of(at(now.saturating_sub(1))));
        self.archiving.copy(due, what, at(now)).await
    }

    /// Brings the copy back to the archive called `name`.
    async fn bring(&self, name: &str, until: Option<Moment>) -> Result<Brought, Trouble> {
        let copies = Copies::at(self.places());
        let copy = copies.list(None).await.unwrap().remove(0).copy;
        let to = Arc::new(self.brought(name));
        copies.bring_archive((&copy, until), to).await
    }

    fn brought(&self, name: &str) -> Directory {
        Directory::new(self.root.path().join(name))
    }
}

/// What the copy at each place holds.
fn held(filing: Filing) -> BTreeMap<String, Holds> {
    let places = filing.places.into_iter();
    places
        .map(|(place, held)| (place.to_string(), held.unwrap()))
        .collect()
}

//= docs/copies.md#copy-the-whole-database
//# The keeper can copy the archive too: all keys, graphs and buckets of the
//# cluster
#[tokio::test]
async fn an_archive_comes_back_from_its_places_alone() {
    let mut world = World::new();
    assert!(!world.archiving.due(at(10)).await.is_none(), "no copy yet");
    world.put("base/1", "a", 2 * MIB + 5);
    world.put("log", "b", 100);
    world.put("log", "unnamed", 100);
    let first = [("base/1", "a"), ("log", "b")];
    let of_both = held(world.copy(&first, "first", 10).await);
    let here = &of_both["here"];
    assert_eq!(
        here.of,
        Identity::Archive {
            name: "tokyo".to_owned()
        }
    );
    assert_eq!(here.of.to_string(), "the archive of tokyo");
    assert_eq!(here.through, Moment::of(at(9)));
    let bytes = u64::try_from(2 * MIB + 5 + 1 + 100 + 1 + "first".len()).unwrap();
    assert_eq!((here.objects, here.bytes), (3, bytes));
    assert_eq!(of_both["there"], *here);

    // What is put once is not read again. The mark was put over.
    fs::write(world.root.path().join("archive/base/1/a"), "").unwrap();
    world.put("log", "c", 100);
    let second = [("base/1", "a"), ("log", "c")];
    let next = held(world.copy(&second, "other", 20).await);
    assert_eq!(next["here"].through, Moment::of(at(19)));
    assert_eq!(next["there"], *here, "it takes one a day");
    let day = 10 + DAY.as_secs();
    assert!(!world.archiving.due(at(day)).await.is_none());

    drop(fs::remove_dir_all(world.root.path().join("archive")));
    let files = |name: &str| {
        let vault = world.brought(name);
        ["base/1", "log", "mark"].map(|folder| vault.names(folder).unwrap())
    };
    let last = world.bring("last", None).await.unwrap();
    assert_eq!(
        (last.put, last.there, last.through),
        (3, 0, Moment::of(at(19)))
    );
    assert_eq!((&last.differing, &last.lacking), (&vec![], &vec![]));
    assert_eq!(files("last"), [["a"], ["c"], ["1"]]);
    let vault = world.brought("last");
    let long = [&b"a"[..], &body(1, 2 * MIB + 5)].concat();
    assert_eq!(vault.get("base/1", "a").unwrap(), Some(long));
    assert_eq!(vault.get("mark", "1").unwrap().unwrap(), b"other");

    let then = world.bring("last", Some(Moment::of(at(18)))).await.unwrap();
    assert_eq!(
        (then.put, then.there, then.through),
        (1, 1, Moment::of(at(9)))
    );
    let differing: Vec<_> = then.differing.iter().map(ObjectKey::as_str).collect();
    assert_eq!(differing, ["mark/1"], "it stays");
    assert_eq!(vault.get("mark", "1").unwrap().unwrap(), b"other");
    drop(world.bring("then", Some(Moment::of(at(18)))).await.unwrap());
    assert_eq!(files("then"), [["a"], ["b"], ["1"]]);
}

//= docs/copies.md#copy-the-whole-database
//# If the archive is too damaged for a complete copy, none is made
#[tokio::test]
async fn a_file_that_is_gone_or_damaged_fails_the_copy() {
    let mut world = World::new();
    world.put("log", "a", 10);
    let good = held(world.copy(&[("log", "a")], "", 10).await);
    fs::write(world.root.path().join("archive/log/b"), "damaged").unwrap();
    for (name, why) in [("b", "damaged"), ("c", "gone")] {
        let filing = world.copy(&[("log", "a"), ("log", name)], "", 20).await;
        let places: Vec<_> = filing.places.iter().map(|(at, _)| at.as_str()).collect();
        assert_eq!(places, ["there", "here"], "that which is not due, first");
        let (_, there) = &filing.places[0];
        assert_eq!(there.as_ref().unwrap(), &good["there"]);
        let (_, here) = &filing.places[1];
        let error = here.as_ref().unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
    }
    let last = world.bring("last", None).await.unwrap();
    assert_eq!(last.through, Moment::of(at(9)), "the one before stays");
}

#[tokio::test]
async fn what_is_put_off_is_said_of_each_place_that_is_due() {
    let mut world = World::new();
    let due = world.archiving.due(at(10)).await;
    let filing = due.put_off(|| Trouble::NotYet);
    let why: Vec<_> = filing
        .places
        .iter()
        .map(|(_, it)| it.as_ref().unwrap_err())
        .collect();
    assert!(
        matches!(why[..], [Trouble::NotYet, Trouble::NotYet]),
        "{why:?}"
    );
    world.archiving = Archiving::new("tokyo".to_owned(), world.places().split_off(1));
    let _held = held(world.copy(&[], "", 10).await);
    let rested = world.archiving.due(at(20)).await;
    assert!(rested.is_none());
    assert_eq!(held(rested.put_off(|| Trouble::NotYet)).len(), 1);
    let paid = world.archiving.paid().await;
    assert_eq!(paid.len(), 1);
}

//= docs/copies.md#copy-the-whole-database
//# `oleaph bring` fails if any file is missing.
#[tokio::test]
async fn an_archive_comes_back_as_far_as_places_hold_it() {
    let mut world = World::new();
    world.put("log", "a", 10);
    let _held = held(world.copy(&[("log", "a")], "mark", 10).await);
    for place in ["here", "there"] {
        let copies = world.root.path().join(place).join("copy");
        let copy = fs::read_dir(copies).unwrap().next().unwrap().unwrap();
        fs::remove_dir_all(copy.path().join("bundle")).unwrap();
    }
    let brought = world.bring("last", None).await.unwrap();
    let lacking: Vec<_> = brought.lacking.iter().map(ObjectKey::as_str).collect();
    assert_eq!((brought.put, lacking), (0, vec!["log/a", "mark/1"]));
}
