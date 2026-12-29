//! Buckets in memory, copied to directories and brought back.

use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use std::{fs, io};

use oleaph_client::{Chunk, ChunkName};
use oleaph_objects::{
    BucketName, Catalog, Contents, Copied, Copying, ETag, Entry, Failed, Found, LEAST_PART, Memory,
    Moment, ObjectKey, PlaceName, Put, Store, Upload, Uploads, When,
};
use oleaph_seal::Keyring;
use oleaph_vault::{Directory, Ranged, Vault};
use parking_lot::Mutex;
use tempfile::TempDir;

use crate::page::{Laid, Object};
use crate::{
    Brought, Carried, Checked, Copies, Files, Identity, Keeper, Kept, Mended, Place, Pruned,
    Trouble, carry, check, prune,
};

pub(crate) const MIB: usize = 1 << 20;

/// A cluster's buckets, and the places they are copied to.
struct World {
    root: TempDir,
    store: Memory,
    catalog: Catalog<Memory>,
    bucket: BucketName,
}

pub(crate) fn at(seconds: u64) -> SystemTime {
    let since = Duration::from_secs(1_800_000_000).saturating_add(Duration::from_secs(seconds));
    SystemTime::UNIX_EPOCH.checked_add(since).unwrap()
}

pub(crate) fn ring(digits: &str) -> Arc<Keyring> {
    Arc::new(digits.repeat(32).parse().unwrap())
}

fn key(key: &str) -> ObjectKey {
    key.parse().unwrap()
}

/// `len` bytes that no other seed has.
pub(crate) fn body(seed: u8, len: usize) -> Vec<u8> {
    let hasher = blake3::Hasher::new_keyed(&[seed; 32]);
    let mut bytes = vec![0; len];
    hasher.finalize_xof().fill(&mut bytes);
    bytes
}

impl World {
    /// The bucket `photos`, to be copied to `places`.
    async fn copied_to(places: &[&str]) -> Self {
        let store = Memory::default();
        let world = Self {
            root: tempfile::tempdir().unwrap(),
            catalog: Catalog::new(store.clone()),
            store,
            bucket: "photos".parse().unwrap(),
        };
        world.catalog.create(&world.bucket, at(0)).await.unwrap();
        let places = places.iter().map(|place| place.parse().unwrap()).collect();
        let copying = Copying::of(&world.catalog);
        copying.keep(&world.bucket, &places).await.unwrap();
        world
    }

    fn path(&self, place: &str) -> PathBuf {
        self.root.path().join(place)
    }

    fn place(&self, name: &str, ring: &Arc<Keyring>) -> Place {
        let vault = Arc::new(Unhurried::at(Directory::new(self.path(name))));
        Place::new(Files::new(name.parse().unwrap(), vault), Arc::clone(ring))
    }

    fn places(&self) -> Vec<Place> {
        let names = ["here", "there"];
        names.map(|name| self.place(name, &ring("01"))).to_vec()
    }

    fn keeper(&self) -> Keeper<Memory> {
        let catalog = Catalog::new(self.store.clone());
        Keeper::new(catalog, "app".to_owned(), self.places())
    }

    async fn put(&self, name: &str, body: Vec<u8>, now: u64) {
        let upload = Upload::of(body).typed("image/avif").noting("by", name);
        let to = (&self.bucket, &key(name));
        let put = self.catalog.put(to, upload, When::Always, at(now));
        let _entry = put.await.unwrap();
    }

    /// Puts an object of `parts` at `name`.
    async fn put_parts(&self, name: &str, parts: [(u16, Vec<u8>); 2]) {
        let (to, uploads) = (key(name), Uploads::of(&self.catalog));
        let begun = Upload::of(Vec::new()).typed("video/av1");
        let id = uploads.begin((&self.bucket, &to), begun, at(5));
        let id = (&self.bucket, &to, id.await.unwrap());
        let mut listed = Vec::new();
        for (number, part) in parts {
            let number = NonZeroU16::new(number).unwrap();
            let mut filling = uploads.part(id, number).await.unwrap();
            self.catalog.fill(&mut filling, &part).await.unwrap();
            let tag = uploads.finish_part(filling, (id.2, number), at(5));
            listed.push((number, tag.await.unwrap()));
        }
        let done = uploads.complete(id, &listed, When::Always, at(6));
        let _entry = done.await.unwrap();
    }

    /// The files of the copy at `place` of `kind`.
    fn files(&self, place: &str, kind: &str) -> Vec<PathBuf> {
        let copies = Directory::new(self.path(place)).names("copy").unwrap();
        let [copy] = &copies[..] else {
            panic!("one copy: {copies:?}");
        };
        let folder = self.path(place).join("copy").join(copy).join(kind);
        let Ok(files) = fs::read_dir(folder) else {
            return Vec::new();
        };
        let mut files: Vec<_> = files.map(|file| file.unwrap().path()).collect();
        files.sort();
        files
    }

    async fn list(&self, until: Option<Moment>) -> Vec<Kept> {
        Copies::at(self.places()).list(until).await.unwrap()
    }

    /// Brings the copy back to an empty cluster.
    async fn bring(&self, until: Option<Moment>) -> (Catalog<Memory>, Brought) {
        let catalog = Catalog::new(Memory::default());
        let brought = self.bring_to(&catalog, until).await.unwrap();
        (catalog, brought)
    }

    async fn bring_to(
        &self,
        catalog: &Catalog<Memory>,
        until: Option<Moment>,
    ) -> Result<Brought, Trouble> {
        let copy = self.list(None).await.remove(0).copy;
        let copies = Copies::at(self.places());
        let to = (catalog, &self.bucket);
        copies.bring((&copy, until), to, at(9000)).await
    }

