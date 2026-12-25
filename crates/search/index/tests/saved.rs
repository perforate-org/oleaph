//! An index saved in a directory and opened again.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_index::{Embedded, Encoder, Index, IndexError};
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_storage::Version;
use proptest::prelude::*;

/// The tiny random models `oleaph-infer`'s tests use, with and without a
/// late-interaction head.
const TINY: &[u8] = include_bytes!("../../infer/tests/tiny.glevemb1");
const PLAIN: &[u8] = include_bytes!("../../infer/tests/plain.glevemb1");

fn embedded(image: &[u8]) -> Result<Encoder, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("model.glevemb1");
    fs::write(&path, image)?;
    Ok(Encoder::Embedded(Arc::new(Embedder::open(
        &ModelFile::new(path, Digest::of(image)),
    )?)))
}

type Documents = BTreeMap<Vec<u8>, Vec<u8>>;

/// The documents `numbers`, each with a word of its own.
fn documents(numbers: std::ops::Range<u32>) -> Documents {
    numbers
        .map(|n| {
            let text = format!("the ship w{n} opened the harbour");
            (format!("doc{n}").into_bytes(), text.into_bytes())
        })
        .collect()
}

/// What `query` finds: each document's key, its text and its score.
fn found(index: &Index, query: &str) -> Result<Vec<(Vec<u8>, String, u32)>, IndexError> {
    let hits = index.search(query, 100)?;
    Ok(hits
        .iter()
        .map(|hit| (hit.key().to_vec(), hit.text().to_owned(), hit.score()))
        .collect())
}

/// The files of parts in `dir`.
fn parts(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut parts = fs::read_dir(dir)?
        .map(|entry| Ok(entry?.path()))
        .collect::<io::Result<Vec<PathBuf>>>()?;
    parts.retain(|path| path.extension().is_some_and(|kind| kind == "part"));
    parts.sort();
    Ok(parts)
}

#[test]
fn an_index_opens_as_it_was_saved() {
    let dir = tempfile::tempdir().unwrap();
    for (name, encoder) in [
        ("words", Encoder::Lexical),
        ("late", embedded(TINY).unwrap()),
        ("plain", embedded(PLAIN).unwrap()),
    ] {
        let dir = dir.path().join(name);
        let index = Index::open(encoder.clone(), &dir).unwrap();
        assert!(index.is_empty(), "nothing was saved in {name}");
        index.settle(Version::new(7), documents(0..20)).unwrap();
        while index.embed().unwrap() == Embedded::Some {}
        index.save().unwrap();
        assert_ne!(index.embed().unwrap(), Embedded::Some, "all of {name}");
        let kept: Documents = documents(3..20);
        index.settle(Version::new(8), kept).unwrap();
        let before = found(&index, "ship w5").unwrap();
        assert!(!before.is_empty(), "{name} finds it");
        assert_eq!(Index::saved_at(&dir), Some(Version::new(7)), "until saved");
        index.save().unwrap();
        assert_eq!(Index::saved_at(&dir), Some(Version::new(8)));
        assert_eq!(
            found(&index, "ship w5").unwrap(),
            before,
            "from {name}'s files"
        );
        drop(index);

        let opened = Index::open(encoder, &dir).unwrap();
        assert_eq!(opened.watermark(), Version::new(8), "{name}");
        assert_eq!(opened.len(), 17, "{name}, less what was deleted");
        assert_eq!(found(&opened, "ship w5").unwrap(), before, "{name}");
        assert!(
            found(&opened, "w2")
                .unwrap()
                .iter()
                .all(|(key, _, _)| key != b"doc2"),
            "{name} forgot it"
        );
    }
}

#[test]
fn an_index_another_model_made_is_not_opened() {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::open(embedded(TINY).unwrap(), dir.path()).unwrap();
    index.settle(Version::new(1), documents(0..3)).unwrap();
    index.save().unwrap();
    drop(index);
    assert_eq!(parts(dir.path()).unwrap().len(), 1);
    let other = Index::open(embedded(PLAIN).unwrap(), dir.path()).unwrap();
    assert!(other.is_empty(), "its vectors are of another model");
    assert!(
        parts(dir.path()).unwrap().is_empty(),
        "and its files are gone"
    );
}

