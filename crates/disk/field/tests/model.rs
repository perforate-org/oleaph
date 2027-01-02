//! A field against the leaves it was written with, and against a tree that
//! holds them all.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec as _;
use oleaph_crypto::merkle::{Digest, Plot, Tree};
use oleaph_field::{
    Bounds, Dated, Field, FieldError, FieldId, Fields, Naming, Written, plant, tend,
};
use proptest::prelude::*;
use {crc32c as _, parking_lot as _, thiserror as _};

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

/// The length of a content, if it is even.
fn length_of_even(content: &[u8]) -> Option<u64> {
    let len = u64::try_from(content.len()).ok()?;
    (len % 2 == 0).then_some(len)
}

/// The keys of `model` that hold a content of even length, with it.
fn dated(model: &Model) -> Vec<Dated> {
    let dated =
        |(key, content): (&Vec<u8>, &Vec<u8>)| Some((key.clone(), length_of_even(content)?));
    model.iter().filter_map(dated).collect()
}

proptest! {
    /// What a field holds is what was written, the tree over its plots is
    /// the tree over its leaves, and it opens as it was written.
    #[test]
    fn a_field_holds_what_was_written(model in leaves(300), other in leaves(10)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        let (_, written) = Field::write(&path, FieldId::new(7), &Bounds::ALL, &listed(&model), Naming::WHOLE).unwrap();
        let (field, _, plots) = Field::open(&path, FieldId::new(7), Naming::WHOLE).unwrap();
        prop_assert_eq!(&plots, &written);
        let mut tree = over(&plots);
        prop_assert_eq!(tree.root(), whole(&model).root());
        for key in model.keys().chain(other.keys()) {
            let held = field.get(key).unwrap();
            prop_assert_eq!(held.as_ref(), model.get(key));
        }
        // The tree tells what is next where that is not within a plot.
        let mut first = None;
        for plot in plots.iter().rev() {
            let page = field.read(plot.place()).unwrap();
            let keys: Vec<Vec<u8>> = page.leaves().map(|(key, _)| key.to_vec()).collect();
            let (last, others) = keys.split_last().unwrap();
            prop_assert_eq!(tree.after(last), first.as_deref());
            prop_assert!(others.iter().all(|key| tree.after(key).is_none()));
            first = keys.first().cloned();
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
            Some(field.read(plot.place()).ok()?.digests())
        });
        prop_assert_eq!(witness, Some(whole(&model).witness(everything)));
    }

    /// A field lists the leaves whose contents have a date, whatever is cut
    /// off it, for the keys that are left.
    #[test]
    fn a_field_lists_the_leaves_that_have_a_date(model in leaves(300), at in any::<prop::sample::Index>()) {
        let dir = tempfile::tempdir().unwrap();
        let naming = Naming::WHOLE.dated(length_of_even);
        let _written = Field::write(&dir.path().join("00000000.field"), FieldId::new(0), &Bounds::ALL, &listed(&model), naming).unwrap();
        let mut fields = Fields::open(dir.path(), Bounds::ALL, &[FieldId::new(0).into()], naming).unwrap();
        prop_assert_eq!(fields.dated().unwrap(), dated(&model));
        let at = model.keys().nth(at.index(model.len())).unwrap();
        let (right, freed) = fields.split_off(at).unwrap();
        let mut before = model.clone();
        before.retain(|key, _| !freed.iter().any(|(gone, _)| gone == key));
        let after = before.split_off(at);
        prop_assert_eq!(fields.dated().unwrap(), dated(&before));
        prop_assert_eq!(right.dated().unwrap(), dated(&after));
        let whole = fields.beside(&[FieldId::new(0).into()], Naming::WHOLE).unwrap();
        prop_assert_eq!(whole.dated().unwrap(), dated(&model), "as it was written");
    }

    /// A tree over a field follows a few writes to its keys and beside them,
    /// again and again.
    #[test]
    fn a_plot_becomes_what_its_leaves_do(
        model in leaves(200),
        steps in proptest::collection::vec(
            proptest::collection::vec((any::<prop::sample::Index>(), 0u8..4, any::<bool>()), 0..6),
            1..4,
        ),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("00000000.field");
        let _written = Field::write(&path, FieldId::new(0), &Bounds::ALL, &listed(&model), Naming::WHOLE).unwrap();
        let fields = Fields::open(dir.path(), Bounds::ALL, &[FieldId::new(0).into()], Naming::WHOLE).unwrap();
        let keys: Vec<&Vec<u8>> = model.keys().collect();
        let (mut tree, mut now) = (Tree::new(), whole(&model));
        plant(&mut tree, (&fields, &[]), NonZeroUsize::MIN).unwrap();
        for step in &steps {
            let mut changed = BTreeMap::new();
            for (at, byte, longer) in step {
                // A key held, or one just beside it.
                let mut key = (*at.get(&keys)).clone();
                if *longer {
                    key.push(*byte);
                }
                let digest = (*byte > 0).then(|| Digest::of(&[*byte]));
                let _old = match digest {
                    Some(digest) => now.insert(&key, digest),
                    None => now.remove(&key),
                };
                let _same = changed.insert(key, digest);
            }
            let changed: Vec<Written> = changed.into_iter().collect();
            tend(&mut tree, &changed, &fields, NonZeroUsize::MIN).unwrap();
            prop_assert_eq!(tree.root(), now.root());
            let everything = (Bound::Unbounded, Bound::Unbounded);
            let sealed = tree.seal();
            let witness = tree.witness_open(&sealed, everything, |plot| oleaph_field::leaves(plot, &fields).ok());
            prop_assert_eq!(witness, Some(now.witness(everything)));
        }
    }
}