    /// Asserts that `catalog` holds what the bucket does.
    async fn assert_same(&self, catalog: &Catalog<Memory>) {
        let ours = objects(&self.catalog, &self.bucket).await;
        let theirs = objects(catalog, &self.bucket).await;
        let names = |all: &[(ObjectKey, Entry)]| -> Vec<_> {
            all.iter().map(|(key, _)| key.clone()).collect()
        };
        assert_eq!(names(&ours), names(&theirs));
        for ((key, one), (_, other)) in ours.iter().zip(&theirs) {
            assert_eq!(one.etag(), other.etag(), "{key}");
            assert_eq!(one.size(), other.size(), "{key}");
            assert_eq!(one.created(), other.created(), "{key}");
            assert_eq!(one.content_type(), other.content_type(), "{key}");
            assert_eq!(one.metadata(), other.metadata(), "{key}");
            let one = chunks(&self.catalog, &self.bucket, one).await;
            let other = chunks(catalog, &self.bucket, other).await;
            assert_eq!(one, other, "{key}");
        }
    }
}

/// What was done to a file.
#[derive(Debug, Clone)]
enum Change {
    Put(Vec<u8>),
    Removed,
}

/// A place that takes what is put and removed only once it is settled: whoever
/// does not wait for that finds it here, and others do not.
#[derive(Debug)]
pub(crate) struct Unhurried {
    there: Directory,
    /// The changes that wait, with the folder and name of the file of each.
    waiting: Mutex<Vec<(String, String, Change)>>,
}

impl Unhurried {
    pub(crate) const fn at(there: Directory) -> Self {
        Self {
            there,
            waiting: Mutex::new(Vec::new()),
        }
    }

    fn change(&self, folder: &str, name: &str, change: Change) {
        let change = (folder.to_owned(), name.to_owned(), change);
        self.waiting.lock().push(change);
    }
}

impl Vault for Unhurried {
    fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.change(folder, name, Change::Put(bytes.to_vec()));
        Ok(())
    }

    fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
        let waiting = self.waiting.lock().clone();
        let mut last = waiting.into_iter().rev();
        match last.find(|(of, named, _)| (&**of, &**named) == (folder, name)) {
            Some((.., Change::Put(bytes))) => Ok(Some(bytes)),
            Some((.., Change::Removed)) => Ok(None),
            None => self.there.get(folder, name),
        }
    }

    fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
        Ok(self.get(folder, name)?.is_some())
    }

    fn names(&self, folder: &str) -> io::Result<Vec<String>> {
        let mut names = BTreeSet::from_iter(self.there.names(folder)?);
        let waiting = self.waiting.lock().clone();
        for (_, name, change) in waiting.into_iter().filter(|(of, ..)| of == folder) {
            let _changed = match change {
                Change::Put(_) => names.insert(name),
                Change::Removed => names.remove(&name),
            };
        }
        Ok(names.into_iter().collect())
    }

    fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
        self.there.dated(folder)
    }

    fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
        self.change(folder, name, Change::Removed);
        Ok(())
    }

    fn place(&self, folder: &str, name: &str) -> String {
        self.there.place(folder, name)
    }
}

impl Ranged for Unhurried {
    fn part(&self, folder: &str, name: &str, range: (u64, u64)) -> io::Result<Option<Vec<u8>>> {
        let start = usize::try_from(range.0).map_err(io::Error::other)?;
        let len = usize::try_from(range.1).map_err(io::Error::other)?;
        let file = self.get(folder, name)?;
        Ok(file.map(|file| file.into_iter().skip(start).take(len).collect()))
    }

    fn settle(&self) -> io::Result<()> {
        let waiting = std::mem::take(&mut *self.waiting.lock());
        for (folder, name, change) in waiting {
            match change {
                Change::Put(bytes) => self.there.put(&folder, &name, &bytes)?,
                Change::Removed => self.there.remove(&folder, &name)?,
            }
        }
        Ok(())
    }

    fn paid(&self) -> io::Result<Option<SystemTime>> {
        Ok(Some(at(77)))
    }
}

/// Keys in memory, and how often a key, and a chunk, of them was read.
#[derive(Debug, Default, Clone)]
struct Counting {
    store: Memory,
    keys: Arc<AtomicUsize>,
    chunks: Arc<AtomicUsize>,
}

impl Counting {
    /// A keeper of the buckets of `world`, whose reads this counts.
    fn keeper(world: &World) -> (Self, Keeper<Self>) {
        let counting = Self {
            store: world.store.clone(),
            ..Self::default()
        };
        let catalog = Catalog::new(counting.clone());
        let keeper = Keeper::new(catalog, "app".to_owned(), world.places());
        (counting, keeper)
    }
}

impl Store for Counting {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        let _before = self.keys.fetch_add(1, Ordering::Relaxed);
        self.store.get(key).await
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        self.store.scan(start, end, most).await
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        self.store.put(key, value, when).await
    }

    async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
        self.store.delete(key).await
    }

    async fn hold(&self, key: &[u8], chunk: &Chunk) -> Result<(), Failed> {
        self.store.hold(key, chunk).await
    }

    async fn chunk(&self, key: &[u8], name: ChunkName) -> Result<Option<Chunk>, Failed> {
        let _before = self.chunks.fetch_add(1, Ordering::Relaxed);
        self.store.chunk(key, name).await
    }
}

async fn objects(catalog: &Catalog<Memory>, bucket: &BucketName) -> Vec<(ObjectKey, Entry)> {
    Contents::of(catalog).objects(bucket, None).await.unwrap()
}

/// The body of `entry`, as text that says it all.
async fn chunks(catalog: &Catalog<Memory>, bucket: &BucketName, entry: &Entry) -> String {
    let bodies = Contents::of(catalog).bodies(bucket, entry).await.unwrap();
    format!("{bodies:?}")
}

async fn round(keeper: &mut Keeper<Memory>, now: u64) -> Vec<(PlaceName, Result<Copied, Trouble>)> {
    let mut reports = keeper.round(at(now)).await.unwrap();
    assert_eq!(reports.len(), 1);
    reports.remove(0).places
}

