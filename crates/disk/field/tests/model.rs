//! A field against the leaves it was written with, and against a tree that
//! holds them all.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec as _;
use oleaph_crypto::merkle::{Digest, Leaves, Plot, Tree};
use oleaph_field::{Bounds, Field, FieldError, FieldId, Fields, Naming};
use proptest::prelude::*;
use {crc32c as _, thiserror as _};

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

/// Keys often close to one another, with contents of every size.
fn leaves(most: usize) -> impl Strategy<Value = Model> {
    let key = prop_oneof![
        8 => proptest::collection::vec(0u8..4, 1..8),
        1 => (0u8..3).prop_map(|byte| vec![byte; 400]),
    ];
    let content = prop_oneof![
        8 => proptest::collection::vec(any::<u8>(), 0..40),
        1 => (510usize..515, any::<u8>()).prop_map(|(len, byte)| vec![byte; len]),
        1 => (0usize..6_000, any::<u8>()).prop_map(|(len, byte)| vec![byte; len]),
    ];
    proptest::collection::btree_map(key, content, 1..most)
}

/// A tree that holds `model` itself.
fn whole(model: &Model) -> Tree {
    let mut tree = Tree::new();
    for (key, content) in model {
        let _new = tree.insert(key, Digest::of(content));
    }
    tree
}

/// The tree over `plots` alone.
fn over(plots: &[Plot]) -> Tree {
    let mut tree = Tree::new();
    for plot in plots {
        assert!(tree.batch().plant(plot.clone()), "side by side");
    }
    tree
}

fn listed(model: &Model) -> Vec<(&[u8], &[u8])> {
    model
        .iter()
        .map(|(key, held)| (key.as_slice(), held.as_slice()))
        .collect()
}

proptest! {
    /// What a field holds is what was written, the tree over its plots is
    /// the tree over its leaves, and it opens as it was written.
    #[test]
    fn a_field_holds_what_was_written(model in leaves(300), other in leaves(10)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        let (_, written) = Field::write(&path, FieldId::new(7), &Bounds::ALL, &listed(&model), Naming::WHOLE).unwrap();
        let (field, plots) = Field::open(&path, FieldId::new(7), Naming::WHOLE).unwrap();
        prop_assert_eq!(&plots, &written);
        let mut tree = over(&plots);
        prop_assert_eq!(tree.root(), whole(&model).root());
        prop_assert_eq!(tree.len(), model.len());
        for key in model.keys().chain(other.keys()) {
            let held = field.get(key).unwrap();
            prop_assert_eq!(held.as_ref(), model.get(key));
        }
        for plot in &plots {
            let page = field.read(plot.place()).unwrap();
            for (key, held) in page.leaves() {
                let content = field.content(held).unwrap().into_owned();
                prop_assert_eq!(Some(&content), model.get(key));
            }
        }
        let everything = (Bound::Unbounded, Bound::Unbounded);
        let sealed = tree.seal();
        let witness = tree.witness_open(&sealed, everything, |plot| {
            Some(field.read(plot.place()).ok()?.digests(&[]))
        });
        prop_assert_eq!(witness, Some(whole(&model).witness(everything)));
    }

    /// A page says what its plot becomes with some of its keys written and
    /// some taken out.
    #[test]
    fn a_plot_becomes_what_its_leaves_do(
        model in leaves(200),
        changes in proptest::collection::vec((any::<prop::sample::Index>(), 0u8..4, any::<bool>()), 0..12),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (field, plots) =
            Field::write(&dir.path().join("f"), FieldId::new(0), &Bounds::ALL, &listed(&model), Naming::WHOLE).unwrap();
        let keys: Vec<&Vec<u8>> = model.keys().collect();
        for plot in plots {
            let page = field.read(plot.place()).unwrap();
            let mut now: BTreeMap<Vec<u8>, Digest> = page.digests(&[]).into_iter().collect();
            let mut changed = BTreeMap::new();
            for (at, byte, longer) in &changes {
                // A key held, or one just beside it.
                let mut key = (*at.get(&keys)).clone();
                if *longer {
                    key.push(*byte);
                }
                if !plot.stand().takes(&key) {
                    continue;
                }
                let digest = (*byte > 0).then(|| Digest::of(&[*byte]));
                let _old = match digest {
                    Some(digest) => now.insert(key.clone(), digest),
                    None => now.remove(&key),
                };
                let _same = changed.insert(key, digest);
            }
            let changed: Vec<(&[u8], Option<Digest>)> =
                changed.iter().map(|(key, digest)| (key.as_slice(), *digest)).collect();
            let mut tree = Tree::new();
            for (key, digest) in &now {
                let _new = tree.insert(key, *digest);
            }
            let becomes = page.becomes(&changed);
            prop_assert_eq!(becomes.map(|stand| stand.hash()), (!now.is_empty()).then(|| tree.root()));
            prop_assert_eq!(becomes.map_or(0, |stand| stand.leaves()), now.len());
            prop_assert_eq!(page.digests(&changed), now.into_iter().collect::<Leaves>());
        }
    }
}

/// `count` keys of 16 bytes spread over the key space, with 30 bytes each.
fn spread(count: u64) -> Model {
    let key = |at: u64| {
        at.wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .to_be_bytes()
            .repeat(2)
    };
    (0..count).map(|at| (key(at), vec![7; 30])).collect()
}

