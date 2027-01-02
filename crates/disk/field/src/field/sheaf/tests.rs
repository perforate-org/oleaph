//! What a directory of fields holds of long contents as they change.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Bound, Range};
use std::path::Path;

use oleaph_crypto::merkle::Digest;

use super::Content;
use crate::{Bounds, Field, FieldError, FieldId, Fields, Naming};

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

/// The length of a content, if it is even.
fn length_of_even(content: &[u8]) -> Option<u64> {
    let len = u64::try_from(content.len()).ok()?;
    (len % 2 == 0).then_some(len)
}

/// The keys of `model` that hold a content of even length, with it.
fn dated(model: &Model) -> Vec<(Vec<u8>, u64)> {
    let dated = model.iter();
    dated
        .filter_map(|(key, held)| Some((key.clone(), length_of_even(held)?)))
        .collect()
}

/// Reads everything of the field at `path`.
fn read_all(path: &Path) -> Result<(), FieldError> {
    let (field, _, plots) = Field::open(path, FieldId::new(0), Naming::WHOLE)?;
    for plot in plots {
        let page = field.read(plot.place())?;
        page.leaves()
            .try_for_each(|(_, held)| field.content(held).map(drop))?;
    }
    Ok(())
}

/// The files in `dir` whose names end with `suffix`, and how many bytes they
/// take.
fn files(dir: &Path, suffix: &str) -> (usize, u64) {
    let entries = std::fs::read_dir(dir).unwrap().map(Result::unwrap);
    let all = entries.filter(|entry| entry.file_name().to_str().unwrap().ends_with(suffix));
    let sizes: Vec<u64> = all.map(|entry| entry.metadata().unwrap().len()).collect();
    (sizes.len(), sizes.iter().sum())
}

/// `len` bytes that do not pack, others for each `seed`.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let chunks =
        (0u64..).flat_map(|at| *Digest::of(&[seed, at].map(u64::to_le_bytes).concat()).as_bytes());
    chunks.take(len).collect()
}

/// Has `changes` in `fields`, and the files of those before gone.
fn take(fields: &mut Fields, which: Range<usize>, changes: Vec<(Vec<u8>, Option<Vec<u8>>)>) {
    let mut gone: BTreeSet<FieldId> = fields.ids().collect();
    let merged = fields.merging(which).write(changes).unwrap();
    fields.install(&merged).unwrap();
    for id in fields.ids() {
        let _stays = gone.remove(&id);
    }
    fields
        .remove(&gone.into_iter().collect::<Vec<_>>())
        .unwrap();
}

/// Asserts that `fields` hold what `model` does.
fn whole(fields: &Fields, model: &Model) {
    let held = fields.leaves(Bound::Unbounded);
    let held = held.collect::<Result<Model, _>>();
    assert!(held.unwrap() == *model, "what was written");
    assert_eq!(fields.dated().unwrap(), dated(model));
}

/// A long content that stays is not written again with its field, and what is
/// left of those that do not stay is little.
#[test]
fn a_long_content_is_written_once_while_it_stays() {
    const LEN: usize = 2_000;
    let dir = tempfile::tempdir().unwrap();
    let naming = Naming::WHOLE.dated(length_of_even);
    let mut fields = Fields::open(dir.path(), Bounds::ALL, &[], naming).unwrap();
    let nth = |at: u64| at.to_be_bytes().to_vec();
    let mut model: Model = (0..200).map(|at| (nth(at), noise(at, LEN))).collect();
    let all = model.clone().into_iter();
    take(
        &mut fields,
        0..0,
        all.map(|(key, held)| (key, Some(held))).collect(),
    );
    let (_, full) = files(dir.path(), ".sheaf");
    let mut written = 0;
    for turn in 0..100_u64 {
        let some = (0..4).map(|at| nth((turn * 37 + at * 53) % 200));
        let mut new = Model::new();
        for key in some {
            let held = noise(1_000 + turn, LEN);
            let _old = model.insert(key.clone(), held.clone());
            let _new = new.insert(key, held);
        }
        let new = new.into_iter().map(|(key, held)| (key, Some(held)));
        take(&mut fields, 0..1, new.collect());
        whole(&fields, &model);
        let (sheaves, bytes) = files(dir.path(), ".sheaf");
        assert!(sheaves <= 8, "{sheaves} sheaves");
        assert!(bytes * 2 < full * 5, "{bytes} bytes of {full}");
        let last = fields.ids().next().unwrap();
        let laid = dir.path().join(format!("{:08x}.sheaf", last.get()));
        written += std::fs::metadata(laid).map_or(0, |laid| laid.len());
    }
    let new = full * 2;
    assert!(written < new * 4, "{written} bytes for {new} that changed");
    let names: Vec<_> = fields.names().collect();
    let again = Fields::open(dir.path(), Bounds::ALL, &names, naming).unwrap();
    whole(&again, &model);
    again.sweep(&[]).unwrap();
    whole(
        &Fields::open(dir.path(), Bounds::ALL, &names, naming).unwrap(),
        &model,
    );
    // Without any, no file is left.
    let none = again.beside(&[], naming).unwrap();
    none.sweep(&[]).unwrap();
    assert_eq!(files(dir.path(), ""), (0, 0));
    whole(&again, &model);
}