/// A round that copies to both places.
async fn copied(keeper: &mut Keeper<Memory>, now: u64) -> [Copied; 2] {
    let places = round(keeper, now).await;
    let copied: Vec<_> = places
        .into_iter()
        .map(|(_, copied)| copied.unwrap())
        .collect();
    copied.try_into().unwrap()
}

//= docs/copies.md#copies-outside-the-cluster
//# One such place and a key file are enough to get everything back after the
//# cluster is gone.
#[tokio::test]
async fn a_bucket_comes_back_from_its_places_alone() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("empty", Vec::new(), 1).await;
    world.put("short", body(1, 100), 2).await;
    world.put("long", body(2, 2 * MIB + 5), 3).await;
    world.put("again", body(2, 2 * MIB + 5), 4).await;
    let least = usize::try_from(LEAST_PART).unwrap();
    let parts = [(1, body(3, least + 7)), (3, body(4, 9))];
    world.put_parts("parts", parts).await;

    let [here, there] = copied(&mut world.keeper(), 10).await;
    assert_eq!((here.objects, here.lacking), (5, 0));
    assert_eq!(
        here.bytes,
        u64::try_from(100 + 2 * (2 * MIB + 5) + least + 16).unwrap()
    );
    assert_eq!(here.through, Moment::of(at(10)));
    assert_eq!((there.objects, there.bytes), (here.objects, here.bytes));
    let noted = Copying::of(&world.catalog);
    let noted = noted.copied(&world.bucket, &"here".parse().unwrap()).await;
    assert_eq!(noted.unwrap(), Some(here));

    let kept = world.list(None).await;
    let [one, other] = &kept[..] else {
        panic!("a copy at each place: {kept:?}");
    };
    assert_eq!(one.copy, other.copy);
    let holds = one.holds.as_ref().unwrap();
    let of = Identity::Bucket {
        space: "app".to_owned(),
        bucket: world.bucket.clone(),
        created: Moment::of(at(0)),
    };
    assert_eq!((&holds.of, holds.through), (&of, Moment::of(at(10))));
    assert_eq!(of.to_string(), "photos of app");
    assert_eq!((holds.objects, holds.lacking.len()), (5, 0));

    let (catalog, brought) = world.bring(None).await;
    assert_eq!((brought.put, brought.there), (5, 0));
    assert_eq!((brought.differing, brought.lacking), (vec![], vec![]));
    world.assert_same(&catalog).await;
}

//= docs/copies.md#copy-the-whole-database
//# What the last copy already has is not sent again.
#[tokio::test]
async fn a_round_puts_what_changed_alone() {
    let world = World::copied_to(&["here", "there"]).await;
    let mut keeper = world.keeper();
    world.put("a", body(1, MIB), 1).await;
    world.put("b", body(2, 10), 1).await;
    drop(copied(&mut keeper, 10).await);
    let files = || {
        (
            world.files("here", "bundle").len(),
            world.files("here", "page").len(),
        )
    };
    assert_eq!(files(), (1, 1));

    let [same, _] = copied(&mut keeper, 20).await;
    assert_eq!(files(), (1, 1), "nothing changed");
    assert_eq!(same.through, Moment::of(at(20)), "but it was seen to hold");

    world
        .catalog
        .delete(&world.bucket, &key("a"))
        .await
        .unwrap();
    world.put("b", body(4, 10), 21).await;
    world.put("c", body(3, MIB), 21).await;
    // One that has read nothing yet does the same.
    let [changed, _] = copied(&mut world.keeper(), 30).await;
    assert_eq!((changed.objects, files()), (2, (2, 2)));
    world.assert_same(&world.bring(None).await.0).await;

    let _day = copied(&mut keeper, 30 + 24 * 60 * 60).await;
    assert_eq!(files(), (2, 3), "it says daily that nothing did");

    let (then, brought) = world.bring(Some(Moment::of(at(29)))).await;
    assert_eq!(brought.through, Moment::of(at(10)));
    let names: Vec<_> = objects(&then, &world.bucket).await;
    let names: Vec<_> = names.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    let none = world.bring_to(&then, Some(Moment::of(at(9)))).await;
    assert!(matches!(none, Err(Trouble::NoCopy)), "{none:?}");
    assert_eq!(world.list(Some(Moment::of(at(9)))).await.len(), 0);
}

//= docs/copies.md#copy-buckets
//# What one lost is filled in from the other.
#[tokio::test]
async fn a_place_that_lost_a_bundle_gets_it_from_another() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, MIB), 1).await;
    drop(copied(&mut world.keeper(), 10).await);
    let bundles = world.files("here", "bundle");
    fs::remove_file(&bundles[0]).unwrap();
    let (catalog, _) = world.bring(None).await;
    world.assert_same(&catalog).await;

    drop(copied(&mut world.keeper(), 20).await);
    assert_eq!(world.files("here", "bundle"), bundles);

    for place in ["here", "there"] {
        fs::remove_file(&world.files(place, "bundle")[0]).unwrap();
    }
    let (_, brought) = world.bring(None).await;
    assert_eq!((brought.put, brought.lacking), (0, vec![key("a")]));
    drop(copied(&mut world.keeper(), 30).await);
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test]
async fn a_new_place_gets_the_bundles_there_are() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, MIB), 1).await;
    assert_eq!(round(&mut world.keeper(), 10).await.len(), 1);
    let both = ["here", "there"].map(|place| place.parse().unwrap());
    let copying = Copying::of(&world.catalog);
    copying.keep(&world.bucket, &both.into()).await.unwrap();
    drop(copied(&mut world.keeper(), 20).await);
    let names = |place| -> Vec<_> {
        let files = world.files(place, "bundle").into_iter();
        files
            .map(|file| file.file_name().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names("here"), names("there"));
    fs::remove_dir_all(world.path("here")).unwrap();
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test]
async fn bundles_of_a_copy_cut_short_are_used() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, MIB), 1).await;
    drop(copied(&mut world.keeper(), 10).await);
    for place in ["here", "there"] {
        fs::remove_file(&world.files(place, "page")[0]).unwrap();
    }
    drop(copied(&mut world.keeper(), 20).await);
    assert_eq!(world.files("here", "bundle").len(), 1);
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test]
async fn an_object_whose_body_is_lost_holds_up_no_other() {
    let world = World::copied_to(&["here", "there"]).await;
    let lost = body(1, MIB);
    world.put("a", lost.clone(), 1).await;
    world.put("b", body(2, MIB), 1).await;
    world.store.lose(ChunkName::of(&lost));
    let [here, _] = copied(&mut world.keeper(), 10).await;
    assert_eq!((here.objects, here.lacking), (1, 1));
    let (_, brought) = world.bring(None).await;
    assert_eq!((brought.put, brought.lacking), (1, vec![key("a")]));
}

