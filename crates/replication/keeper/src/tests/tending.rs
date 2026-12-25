//! Copies carried between places, and read back.

use std::fs;

use oleaph_objects::Copying;
use oleaph_vault::{Directory, Vault as _};

use super::{MIB, World, body, copied, damage, ring, round};
use crate::{Carried, Checked, Files, Mended, Trouble, carry, check};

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
    assert_eq!(world.files("there", "bundle").len(), 2);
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
        let shown = format!("here: {} was lost or damaged: ", file.display());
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