/// Fields that were cut off and moved have all the sheaves that they need in
/// their own directory, and leave those of the others there.
#[test]
fn sheaves_go_along_with_the_fields_that_need_them() {
    let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut fields = Fields::open(here.path(), Bounds::ALL, &[], Naming::WHOLE).unwrap();
    let mut model: Model = (0..100)
        .map(|at| (vec![at], noise(at.into(), 900)))
        .collect();
    let all = model.clone().into_iter();
    take(
        &mut fields,
        0..0,
        all.map(|(key, held)| (key, Some(held))).collect(),
    );
    take(&mut fields, 0..1, vec![(vec![200], Some(noise(200, 900)))]);
    let _new = model.insert(vec![200], noise(200, 900));
    let (right, freed) = fields.split_off(&[50]).unwrap();
    for (key, held) in freed {
        assert_eq!(model.remove(&key), Some(held));
    }
    let moved = right.moved(there.path()).unwrap();
    assert_eq!(files(there.path(), ".sheaf").0, 2);
    drop((fields, right, here));
    let names: Vec<_> = moved.names().collect();
    let again = Fields::open(there.path(), Bounds::ALL, &names, Naming::WHOLE).unwrap();
    let held = again.leaves(Bound::Unbounded).collect::<Result<Model, _>>();
    assert!(
        held.unwrap() == model.split_off(&vec![50]),
        "those from there on"
    );
}

/// Whatever byte of a sheaf is damaged, the field says so.
#[test]
fn damage_of_a_sheaf_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    let leaves = [("a", noise(1, 600)), ("b", vec![7; 600])];
    let id = FieldId::new(0);
    let _written = Field::write(&path, id, &Bounds::ALL, &leaves, Naming::WHOLE).unwrap();
    let sheaf = dir.path().join("00000000.sheaf");
    let bytes = std::fs::read(&sheaf).unwrap();
    for at in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[at] ^= 1;
        std::fs::write(&sheaf, &damaged).unwrap();
        let lost = read_all(&path).unwrap_err();
        assert!(lost.is_loss(), "byte {at}: {lost}");
    }
    std::fs::write(&sheaf, &bytes[1..]).unwrap();
    assert!(read_all(&path).unwrap_err().is_loss(), "a byte less");
    std::fs::remove_file(&sheaf).unwrap();
    assert!(read_all(&path).unwrap_err().is_loss(), "none");
}

/// A field that does not read, as one that was not written to its end, keeps
/// every sheaf where it is until it is gone itself.
#[test]
fn no_sheaf_goes_while_one_may_need_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut fields = Fields::open(dir.path(), Bounds::ALL, &[], Naming::WHOLE).unwrap();
    take(&mut fields, 0..0, vec![(vec![1], Some(noise(1, 900)))]);
    let other = dir.path().join("00000009.field");
    std::fs::write(&other, "half").unwrap();
    let names: Vec<_> = fields.names().collect();
    let again = Fields::open(dir.path(), Bounds::ALL, &names, Naming::WHOLE).unwrap();
    again.remove(&again.ids().collect::<Vec<_>>()).unwrap();
    assert_eq!(
        files(dir.path(), ".sheaf").0,
        1,
        "it may have contents there"
    );
    again.sweep(&[]).unwrap();
    assert_eq!(files(dir.path(), ""), (0, 0));
}

/// A sheaf whose field was not written after it goes as the directory is swept.
#[test]
fn a_sheaf_that_no_field_came_after_is_swept() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("00000003.sheaf"), "laid").unwrap();
    let mut fields = Fields::open(dir.path(), Bounds::ALL, &[], Naming::WHOLE).unwrap();
    take(&mut fields, 0..0, vec![(vec![1], Some(noise(1, 900)))]);
    assert_eq!(files(dir.path(), ".sheaf").0, 2);
    fields.sweep(&[]).unwrap();
    assert_eq!(files(dir.path(), ".sheaf").0, 1);
    assert_eq!(fields.get(&[1]).unwrap(), Some(noise(1, 900)));
}

/// What a field takes is what its pages do, and a long content counts for
/// little in it, whether it lies somewhere already or not.
#[test]
fn a_long_content_weighs_less_than_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut fields = Fields::open(dir.path(), Bounds::ALL, &[], Naming::WHOLE).unwrap();
    let (short, long) = (noise(1, 100), noise(2, 4_000));
    let held = [&short, &long].map(|held| Some(held.clone()));
    take(
        &mut fields,
        0..0,
        [vec![1], vec![2]].into_iter().zip(held).collect(),
    );

    let id = fields.ids().next().unwrap();
    let path = dir.path().join(format!("{:08x}.field", id.get()));
    let pages = fields.size(0);
    assert!(pages > 100, "{pages} bytes");
    assert!(pages <= std::fs::metadata(&path).unwrap().len());

    let (field, ..) = Field::open(&path, id, Naming::WHOLE).unwrap();
    let laid = field.contents(0).unwrap();
    let weights: Vec<usize> = laid.iter().map(|(_, content)| content.weight()).collect();
    assert_eq!(weights, [100, 1_048]);
    assert_eq!(Content::Here(long.into()).weight(), 1_048);
}