//= docs/copies.md#bring-a-bucket-back
//# Objects that exist are not overwritten; those that differ are listed. If it
//# stops half way, run it again.
#[tokio::test]
async fn bringing_back_again_ends_what_was_cut_short() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, 10), 1).await;
    world.put("b", body(2, MIB), 1).await;
    world.put("c", body(3, 10), 1).await;
    drop(copied(&mut world.keeper(), 10).await);
    let (catalog, _) = world.bring(None).await;
    catalog.delete(&world.bucket, &key("a")).await.unwrap();
    let upload = Upload::of(body(4, 10));
    let to = (&world.bucket, &key("b"));
    let put = catalog.put(to, upload, When::Always, at(11));
    let other = put.await.unwrap();
    let brought = world.bring_to(&catalog, None).await.unwrap();
    assert_eq!((brought.put, brought.there), (1, 1));
    assert_eq!(brought.differing, [key("b")]);
    let there = catalog.get(&world.bucket, &key("b")).await.unwrap();
    assert_eq!(there, other, "it stays");
}

#[tokio::test]
async fn a_place_that_fails_holds_up_no_other() {
    let world = World::copied_to(&["here", "there", "unheard-of"]).await;
    world.put("a", body(1, 10), 1).await;
    let _first = round(&mut world.keeper(), 10).await;
    let pages = world.files("here", "page");
    let mark = pages[0].parent().unwrap().with_file_name("mark");
    fs::create_dir_all(&mark).unwrap();
    fs::write(mark.join("00"), []).unwrap();
    world.put("b", body(2, 10), 11).await;
    let places = round(&mut world.keeper(), 20).await;
    assert_eq!(places.len(), 3);
    for (place, copied) in places {
        match place.to_string().as_str() {
            "here" => assert!(matches!(copied, Err(Trouble::Marked)), "{copied:?}"),
            "there" => assert_eq!(copied.unwrap().objects, 2),
            _ => assert!(matches!(copied, Err(Trouble::Unknown)), "{copied:?}"),
        }
    }
    assert_eq!(world.files("here", "page"), pages);

    let mark = fs::File::options()
        .write(true)
        .open(mark.join("00"))
        .unwrap();
    mark.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    let _again = round(&mut world.keeper(), 30).await;
    assert_eq!(
        world.files("here", "page").len(),
        2,
        "whoever put it is done"
    );
}

//= docs/copies.md#copy-to-filecoin
//# They are encrypted
#[tokio::test]
async fn copies_open_with_their_key_alone() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, 10), 1).await;
    let _copied = round(&mut world.keeper(), 10).await;
    let other = Copies::at(vec![world.place("here", &ring("02"))]);
    let kept = other.list(None).await.unwrap();
    let [kept] = &kept[..] else {
        panic!("it is there: {kept:?}");
    };
    let error = kept.holds.as_ref().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn an_empty_object_needs_no_bundle() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("empty", Vec::new(), 1).await;
    let [here, _] = copied(&mut world.keeper(), 10).await;
    assert_eq!((here.objects, here.bytes), (1, 0));
    assert_eq!(world.files("here", "bundle"), Vec::<PathBuf>::new());
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test]
async fn the_parts_of_an_object_are_read_once() {
    let mut reads = Vec::new();
    for name in ["whole", "parts"] {
        let world = World::copied_to(&["here", "there"]).await;
        if name == "whole" {
            world.put(name, body(1, 10), 1).await;
        } else {
            let least = usize::try_from(LEAST_PART).unwrap();
            let parts = [(1, body(1, least)), (2, body(2, 9))];
            world.put_parts(name, parts).await;
        }
        let (counting, mut keeper) = Counting::keeper(&world);
        let _first = keeper.round(at(10)).await.unwrap();
        let _before = counting.keys.swap(0, Ordering::Relaxed);
        let _second = keeper.round(at(20)).await.unwrap();
        reads.push(counting.keys.load(Ordering::Relaxed));
    }
    assert_eq!(reads[0], reads[1], "a round that finds nothing new");
}

#[tokio::test]
async fn a_damaged_bundle_is_as_good_as_gone() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, MIB), 1).await;
    drop(copied(&mut world.keeper(), 10).await);
    let damage = |place| {
        let bundle = world.files(place, "bundle").remove(0);
        let mut bytes = fs::read(&bundle).unwrap();
        bytes[MIB >> 1] ^= 1;
        fs::write(&bundle, bytes).unwrap();
    };
    damage("here");
    world.assert_same(&world.bring(None).await.0).await;
    damage("there");
    let (_, brought) = world.bring(None).await;
    assert_eq!((brought.put, brought.lacking), (0, vec![key("a")]));
}

