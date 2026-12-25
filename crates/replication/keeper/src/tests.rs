//! Buckets in memory, copied to directories and brought back.

use std::fs;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_client::ChunkName;
use oleaph_objects::{
    BucketName, Catalog, Copied, Copying, Entry, LEAST_PART, Memory, Moment, ObjectKey, PlaceName,
    Upload, Uploads, When,
};
use oleaph_seal::Keyring;
use oleaph_vault::{Directory, Vault as _};
use tempfile::TempDir;

use crate::{Brought, Copies, Keeper, Kept, Place, Trouble};

const MIB: usize = 1 << 20;

/// A cluster's buckets, and the places they are copied to.
struct World {
    root: TempDir,
    store: Memory,
    catalog: Catalog<Memory>,
    bucket: BucketName,
}

fn at(seconds: u64) -> SystemTime {
    let since = Duration::from_secs(1_800_000_000).saturating_add(Duration::from_secs(seconds));
    SystemTime::UNIX_EPOCH.checked_add(since).unwrap()
}

fn ring(digits: &str) -> Arc<Keyring> {
    Arc::new(digits.repeat(32).parse().unwrap())
}

fn key(key: &str) -> ObjectKey {
    key.parse().unwrap()
}

/// `len` bytes that no other seed has.
fn body(seed: u8, len: usize) -> Vec<u8> {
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
        let vault = Arc::new(Directory::new(self.path(name)));
        Place::new(name.parse().unwrap(), vault, Arc::clone(ring))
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

    /// The files of the copy at `place` of `kind`.
    fn files(&self, place: &str, kind: &str) -> Vec<PathBuf> {
        let copies = Directory::new(self.path(place)).names("bucket").unwrap();
        let [copy] = &copies[..] else {
            panic!("one copy: {copies:?}");
        };
        let folder = self.path(place).join("bucket").join(copy).join(kind);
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

async fn objects(catalog: &Catalog<Memory>, bucket: &BucketName) -> Vec<(ObjectKey, Entry)> {
    Copying::of(catalog).objects(bucket, None).await.unwrap()
}

/// The body of `entry`, as text that says it all.
async fn chunks(catalog: &Catalog<Memory>, bucket: &BucketName, entry: &Entry) -> String {
    let bodies = Copying::of(catalog).bodies(bucket, entry).await.unwrap();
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

#[tokio::test]
async fn a_bucket_comes_back_from_its_places_alone() {
    let world = World::copied_to(&["here", "there"]).await;
    world.put("empty", Vec::new(), 1).await;
    world.put("short", body(1, 100), 2).await;
    world.put("long", body(2, 2 * MIB + 5), 3).await;
    world.put("again", body(2, 2 * MIB + 5), 4).await;
    let (to, uploads) = (key("parts"), Uploads::of(&world.catalog));
    let begun = Upload::of(Vec::new()).typed("video/av1");
    let id = uploads.begin((&world.bucket, &to), begun, at(5));
    let id = (&world.bucket, &to, id.await.unwrap());
    let mut listed = Vec::new();
    let least = usize::try_from(LEAST_PART).unwrap();
    for (number, part) in [(1, body(3, least + 7)), (3, body(4, 9))] {
        let number = NonZeroU16::new(number).unwrap();
        let mut filling = uploads.part(id, number).await.unwrap();
        world.catalog.fill(&mut filling, &part).await.unwrap();
        let tag = uploads.finish_part(filling, (id.2, number), at(5));
        listed.push((number, tag.await.unwrap()));
    }
    let done = uploads.complete(id, &listed, When::Always, at(6));
    let _entry = done.await.unwrap();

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
    assert_eq!(
        (holds.namespace.as_str(), &holds.bucket),
        ("app", &world.bucket)
    );
    assert_eq!(
        (holds.created, holds.through),
        (Moment::of(at(0)), Moment::of(at(10)))
    );
    assert_eq!((holds.objects, holds.lacking.len()), (5, 0));

    let (catalog, brought) = world.bring(None).await;
    assert_eq!((brought.put, brought.there), (5, 0));
    assert_eq!((brought.differing, brought.lacking), (vec![], vec![]));
    world.assert_same(&catalog).await;
}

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
    for (place, copied) in round(&mut world.keeper(), 20).await {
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
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}