#[test]
fn a_page_is_a_few_kib() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    let model = spread(20_000);
    let (_, plots) = Field::write(
        &path,
        FieldId::new(0),
        &Bounds::ALL,
        &listed(&model),
        Naming::WHOLE,
    )
    .unwrap();
    let len = std::fs::metadata(&path).unwrap().len();
    let mean = len
        .checked_div(u64::try_from(plots.len()).unwrap())
        .unwrap();
    assert!((2_000..4_300).contains(&mean), "{mean} bytes a plot");
    assert!(len < 20_000 * 60, "{len} bytes in all");
}

#[test]
fn leaves_out_of_order_are_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    let unordered = Field::write(
        &path,
        FieldId::new(0),
        &Bounds::ALL,
        &[("b", ""), ("a", "")],
        Naming::WHOLE,
    );
    assert!(matches!(unordered, Err(FieldError::Order)), "{unordered:?}");
    let within = Bounds::new(b"b".to_vec(), Some(b"d".to_vec()));
    for keys in [["b", "b"], ["a", "c"], ["b", "d"]] {
        let leaves = keys.map(|key| (key, ""));
        let written = Field::write(&path, FieldId::new(0), &within, &leaves, Naming::WHOLE);
        assert!(matches!(written, Err(FieldError::Order)), "{keys:?}");
    }
    assert!(!path.exists(), "nothing written");
    let inside = [("b", ""), ("c", "")];
    let (_, plots) = Field::write(&path, FieldId::new(0), &within, &inside, Naming::WHOLE).unwrap();
    assert_eq!(plots.len(), 1, "those within them");
}

#[test]
fn a_field_without_leaves_has_no_plot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    let none: [(&str, &str); 0] = [];
    let (field, plots) =
        Field::write(&path, FieldId::new(3), &Bounds::ALL, &none, Naming::WHOLE).unwrap();
    assert_eq!(field.id(), FieldId::new(3));
    assert_eq!(field.id().to_string(), "f3");
    assert_eq!(plots, []);
    let again = Field::write(&path, FieldId::new(3), &Bounds::ALL, &none, Naming::WHOLE);
    assert!(
        matches!(again, Err(FieldError::Io(_))),
        "it is there: {again:?}"
    );
}

/// Reads everything of the field at `path`.
fn read_all(path: &Path) -> Result<(), FieldError> {
    let (field, plots) = Field::open(path, FieldId::new(0), Naming::WHOLE)?;
    for plot in plots {
        let page = field.read(plot.place())?;
        page.leaves()
            .try_for_each(|(_, held)| field.content(held).map(drop))?;
    }
    Ok(())
}

/// Whatever byte is damaged, the field says so rather than give what was
/// not written.
#[test]
fn damage_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    let long = vec![9; 600];
    let model = Model::from([(vec![1], vec![2]), (vec![3], long)]);
    let (_, plots) = Field::write(
        &path,
        FieldId::new(0),
        &Bounds::ALL,
        &listed(&model),
        Naming::WHOLE,
    )
    .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    for at in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[at] ^= 1;
        std::fs::write(&path, &damaged).unwrap();
        assert!(read_all(&path).is_err(), "byte {at}");
    }
    std::fs::write(&path, &bytes).unwrap();
    let (field, _) = Field::open(&path, FieldId::new(0), Naming::WHOLE).unwrap();
    let after = plots.last().unwrap().place() + 1;
    assert!(
        matches!(field.read(after), Err(FieldError::Missing { .. })),
        "past the last"
    );
    let elsewhere = field.read(1 << 32);
    assert!(
        matches!(elsewhere, Err(FieldError::Missing { .. })),
        "another field's"
    );
}

/// The digest of a content but for its first byte, a zero.
fn after_a_zero(content: &[u8]) -> Option<Digest> {
    content.strip_prefix(&[0]).map(Digest::of)
}

#[test]
fn the_tree_names_contents_as_the_field_does() {
    let dir = tempfile::tempdir().unwrap();
    let naming = Naming::new(after_a_zero);
    // One within its page and one apart.
    let rest: Model = [("a", 9), ("b", 5_000)]
        .map(|(key, len)| (key.into(), vec![7; len]))
        .into();
    let held = |(key, named): (&Vec<u8>, &Vec<u8>)| (key.clone(), [&[0], &named[..]].concat());
    let model: Model = rest.iter().map(held).collect();
    let write = |name: &str, all: &Model| {
        let path = dir.path().join(name);
        Field::write(&path, FieldId::new(1), &Bounds::ALL, &listed(all), naming)
    };
    let (field, plots) = write("f", &model).unwrap();
    assert_eq!(over(&plots).root(), whole(&rest).root());
    for (key, content) in &model {
        assert_eq!(field.get(key).unwrap().as_ref(), Some(content));
    }
    let digests = field.read(plots[0].place()).unwrap().digests(&[]);
    let named = rest.iter();
    let named: Vec<_> = named
        .map(|(key, content)| (key.clone(), Digest::of(content)))
        .collect();
    assert_eq!(digests, named);
    // Named another way, what lies apart is not what its page says.
    let (other, _) = Field::open(&dir.path().join("f"), FieldId::new(1), Naming::WHOLE).unwrap();
    assert!(other.get(b"b").is_err());
    let _numbered = write("00000001.field", &model).unwrap();
    let one = [FieldId::new(1)];
    let fields = Fields::open(dir.path(), Bounds::ALL, &one, naming).unwrap();
    assert_eq!(fields.get(b"b").unwrap().as_ref(), model.get(&b"b"[..]));
    let beside = fields.beside(&one, Naming::WHOLE).unwrap();
    assert!(beside.get(b"b").is_err());
    let refused = write("g", &rest).map(drop);
    assert!(matches!(refused, Err(FieldError::Unnamed)), "{refused:?}");
}