#[tokio::test]
async fn a_bundle_that_cannot_be_read_may_be_whole() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, MIB), 1).await;
    drop(copied(&mut world.keeper(), 10).await);
    let hide = |place| {
        let bundle = world.files(place, "bundle").remove(0);
        fs::remove_file(&bundle).unwrap();
        fs::create_dir_all(&bundle).unwrap();
    };
    hide("here");
    world.assert_same(&world.bring(None).await.0).await;
    hide("there");
    let catalog = Catalog::new(Memory::default());
    let brought = world.bring_to(&catalog, None).await;
    assert!(brought.is_err(), "it is not said to be lost: {brought:?}");
}

#[tokio::test]
async fn a_damaged_page_leaves_the_one_before() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, 10), 1).await;
    let mut keeper = world.keeper();
    let _first = round(&mut keeper, 10).await;
    let first = world.files("here", "page");
    world.put("b", body(2, 10), 11).await;
    let _second = round(&mut keeper, 20).await;
    let mut pages = world.files("here", "page");
    pages.retain(|page| !first.contains(page));
    let [last] = &pages[..] else {
        panic!("a page more: {pages:?}");
    };
    fs::write(last, b"damaged").unwrap();
    let kept = world.list(None).await.remove(0);
    assert_eq!(kept.holds.unwrap().through, Moment::of(at(10)));

    fs::remove_file(last).unwrap();
    fs::create_dir_all(last).unwrap();
    let unread = world.list(None).await.remove(0);
    let kind = unread.holds.unwrap_err().kind();
    assert_ne!(kind, io::ErrorKind::InvalidData, "it may be whole");
}

#[tokio::test]
async fn a_keeper_goes_on_from_what_another_put() {
    let world = World::copied_to(&["here", "there"]).await;
    let [mut one, mut other] = [world.keeper(), world.keeper()];
    world.put("a", body(1, 10), 1).await;
    // Long enough for the page after it to say what changed alone.
    for name in 0..100 {
        world.put(&format!("long{name}"), Vec::new(), 1).await;
    }
    drop(copied(&mut one, 10).await);
    world.put("b", body(2, 10), 11).await;
    drop(copied(&mut other, 20).await);
    let pages = world.files("here", "page");
    let [here, _] = copied(&mut one, 30).await;
    assert_eq!(here.objects, 102);
    assert_eq!(world.files("here", "page"), pages, "the other put it all");
}

#[tokio::test]
async fn a_damaged_bundle_of_a_copy_cut_short_is_passed_over() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, MIB), 1).await;
    drop(copied(&mut world.keeper(), 10).await);
    for place in ["here", "there"] {
        fs::remove_file(&world.files(place, "page")[0]).unwrap();
        fs::write(&world.files(place, "bundle")[0], b"damaged").unwrap();
    }
    drop(copied(&mut world.keeper(), 20).await);
    assert_eq!(world.files("here", "bundle").len(), 2);
    world.assert_same(&world.bring(None).await.0).await;

    fs::remove_file(&world.files("here", "page")[0]).unwrap();
    for bundle in world.files("here", "bundle") {
        fs::remove_file(&bundle).unwrap();
        fs::create_dir_all(&bundle).unwrap();
    }
    world.put("b", body(2, MIB), 21).await;
    let places = round(&mut world.keeper(), 30).await;
    for (place, copied) in places {
        let is_here = place.to_string() == "here";
        assert_eq!(copied.is_err(), is_here, "{place}: {copied:?}");
    }
}

#[tokio::test]
async fn a_place_gets_no_bundle_whose_chunks_it_has() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, MIB), 1).await;
    let copying = Copying::of(&world.catalog);
    let mut now = 10;
    for places in [&["here"][..], &["there"], &["here", "there"]] {
        let places = places.iter().map(|place| place.parse().unwrap()).collect();
        copying.keep(&world.bucket, &places).await.unwrap();
        for (place, copied) in round(&mut world.keeper(), now).await {
            assert_eq!(copied.unwrap().objects, 1, "{place}");
        }
        now += 10;
    }
    let [here, there] = ["here", "there"].map(|place| world.files(place, "bundle"));
    assert_eq!((here.len(), there.len()), (1, 1));
}

#[tokio::test]
async fn a_bucket_that_no_place_takes_is_not_read() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, MIB), 1).await;
    fs::write(world.path("here"), b"no folder").unwrap();
    let (counting, mut keeper) = Counting::keeper(&world);
    let reports = keeper.round(at(10)).await.unwrap();
    assert!(reports[0].places[0].1.is_err(), "{reports:?}");
    assert_eq!(counting.chunks.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_page_under_another_name_is_none() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, 10), 1).await;
    let _copied = round(&mut world.keeper(), 10).await;
    let page = world.files("here", "page").remove(0);
    let name = page.file_name().unwrap().to_str().unwrap();
    let (_, file) = name.split_once('-').unwrap();
    let later = page.with_file_name(format!("{:016x}-{file}", Moment::of(at(11)).millis()));
    fs::rename(&page, later).unwrap();
    let error = world.list(None).await.remove(0).holds.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn an_object_is_that_of_its_entry_alone() {
    let world = World::copied_to(&[]).await;
    world.put("a", body(1, 10), 1).await;
    let entry = objects(&world.catalog, &world.bucket).await.remove(0).1;
    let object = Object::of(&entry, Laid::Whole(vec![]));
    assert!(object.is_of(&entry));
    let changes: [fn(&mut Object); 5] = [
        |it| it.size += 1,
        |it| it.etag = ETag::of(b"another"),
        |it| it.created = Moment::of(at(2)),
        |it| it.content_type.clear(),
        |it| it.metadata.clear(),
    ];
    for (at, change) in changes.iter().enumerate() {
        let mut other = object.clone();
        change(&mut other);
        assert!(!other.is_of(&entry), "{at}");
    }
}

/// Seconds in which every frame of a short copy is read back.
const PERIOD: u64 = 30 * 24 * 60 * 60;