#[test]
fn a_damaged_file_costs_only_what_it_held() {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::open(Encoder::Lexical, dir.path()).unwrap();
    for (at, last) in [(1, 10), (2, 14)] {
        index.settle(Version::new(at), documents(0..last)).unwrap();
        index.save().unwrap();
    }
    drop(index);
    let [_, small] = parts(dir.path()).unwrap().try_into().unwrap();
    let mut bytes = fs::read(&small).unwrap();
    bytes[10] ^= 1;
    fs::write(&small, bytes).unwrap();
    let opened = Index::open(Encoder::Lexical, dir.path()).unwrap();
    assert_eq!(opened.len(), 10, "less the four of the damaged part");
    assert!(!small.exists(), "which is of no more use");
    opened.settle(Version::new(3), documents(0..14)).unwrap();
    opened.save().unwrap();
    assert_eq!(found(&opened, "w12").unwrap().len(), 1, "all is back");
    drop(opened);
    let again = Index::open(Encoder::Lexical, dir.path()).unwrap();
    assert_eq!(again.len(), 14);
    drop(again);

    fs::write(dir.path().join("index"), b"not an index").unwrap();
    let lost = Index::open(Encoder::Lexical, dir.path()).unwrap();
    assert!(lost.is_empty(), "no list says which files hold what");
}

#[test]
fn what_a_crash_left_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::open(Encoder::Lexical, dir.path()).unwrap();
    index.settle(Version::new(1), documents(0..3)).unwrap();
    index.save().unwrap();
    drop(index);
    let [part] = parts(dir.path()).unwrap().try_into().unwrap();
    for left in ["9.part", "draftXYZ"] {
        fs::write(dir.path().join(left), b"half").unwrap();
    }
    fs::write(dir.path().join("note.txt"), b"not ours").unwrap();
    let opened = Index::open(Encoder::Lexical, dir.path()).unwrap();
    assert_eq!(opened.len(), 3);
    assert_eq!(parts(dir.path()).unwrap(), [part]);
    assert!(!dir.path().join("draftXYZ").exists(), "half written");
    assert!(dir.path().join("note.txt").exists(), "left alone");
}

#[test]
fn merged_files_are_replaced_by_one() {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::open(Encoder::Lexical, dir.path()).unwrap();
    for at in 1..=8 {
        let at = u32::try_from(at).unwrap();
        index
            .settle(Version::new(at.into()), documents(0..at))
            .unwrap();
        index.save().unwrap();
    }
    assert_eq!(parts(dir.path()).unwrap().len(), 8, "one a save");
    index.tidy().unwrap();
    assert_eq!(
        parts(dir.path()).unwrap().len(),
        9,
        "the merged one is in a file"
    );
    index.save().unwrap();
    assert_eq!(
        parts(dir.path()).unwrap().len(),
        1,
        "the others are not needed now"
    );
    drop(index);
    let opened = Index::open(Encoder::Lexical, dir.path()).unwrap();
    assert_eq!(opened.len(), 8);
    assert_eq!(found(&opened, "w3").unwrap().len(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Whatever was saved and however long ago, an index opened and settled
    /// holds what it is told, as one never saved does.
    #[test]
    fn an_opened_index_settles(steps in prop::collection::vec((0..8_u32, 4..16_u32, 0..4_u8), 1..20)) {
        let dir = tempfile::tempdir().unwrap();
        let mut index = Index::open(Encoder::Lexical, dir.path()).unwrap();
        for (at, (from, to, step)) in (1..).zip(steps) {
            let wanted = documents(from..to);
            index.settle(Version::new(at), wanted.clone()).unwrap();
            match step {
                0 => index.tidy().unwrap(),
                1 => index.save().unwrap(),
                2 => {
                    drop(index);
                    index = Index::open(Encoder::Lexical, dir.path()).unwrap();
                    index.settle(Version::new(at), wanted.clone()).unwrap();
                }
                _ => {}
            }
            let mut keys: Vec<Vec<u8>> = found(&index, "ship").unwrap().into_iter().map(|(key, _, _)| key).collect();
            keys.sort();
            prop_assert_eq!(keys, wanted.into_keys().collect::<Vec<_>>());
        }
    }
}

#[test]
fn a_removed_index_leaves_its_directory_to_another() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().join("index");
    let old = Index::open(Encoder::Lexical, &dir).unwrap();
    old.settle(Version::new(1), documents(0..3)).unwrap();
    old.save().unwrap();
    old.remove().unwrap();
    assert!(!dir.exists(), "nothing is left");
    old.remove().unwrap();
    let new = Index::open(Encoder::Lexical, &dir).unwrap();
    assert!(new.is_empty());
    old.settle(Version::new(2), documents(0..1)).unwrap();
    old.tidy().unwrap();
    old.save().unwrap();
    assert!(
        parts(&dir).unwrap().is_empty(),
        "the old one writes no more"
    );
    assert_eq!(
        found(&old, "w0").unwrap().len(),
        1,
        "though it still answers"
    );
}