/// `count` keys of 16 bytes spread over the key space, with 30 bytes each
/// that do not pack.
fn spread(count: u64) -> Model {
    let leaf = |at: u64| {
        let digest = Digest::of(&at.to_le_bytes());
        let (key, rest) = digest.as_bytes().split_at(16);
        let content = rest.iter().cycle().take(30).copied().collect();
        (key.to_vec(), content)
    };
    (0..count).map(leaf).collect()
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
    let (field, _, plots) = Field::open(path, FieldId::new(0), Naming::WHOLE)?;
    for plot in plots {
        let page = field.read(plot.place())?;
        page.leaves()
            .try_for_each(|(_, held)| field.content(held).map(drop))?;
    }
    field.dated().map(drop)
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
        Naming::WHOLE.dated(length_of_even),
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
    let (field, _, _) = Field::open(&path, FieldId::new(0), Naming::WHOLE).unwrap();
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
    let write = |name: &str, id: FieldId, all: &Model| {
        let path = dir.path().join(name);
        Field::write(&path, id, &Bounds::ALL, &listed(all), naming)
    };
    let (field, plots) = write("f", FieldId::new(1), &model).unwrap();
    assert_eq!(over(&plots).root(), whole(&rest).root());
    for (key, content) in &model {
        assert_eq!(field.get(key).unwrap().as_ref(), Some(content));
    }
    let digests = field.read(plots[0].place()).unwrap().digests();
    let named = rest.iter();
    let named: Vec<_> = named
        .map(|(key, content)| (key.clone(), Digest::of(content)))
        .collect();
    assert_eq!(digests, named);
    // Named another way, what lies apart is not what its page says.
    let (other, _, _) = Field::open(&dir.path().join("f"), FieldId::new(1), Naming::WHOLE).unwrap();
    assert!(other.get(b"b").is_err());
    let _numbered = write("00000002.field", FieldId::new(2), &model).unwrap();
    let one = [FieldId::new(2).into()];
    let fields = Fields::open(dir.path(), Bounds::ALL, &one, naming).unwrap();
    assert_eq!(fields.get(b"b").unwrap().as_ref(), model.get(&b"b"[..]));
    let beside = fields.beside(&one, Naming::WHOLE).unwrap();
    assert!(beside.get(b"b").is_err());
    let refused = write("g", FieldId::new(3), &rest).map(drop);
    assert!(matches!(refused, Err(FieldError::Unnamed)), "{refused:?}");
    let laid = dir.path().join("00000003.sheaf");
    assert!(!laid.exists(), "nothing written");
}