/// What a round at `now` finds that places lost or damaged: where, what kind
/// of file, and what became of it.
async fn found(keeper: &mut Keeper<Memory>, now: u64) -> Vec<(String, String, Mended)> {
    let mut reports = keeper.round(at(now)).await.unwrap();
    let report = reports.remove(0);
    assert!(report.places.iter().all(|(_, copied)| copied.is_ok()));
    let found = report.found.into_iter().map(|finding| {
        let kind = finding.file.split('/').nth(2).unwrap().to_owned();
        (finding.place.to_string(), kind, finding.mended)
    });
    found.collect()
}

/// Changes a byte of `file`.
fn damage(file: &PathBuf) {
    let mut bytes = fs::read(file).unwrap();
    let middle = bytes.len() >> 1;
    bytes[middle] ^= 1;
    fs::write(file, bytes).unwrap();
}

//= docs/copies.md#copy-buckets
//# With every round the keeper reads some of each copy back and repairs what
//# is missing or damaged.
#[tokio::test]
async fn what_a_place_damaged_is_put_again() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, 3 * MIB), 1).await;
    let mut keeper = world.keeper();
    drop(copied(&mut keeper, 10).await);
    let bundle = world.files("here", "bundle").remove(0);
    let whole = fs::read(&bundle).unwrap();
    damage(&bundle);
    assert_eq!(found(&mut keeper, 10).await, [], "nothing is due");
    let again = ("here".to_owned(), "bundle".to_owned(), Mended::Again);
    assert_eq!(found(&mut keeper, 10 + PERIOD).await, [again]);
    assert_eq!(fs::read(&bundle).unwrap(), whole);
    assert_eq!(found(&mut keeper, 10 + 2 * PERIOD).await, []);
}

//= docs/copies.md#copy-buckets
//# With every round the keeper reads some of each copy back and repairs what
//# is missing or damaged.
#[tokio::test]
async fn what_all_places_damaged_is_copied_anew() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, MIB), 1).await;
    let mut keeper = world.keeper();
    drop(copied(&mut keeper, 10).await);
    for place in ["here", "there"] {
        damage(&world.files(place, "bundle")[0]);
    }
    let anew = |place: &str| (place.to_owned(), "bundle".to_owned(), Mended::Anew);
    let mut found = found(&mut keeper, 10 + PERIOD).await;
    found.sort_by(|(one, ..), (other, ..)| one.cmp(other));
    assert_eq!(found, [anew("here"), anew("there")]);
    assert_eq!(world.files("here", "bundle").len(), 2);
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test]
async fn a_page_follows_none_that_is_damaged_or_gone() {
    let losses: [fn(&PathBuf); 2] = [damage, |page| fs::remove_file(page).unwrap()];
    for (lose, now) in losses.into_iter().zip([20 + PERIOD, 30]) {
        let world = World::copied_to(&["here"]).await;
        let mut keeper = world.keeper();
        // Long enough for the page after it to say what changed alone.
        for name in 0..100 {
            world.put(&format!("a{name}"), body(1, 10), 1).await;
        }
        let _first = round(&mut keeper, 10).await;
        world.put("b", body(2, 10), 11).await;
        let _second = round(&mut keeper, 20).await;
        let first = world.files("here", "page").remove(0);
        lose(&first);
        world.put("c", body(3, 10), 21).await;
        let found = found(&mut keeper, now).await;
        let anew = ("here".to_owned(), "page".to_owned(), Mended::Anew);
        assert_eq!(found, Vec::from_iter((now > 30).then_some(anew)));
        world.assert_same(&world.bring(None).await.0).await;
    }
}

fn files(world: &World, place: &str) -> Files {
    world.place(place, &ring("01")).files().clone()
}

/// Carries the copy of `world` at `from` to `to`.
async fn carried(world: &World, from: &str, to: &str) -> Result<Carried, Trouble> {
    let copies = carry(files(world, from), files(world, to)).await;
    let mut copies = copies.unwrap();
    assert_eq!(copies.len(), 1);
    copies.remove(0).1
}

/// The names of the files that say something at `place`, and how many bytes
/// they have.
fn there(world: &World, place: &str) -> (Vec<String>, u64) {
    let files = ["bundle", "page"].map(|kind| world.files(place, kind));
    let files = files.concat();
    let bytes = files.iter().map(|file| fs::metadata(file).unwrap().len());
    let names = files.iter().map(|file| {
        let name = file.file_name().unwrap();
        name.to_str().unwrap().to_owned()
    });
    (names.collect(), bytes.sum())
}

async fn checked(world: &World, place: &str, donors: &[&str]) -> Checked {
    let donors = donors.iter().map(|donor| files(world, donor)).collect();
    check(files(world, place), donors).await.unwrap()
}

//= docs/copies.md#check-and-move-copies
//# Neither command opens the files, so neither needs the encryption key.
//= docs/copies.md#check-and-move-copies
//# Copy what b2 has to nas, earlier moments included.
#[tokio::test]
async fn a_copy_moves_to_another_place_with_all_its_moments() {
    let world = World::copied_to(&["here"]).await;
    let mut keeper = world.keeper();
    world.put("a", body(1, MIB), 1).await;
    let _first = round(&mut keeper, 10).await;
    let keys = Directory::new(world.path("here"));
    keys.put("recovery", "key", b"sealed").unwrap();
    let first = carried(&world, "here", "there").await.unwrap();
    let holds = there(&world, "there");
    assert_eq!(holds, there(&world, "here"));
    assert_eq!((first.put, first.there), (2, 0));
    assert_eq!((first.bytes, first.lacking), (holds.1, Vec::new()));
    let theirs = Directory::new(world.path("there"));
    assert_eq!(theirs.get("recovery", "key").unwrap().unwrap(), b"sealed");

    // What came since is carried alone.
    world.put("b", body(2, MIB), 11).await;
    let _second = round(&mut keeper, 20).await;
    let second = carried(&world, "here", "there").await.unwrap();
    assert_eq!((second.put, second.there), (2, 2));
    assert_eq!(there(&world, "there"), there(&world, "here"));

    // The keeper goes on there with what it finds.
    let both = ["here", "there"].map(|place| place.parse().unwrap());
    let copying = Copying::of(&world.catalog);
    copying.keep(&world.bucket, &both.into()).await.unwrap();
    let _both = copied(&mut world.keeper(), 30).await;
    let packed = world.files("there", "bundle").len();
    assert_eq!(packed, 3, "the two were packed anew together");
    fs::remove_dir_all(world.path("here")).unwrap();
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test]
async fn what_is_damaged_is_not_carried() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, MIB), 1).await;
    let _first = round(&mut world.keeper(), 10).await;
    let bundle = world.files("here", "bundle").remove(0);
    damage(&bundle);
    let fared = carried(&world, "here", "there").await.unwrap();
    let file = bundle.strip_prefix(world.path("here")).unwrap();
    assert_eq!(fared.lacking, [file.to_str().unwrap()]);
    assert_eq!(fared.put, 1);
    assert!(world.files("there", "bundle").is_empty());
}

//= docs/copies.md#remove-old-copies
//# The keeper leaves that place alone meanwhile.
#[tokio::test]
async fn nothing_is_put_where_files_are_being_removed() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, MIB), 1).await;
    let _both = copied(&mut world.keeper(), 10).await;
    let bundle = world.files("there", "bundle").remove(0);
    damage(&bundle);
    let mark = bundle.parent().unwrap().with_file_name("mark");
    fs::create_dir_all(&mark).unwrap();
    fs::write(mark.join("00"), []).unwrap();
    let refused = carried(&world, "here", "there").await;
    assert!(matches!(refused, Err(Trouble::Marked)), "{refused:?}");
    let mending = check(files(&world, "there"), vec![files(&world, "here")]).await;
    assert!(matches!(mending, Err(Trouble::Marked)), "{mending:?}");
    // Reading alone puts nothing.
    assert!(!checked(&world, "there", &[]).await.is_mended());
}

//= docs/copies.md#check-and-move-copies
//# Neither command opens the files, so neither needs the encryption key.
#[tokio::test]
async fn all_that_lies_at_a_place_is_read_back() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("a", body(1, 3 * MIB), 1).await;
    let _both = copied(&mut world.keeper(), 10).await;
    let (_, bytes) = there(&world, "here");
    let sound = checked(&world, "here", &["there"]).await;
    assert_eq!((sound.files, sound.bytes), (2, bytes));
    assert!(sound.is_mended() && sound.found.is_empty());

    let bundle = world.files("here", "bundle").remove(0);
    let whole = fs::read(&bundle).unwrap();
    damage(&bundle);
    let page = fs::metadata(world.files("here", "page").remove(0)).unwrap();
    let mended = |fared: &Checked| {
        assert_eq!((fared.files, fared.bytes), (2, page.len()));
        let [found] = &fared.found[..] else {
            panic!("one file: {fared:?}");
        };
        let file = bundle.strip_prefix(world.path("here")).unwrap();
        let shown = format!("here: {} was lost or damaged: it was ", file.display());
        assert!(found.to_string().starts_with(&shown), "{found}");
        assert_eq!(fared.is_mended(), found.mended != Mended::Not);
        found.mended
    };
    assert_eq!(mended(&checked(&world, "here", &[]).await), Mended::Not);
    // A place that has it damaged as well is no help, the next one is.
    let both = checked(&world, "here", &["here", "there"]).await;
    assert_eq!(mended(&both), Mended::Again);
    assert_eq!(fs::read(&bundle).unwrap(), whole);
    assert!(checked(&world, "here", &[]).await.found.is_empty());
}

/// Prunes the copy of `world` at `place` of what no moment since `since`
/// needs.
async fn pruned(world: &World, place: &str, since: u64) -> Result<Pruned, Trouble> {
    let place = world.place(place, &ring("01"));
    let mut copies = prune(place, at(since)).await.unwrap();
    assert_eq!(copies.len(), 1);
    copies.remove(0).1
}

/// How many bundles, pages and marks there are at `place`.
fn counted(world: &World, place: &str) -> [usize; 3] {
    ["bundle", "page", "mark"].map(|kind| world.files(place, kind).len())
}

//= docs/copies.md#remove-old-copies
//# Remove what no moment of the last 90 days needs.
#[tokio::test]
async fn short_bundles_are_packed_anew_and_the_old_ones_go() {
    let world = World::copied_to(&["here", "there"]).await;
    let mut keeper = world.keeper();
    // Long enough for the pages after it to say what changed alone.
    for name in 0..100 {
        world.put(&format!("long{name}"), Vec::new(), 1).await;
    }
    for (name, seed) in [("a", 1), ("b", 2), ("c", 3)] {
        let now = 10 * u64::from(seed);
        world.put(name, body(seed, MIB), now).await;
        drop(copied(&mut keeper, now + 1).await);
    }
    assert_eq!(counted(&world, "here")[0], 3);
    world
        .catalog
        .delete(&world.bucket, &key("a"))
        .await
        .unwrap();
    drop(copied(&mut keeper, 40).await);
    assert_eq!(counted(&world, "here")[0], 3, "pages follow one another");
    drop(copied(&mut keeper, 40 + PERIOD).await);
    assert_eq!(counted(&world, "here")[0], 4);
    drop(copied(&mut keeper, 50 + PERIOD).await);
    assert_eq!(counted(&world, "here")[0], 4, "it is packed now");

    tokio::time::pause();
    let before = there(&world, "here");
    let early = pruned(&world, "here", 41).await.unwrap();
    assert_eq!(early, Pruned::default(), "it shows what was held then");
    assert_eq!(there(&world, "here"), before);

    let went = pruned(&world, "here", 40 + PERIOD).await.unwrap();
    let after = there(&world, "here");
    assert_eq!(counted(&world, "here"), [1, 1, 0]);
    assert_eq!(went.files, u64::try_from(before.0.len() - 2).unwrap());
    assert_eq!(went.bytes, before.1 - after.1);
    fs::remove_dir_all(world.path("there")).unwrap();
    world.assert_same(&world.bring(None).await.0).await;
    // The keeper goes on from what is left.
    tokio::time::resume();
    drop(copied(&mut keeper, 60 + PERIOD).await);
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test]
async fn what_the_cluster_lost_stays_where_it_is() {
    let world = World::copied_to(&["here", "there"]).await;
    let mut keeper = world.keeper();
    let lost = body(1, MIB);
    world.put("a", lost.clone(), 1).await;
    drop(copied(&mut keeper, 10).await);
    world.put("b", body(2, MIB), 11).await;
    drop(copied(&mut keeper, 20).await);
    world.store.lose(ChunkName::of(&lost));
    let [here, _] = copied(&mut keeper, 20 + PERIOD).await;
    assert_eq!((here.objects, here.lacking), (2, 0));
    assert_eq!(counted(&world, "here")[0], 3);
    let (_, brought) = world.bring(None).await;
    assert_eq!((brought.put, brought.lacking), (2, vec![]));
}

//= docs/copies.md#remove-old-copies
//# The last copy always stays, however old
#[tokio::test(start_paused = true)]
async fn the_last_page_stays_however_old() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, MIB), 1).await;
    let _first = round(&mut world.keeper(), 10).await;
    let went = pruned(&world, "here", 10 + PERIOD).await.unwrap();
    assert_eq!(went, Pruned::default());
    world.assert_same(&world.bring(None).await.0).await;
}

#[tokio::test(start_paused = true)]
async fn nothing_goes_while_a_page_that_stays_cannot_be_read() {
    let world = World::copied_to(&["here"]).await;
    let mut keeper = world.keeper();
    world.put("a", body(1, MIB), 1).await;
    drop(round(&mut keeper, 10).await);
    world
        .catalog
        .delete(&world.bucket, &key("a"))
        .await
        .unwrap();
    drop(round(&mut keeper, 10 + PERIOD).await);
    let last = world.files("here", "page").pop().unwrap();
    damage(&last);
    let before = there(&world, "here");
    let refused = pruned(&world, "here", 20 + PERIOD).await;
    assert!(matches!(refused, Err(Trouble::Unread(_))), "{refused:?}");
    assert_eq!(there(&world, "here"), before);
    assert_eq!(counted(&world, "here")[2], 0);

    // One that cannot be read now may be whole.
    fs::remove_file(&last).unwrap();
    fs::create_dir_all(&last).unwrap();
    let failed = pruned(&world, "here", 20 + PERIOD).await;
    assert!(matches!(failed, Err(Trouble::Io(_))), "{failed:?}");
}

//= docs/copies.md#copy-buckets
//# `every` after a place has the keeper leave it alone until that many minutes
//# passed.
#[tokio::test]
async fn a_bucket_is_copied_no_more_often_than_a_place_is_to_have_it() {
    let world = World::copied_to(&["here", "there"]).await;
    let hour = Duration::from_secs(3_600);
    let hourly = files(&world, "here").every(hour);
    let places = vec![
        Place::new(hourly, ring("01")),
        world.place("there", &ring("01")),
    ];
    let catalog = Catalog::new(world.store.clone());
    let mut keeper = Keeper::new(catalog, "app".to_owned(), places);
    let mut through = Vec::new();
    for now in [10, 3_609, 3_610] {
        world.put(&format!("a{now}"), body(1, 10), now).await;
        for (place, fared) in round(&mut keeper, now).await {
            through.push((now, place.to_string(), fared.unwrap().through));
        }
    }
    through.sort();
    let each = |now, first, second| {
        let of = |place: &str, last| (now, place.to_owned(), Moment::of(at(last)));
        [of("here", first), of("there", second)]
    };
    let expected = [
        each(10, 10, 10),
        each(3_609, 10, 3_609),
        each(3_610, 3_610, 3_610),
    ];
    assert_eq!(through, expected.concat());
    assert_eq!(world.files("here", "page").len(), 2);

    // Another bucket of the same name has no copy yet.
    for now in [10, 3_609, 3_610] {
        let key = key(&format!("a{now}"));
        world.catalog.delete(&world.bucket, &key).await.unwrap();
    }
    world.catalog.remove(&world.bucket).await.unwrap();
    let anew = at(3_611);
    world.catalog.create(&world.bucket, anew).await.unwrap();
    let both = ["here", "there"].map(|place| place.parse().unwrap());
    let copying = Copying::of(&world.catalog);
    copying.keep(&world.bucket, &both.into()).await.unwrap();
    let [here, there] = copied(&mut keeper, 3_612).await;
    assert_eq!(
        (here.bucket, there.bucket),
        (Moment::of(anew), Moment::of(anew))
    );
}

#[tokio::test]
async fn a_keeper_tells_until_when_places_are_paid_for() {
    let world = World::copied_to(&["here"]).await;
    let paid = world.keeper().paid().await.into_iter();
    let paid: Vec<_> = paid
        .map(|(place, paid)| (place.to_string(), paid.unwrap()))
        .collect();
    assert_eq!(
        paid,
        ["here", "there"].map(|place| (place.to_owned(), at(77)))
    );
}

#[tokio::test]
async fn only_a_copy_of_an_archive_goes_in_one() {
    let world = World::copied_to(&["here"]).await;
    world.put("a", body(1, 10), 1).await;
    let _copied = round(&mut world.keeper(), 10).await;
    let copy = world.list(None).await.remove(0).copy;
    let copies = Copies::at(world.places());
    let to = Arc::new(Directory::new(world.path("archive")));
    let brought = copies.bring_archive((&copy, None), to).await;
    let error = brought.unwrap_err().to_string();
    assert_eq!(error, "it is a copy of photos of app, not of an archive");
    assert!(!world.path("archive").exists());
}
