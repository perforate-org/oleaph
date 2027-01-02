//! A state whose keys are in fields, but for those changed since, against
//! one in memory.

use std::collections::{BTreeSet, VecDeque};
use std::num::NonZeroUsize;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::path::Path;

use oleaph_codec::{Order, Reader};
use oleaph_crypto::merkle::Tree;
use oleaph_field::{Bounds, cut, plant, replant, tend};
use proptest::prelude::*;

use super::{Step, batch, everything, retention, step, transaction};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::txn::{ReadSet, WriteBatch};
use crate::span::{End, Limit, Span, Window};
use crate::state::medium::{
    Due, Fielded, Gathered, Gathering, Gathers as _, Housing as _, Mend, Mending, Shelf, Shelving,
    StateLeaves, Stock,
};
use crate::state::{
    Depth, Entry, Keeping, Keys as _, KvState, KvStateOn, Medium as _, Memory, Noted, Sure,
};
use crate::version::Version;

pub(super) mod parting;

const HANDS: NonZeroUsize = NonZeroUsize::MIN;

/// The tree over what `state` holds under its keys.
fn tree_over(state: &KvState) -> Tree {
    let mut tree = Tree::new();
    for record in state.all_versions() {
        let (key, versions) = record.sure();
        let _new = tree.insert(&Fielded::label(&key), versions.digest());
    }
    tree
}

/// No keys, whose fields are to be in `dir`: none without one.
fn medium(dir: Option<&Path>) -> Fielded {
    dir.map_or_else(Fielded::default, |dir| Fielded::new(dir).unwrap())
}

/// A state in fields, the tree over it kept as it changes, and the same
/// state in memory.
struct Pair {
    fielded: KvStateOn<Fielded>,
    tree: Tree,
    memory: KvState,
}

impl Pair {
    /// Both without keys, the one with its fields in `dir`: in memory too
    /// without one.
    fn new(dir: Option<&Path>, kept: u64) -> Self {
        Self {
            fielded: KvStateOn::on(medium(dir), retention(kept)),
            tree: Tree::new(),
            memory: KvState::new(retention(kept)),
        }
    }

    /// Applies `command` to both, which come to the same.
    fn apply(&mut self, version: u64, command: Command) {
        let (version, now) = (Version::new(version), Deadline::ZERO);
        let mut in_memory = Vec::new();
        let expected = self
            .memory
            .apply_noting(version, now, command.clone(), |noted| {
                in_memory.push(format!("{noted:?}"));
            })
            .sure();
        let (mut in_fields, mut labels) = (Vec::new(), Vec::new());
        let outcome = self
            .fielded
            .apply_noting(version, now, command, |noted| {
                in_fields.push(format!("{noted:?}"));
                if let Noted::Key(key, _) = noted {
                    labels.push(Fielded::label(key));
                }
            })
            .unwrap();
        assert_eq!(outcome, expected, "decision at {version}");
        assert_eq!(in_fields, in_memory, "noted at {version}");
        labels.sort_unstable();
        labels.dedup();
        let keys = &self.fielded.keys;
        if let Some(fields) = keys.fields() {
            let digest = |label: &Vec<u8>| {
                let versions = keys.versions(&label[1..], Depth::whole(version)).unwrap();
                versions.map(|versions| versions.digest())
            };
            let written: Vec<_> = labels
                .into_iter()
                .map(|label| (label.clone(), digest(&label)))
                .collect();
            tend(&mut self.tree, &written, fields, HANDS).unwrap();
        } else {
            self.tree = tree_over(&self.memory);
        }
    }

    /// Puts what `gathering` writes in its place.
    fn install(&mut self, gathering: Gathering) {
        self.put(&gathering.write().unwrap());
    }

    /// Puts `gathered` in its place.
    fn put(&mut self, gathered: &Gathered) {
        self.fielded.keys.install(gathered).unwrap();
        let (fields, since) = self.fielded.since(gathered).unwrap();
        let fields = (fields, &since[..]);
        replant(&mut self.tree, gathered.merged(), fields, HANDS).unwrap();
        assert!(self.fielded.keys.install(gathered).is_err(), "only once");
    }

    /// Has the layer on the disk, and what no longer counts off it.
    fn shelve(&mut self, shelving: Shelving) -> Shelf {
        let shelved = shelving.write().unwrap();
        self.fielded.shelved(&shelved);
        self.fielded.tidy(&[shelved.shelf()]).unwrap();
        shelved.shelf().clone()
    }

    fn check(&self) {
        assert_same(&self.fielded, &self.memory);
        assert_listed(&self.fielded, &self.memory);
        assert_eq!(self.tree.root(), tree_over(&self.memory).root(), "the root");
    }
}

/// Whether the keys of `fielded`, if some are in fields, list each that is
/// due in `memory` for when it is.
fn assert_listed(fielded: &KvStateOn<Fielded>, memory: &KvState) {
    let listed = fielded.keys.listed().unwrap();
    assert_eq!(listed.is_some(), fielded.keys.fields().is_some());
    let Some(listed) = listed else { return };
    for (key, versions) in memory.all_versions().map(Sure::sure) {
        if let Some(at) = versions.into_owned().due() {
            assert!(listed.contains(&(key.into_owned(), at)), "due at {at}");
        }
    }
}

/// Whether both read the same.
fn assert_same(fielded: &KvStateOn<Fielded>, memory: &KvState) {
    assert!(everything(fielded) == everything(memory), "every key");
    assert_eq!(fielded.keys.count(), memory.keys.count(), "the count");
    assert_eq!(
        fielded.footprint().unwrap(),
        memory.footprint().sure(),
        "the footprint"
    );
    assert_eq!(
        fielded.middle().unwrap(),
        memory.middle().sure(),
        "the middle"
    );
    assert_eq!(
        fielded.latest().count_stored(Unbounded, Unbounded).unwrap(),
        memory.latest().count_stored(Unbounded, Unbounded).sure(),
        "how many hold a value"
    );
    for index in [0, 1, 100] {
        assert_eq!(
            fielded
                .latest()
                .nth_stored(Unbounded, Unbounded, index)
                .unwrap(),
            memory
                .latest()
                .nth_stored(Unbounded, Unbounded, index)
                .sure(),
            "the key at {index}"
        );
    }
    for (key, versions) in memory.all_versions().map(Sure::sure) {
        assert_eq!(fielded.versions(&key).unwrap(), Some(versions), "{key:?}");
    }
    for key in (0..=u8::MAX).map(|byte| [byte]) {
        let kept = memory.versions(&key).sure();
        let read = fielded.versions(&key).unwrap();
        assert_eq!(read, kept, "{key:?}, held or not");
        let (from, all) = (Included(key.as_slice()), Unbounded);
        assert_eq!(
            fielded.latest().count_stored(from, all).unwrap(),
            memory.latest().count_stored(from, all).sure(),
            "how many hold a value from {key:?} on"
        );
    }
    for read in memory.horizon().get()..=memory.version().get() {
        let at = Version::new(read);
        let view = memory.view(at).unwrap();
        let expected: Vec<Entry<'_>> = view.range(Unbounded, Unbounded).map(Sure::sure).collect();
        let view = fielded.view(at).unwrap();
        let read: Vec<Entry<'_>> = view
            .range(Unbounded, Unbounded)
            .map(Result::unwrap)
            .collect();
        assert_eq!(read, expected, "the view at {at}");
        for (first, last) in [(0, 255), (40, 200), (3, 4)] {
            let span = Span::new([first], End::Before(vec![last])).unwrap();
            let window = Window::new(span.clone(), Order::Descending, Limit::entries(5));
            let inside = expected.iter().rev().filter(|(key, _)| span.contains(key));
            let read = view.window(&window).map(Result::unwrap);
            assert!(read.eq(inside.take(5).cloned()), "{window:?} at {at}");
        }
    }
}

/// `memory` as `shelf`, in `dir`, holds it: opened in a directory of its
/// own, since that takes out what the shelf does not name.
fn assert_kept(dir: &Path, shelf: &Shelf, memory: &KvState) {
    let apart = tempfile::tempdir().unwrap();
    for file in std::fs::read_dir(dir).unwrap() {
        let file = file.unwrap();
        std::fs::hard_link(file.path(), apart.path().join(file.file_name())).unwrap();
    }
    let mut encoded = Vec::new();
    shelf.encode(&mut encoded).unwrap();
    let mut reader = Reader::new(&encoded);
    let decoded = Shelf::decode(&mut reader).unwrap();
    reader.finish().unwrap();
    assert_eq!(&decoded, shelf, "as it was written");
    let keys = Fielded::open(apart.path(), &decoded, &[], memory.version()).unwrap();
    let mut tree = Tree::new();
    let changed = keys.written(&Bounds::ALL);
    if let Some(fields) = keys.fields() {
        plant(&mut tree, (fields, &changed), HANDS).unwrap();
        assert_eq!(tree.root(), tree_over(memory).root(), "the root");
    }
    let mut head = Vec::new();
    memory.encode_head(&mut head).unwrap();
    let opened = KvStateOn::reopen(&mut Reader::new(&head), keys).unwrap();
    assert_same(&opened, memory);
}

/// Whether as many keys of both hold a value up to each key, with and
/// without it.
fn assert_same_ends(fielded: &KvStateOn<Fielded>, memory: &KvState) {
    for (key, _) in memory.all_versions().map(Sure::sure) {
        for end in [Included(key.as_ref()), Excluded(key.as_ref())] {
            assert_eq!(
                fielded.latest().count_stored(Unbounded, end).unwrap(),
                memory.latest().count_stored(Unbounded, end).sure(),
                "how many hold a value up to {end:?}"
            );
        }
    }
}

/// Where a state is to keep its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Home {
    /// In memory alone.
    Memory,
    /// In memory, with layers of them all on the disk.
    Layers,
    /// In fields.
    Fields,
}

/// What comes of a layer started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shelves {
    Written,
    /// It is never written, as when that fails.
    Lost,
}

/// Whether a step starts a layer.
fn shelves() -> impl Strategy<Value = Option<Shelves>> {
    prop_oneof![
        6 => Just(None),
        6 => Just(Some(Shelves::Written)),
        1 => Just(Some(Shelves::Lost)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// A state in fields decides, reads, forgets and splits as one in
    /// memory does, whenever what changed is taken into fields and
    /// whatever changes meanwhile, and so does the tree over it. What it keeps
    /// may be written late, after more was started.
    #[test]
    fn a_state_in_fields_matches_one_in_memory(
        kept in 1..5_u64,
        steps in proptest::collection::vec((1..3_u64, step(), any::<bool>(), (shelves(), 0..3_usize)), 24),
        at in any::<u8>(),
        home in prop_oneof![1 => Just(Home::Memory), 2 => Just(Home::Layers), 4 => Just(Home::Fields)],
        taking in prop_oneof![Just(None), (1..400_u64).prop_map(Some)],
    ) {
        let (dir, right_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let within = |dir| (home != Home::Memory).then_some(dir);
        let mut pair = Pair::new(within(dir.path()), kept);
        if let Some(bytes) = taking {
            pair.fielded.keys = pair.fielded.keys.taking(bytes);
        }
        let mut version = 0_u64;
        let mut last = None;
        let mut waiting = VecDeque::new();
        for (gap, step, gathers, (shelves, behind)) in steps {
            version = version.checked_add(gap).unwrap();
            let gathering = (gathers && home == Home::Fields).then(|| pair.fielded.keys.gathering()).flatten();
            let shelving = shelves
                .and_then(|when| Some((when, pair.fielded.shelving()?, pair.memory.clone())));
            let command = match step {
                Step::Batch(writes) => Command::Kv(batch(&writes)),
                Step::Txn { behind, reads, writes, .. } => {
                    let read_at = pair.memory.version().get().saturating_sub(behind);
                    let reads = reads.iter().map(|key| vec![*key]).collect();
                    transaction(read_at, ReadSet::new(reads, Vec::new()), batch(&writes))
                }
            };
            pair.apply(version, command);
            let gathered = gathering.map(|gathering| pair.install(gathering));
            waiting.extend(shelving.filter(|(when, ..)| *when == Shelves::Written));
            let due = waiting.len().saturating_sub(behind);
            for (_, shelving, then) in waiting.drain(..due) {
                let shelf = pair.shelve(shelving);
                assert_kept(dir.path(), &shelf, &then);
                last = Some((shelf, then));
            }
            if let Some((shelf, then)) = last.as_ref().filter(|_| gathered.is_some()) {
                assert_kept(dir.path(), shelf, then);
            }
            pair.check();
            assert_same_ends(&pair.fielded, &pair.memory);
        }
        let gathered = pair.fielded.keys.fields().is_some();
        prop_assert_eq!(pair.fielded.keys.keeping() == Keeping::InPages, gathered);
        let before = pair.fielded.clone();
        let into = medium(within(right_dir.path()));
        let right = pair.fielded.split_off(&[at], into).unwrap();
        let whole = pair.memory.clone();
        let right_memory = pair.memory.split_off(&[at], Memory::default()).sure();
        assert_same(&pair.fielded, &pair.memory);
        assert_same(&right, &right_memory);
        assert_same(&before, &whole);
        assert_listed(&pair.fielded, &pair.memory);
        assert_listed(&right, &right_memory);
    }
}

/// The files of fields in `dir`: those of the long contents they have may
/// stay longer.
fn fields_in(dir: &Path) -> BTreeSet<std::ffi::OsString> {
    let files = std::fs::read_dir(dir).unwrap();
    let names = files.map(|file| file.unwrap().file_name());
    names
        .filter(|name| Path::new(name).extension().is_some_and(|is| is == "field"))
        .collect()
}

/// Bytes that no key near another shares, so that a few MiB of them are a
/// few MiB.
fn put(keys: std::ops::Range<u32>, byte: u8) -> Command {
    put_of(keys, byte, 996)
}

/// The same, each of `len` bytes beside its key.
fn put_of(keys: std::ops::Range<u32>, byte: u8, len: usize) -> Command {
    let writes = keys.fold(WriteBatch::new(), |writes, key| {
        // As the values of keys do, they differ.
        let value = [&key.to_be_bytes()[..], &vec![byte; len]].concat();
        writes.put(key.to_be_bytes(), value)
    });
    Command::Kv(writes)
}

/// What changed the most is taken into fields first, and a split links the
/// fields it does not cut.
#[test]
fn a_large_state_is_gathered_a_field_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    assert!(pair.fielded.keys.gathering().is_none(), "nothing changed");
    pair.apply(1, put(0..10_000, 1));
    let everything = pair.fielded.keys.changed();
    assert_eq!(everything, pair.memory.footprint().sure());
    let mut left = everything.bytes();
    while let Some(gathering) = pair.fielded.keys.gathering() {
        pair.install(gathering);
        let now = pair.fielded.keys.changed().bytes();
        let took = left.checked_sub(now).unwrap();
        assert!(took < 3 << 20, "{took} at once");
        assert!(took > 1 << 20 || now == 0, "{took} of {left}");
        left = now;
        pair.check();
    }
    assert_eq!(left, 0, "all in fields");
    let count = pair.fielded.keys.fields().unwrap().ids().count();
    assert!(count >= 4, "{count} fields");

    pair.apply(2, put(0..10, 2));
    pair.apply(3, put(9_000..9_100, 3));
    let before = pair.fielded.keys.changed().bytes();
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    let after = pair.fielded.keys.changed().bytes();
    assert!(after > 0 && after < before >> 2, "{after} of {before}");
    pair.check();

    let right_dir = tempfile::tempdir().unwrap();
    let into = Fielded::new(right_dir.path()).unwrap();
    let at = 4_000_u32.to_be_bytes();
    let mut right = pair.fielded.split_off(&at, into).unwrap();
    let mut right_memory = pair.memory.split_off(&at, Memory::default()).sure();
    assert_same(&pair.fielded, &pair.memory);
    assert_same(&right, &right_memory);
    let (left_ids, right_ids) = (
        pair.fielded.keys.fields().unwrap().ids(),
        right.keys.fields().unwrap().ids(),
    );
    assert_eq!(
        left_ids.count() + right_ids.count(),
        count + 1,
        "one is cut"
    );

    // Both go on, each in a directory of its own.
    let command = put(5_000..5_100, 5);
    let _applied = right.apply(Version::new(4), command.clone()).unwrap();
    let _same = right_memory.apply(Version::new(4), command).sure();
    let gathered = right.keys.gathering().unwrap().write().unwrap();
    right.keys.install(&gathered).unwrap();
    assert_same(&right, &right_memory);
    assert_same(&pair.fielded, &pair.memory);
}

/// Keys in memory put in place of those there are leave none in fields.
#[test]
fn states_are_alike_wherever_they_keep_their_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 2);
    pair.apply(1, put(0..50, 1));
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    let in_memory = |pair: &Pair| Fielded::from(pair.memory.keys.clone());
    let before = in_memory(&pair);
    assert_eq!(before.count(), 50, "a medium made of keys in memory");
    assert_eq!(pair.fielded.keys, before);
    pair.apply(2, put(0..1, 2));
    assert_ne!(pair.fielded.keys, before);
    assert_eq!(pair.fielded.keys, in_memory(&pair));
}

/// How many keys there are is known without reading them; how many are in a
/// range is not.
#[test]
fn counting_every_key_reads_no_field() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..50, 1));
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let field = std::fs::File::options()
            .write(true)
            .open(entry.unwrap().path());
        field.unwrap().set_len(0).unwrap();
    }
    let (keys, newest) = (&pair.fielded.keys, Version::new(1));
    assert_eq!(keys.holding(Unbounded, Unbounded, newest).unwrap(), 50);
    assert!(keys.holding(Included(&[]), Unbounded, newest).is_err());
}

#[test]
fn a_refilled_state_holds_the_new_keys_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..100, 1));
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    let shelving = pair.fielded.shelving().unwrap();
    let _shelf = pair.shelve(shelving);
    let mut other = KvState::new(retention(1));
    let _applied = other.apply(Version::new(1), put(50..60, 2)).sure();
    let stale = pair.fielded.keys.gathering();
    assert!(stale.is_none(), "all in fields");
    let medium = &mut pair.fielded.keys;
    crate::state::Medium::refill(medium, other.keys.clone(), Version::new(1)).unwrap();
    assert_same(&pair.fielded, &other);
    // What was kept of those before does not count.
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    assert_eq!(layers(&shelf), [0; 0], "all in the ground");
    assert_kept(dir.path(), &shelf, &other);

    let taken = Fielded::from(other.keys.clone());
    assert_eq!(taken.count(), 10, "a medium made of keys in memory");
}

/// Keys split into a medium without a directory stay in the files they are
/// in, until they are housed in a directory of their own.
#[test]
fn a_split_goes_where_the_other_side_keeps_its_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..10_000, 1));
    while let Some(gathering) = pair.fielded.keys.gathering() {
        pair.install(gathering);
    }
    pair.apply(2, put(50..60, 2));
    let at = 40_u32.to_be_bytes();
    let mut right = pair.fielded.split_off(&at, Fielded::default()).unwrap();
    let mut right_memory = pair.memory.split_off(&at, Memory::default()).sure();
    assert_same(&pair.fielded, &pair.memory);
    assert_same(&right, &right_memory);
    assert!(right.keys.fields().is_some(), "in files still");
    assert!(right.keys.gathering().is_none(), "of the other side");
    assert!(right.shelving().is_none(), "nothing is kept there");
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    assert_kept(dir.path(), &shelf, &pair.memory);
    let files = |dir: &Path| fields_in(dir).len();
    assert_eq!(files(dir.path()), 2, "the first field, and a layer");
    right.tidy(&[&shelf]).unwrap();
    assert_eq!(files(dir.path()), 2, "it takes none out");
    assert_same(&right, &right_memory);

    // The names of its files are gone by now, but it holds them open.
    let own = tempfile::tempdir().unwrap();
    right.house(own.path()).unwrap();
    assert_eq!(
        files(own.path()),
        right.keys.fields().unwrap().ids().count(),
        "its own files"
    );
    assert_same(&right, &right_memory);
    assert!(right.keys.gathering().is_some(), "what changed is gathered");

    let at = 70_u32.to_be_bytes();
    let other = tempfile::tempdir().unwrap();
    let last = right.split_off(&at, Fielded::new(other.path()).unwrap());
    let last_memory = right_memory.split_off(&at, Memory::default()).sure();
    assert_same(&right, &right_memory);
    assert_same(&last.unwrap(), &last_memory);
}

/// A medium without a directory takes one, and later another.
#[test]
fn keys_in_memory_are_housed_in_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(None, 1);
    pair.apply(1, put(0..10, 1));
    assert!(pair.fielded.shelving().is_none(), "nowhere to go");
    std::fs::write(dir.path().join("00000007.field"), "left").unwrap();
    pair.fielded.house(dir.path()).unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "swept");
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    assert_kept(dir.path(), &shelf, &pair.memory);
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    pair.apply(2, put(3..5, 2));
    let other = tempfile::tempdir().unwrap();
    pair.fielded.house(other.path()).unwrap();
    assert!(pair.fielded.keys.fields().is_some(), "linked");
    assert_same(&pair.fielded, &pair.memory);
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    assert_kept(other.path(), &shelf, &pair.memory);
}

/// A part of the keys takes about what they hold, in memory and in fields.
#[test]
fn a_part_of_a_state_has_an_extent() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..1_000, 1));
    let label = |key: u32| Fielded::label(&key.to_be_bytes());
    let assert_about = |pair: &Pair| {
        let extent = pair.fielded.extent(&label(100), &label(599));
        assert!((500_000..600_000).contains(&extent), "{extent}");
        let one = pair.fielded.extent(&label(100), &label(100));
        assert!((1_000..10_000).contains(&one), "{one}");
    };
    assert_about(&pair);
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    assert_about(&pair);
}

/// However little changes between two, layers stay few: eight that nothing
/// was put together from become one, and eight of those another.
#[test]
fn many_small_layers_become_few() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 100);
    // Nothing is forgotten meanwhile, which would change keys too.
    pair.apply(1, put(0..1_000, 1));
    let mut shelve = |version: u64, keys: std::ops::Range<u32>| {
        pair.apply(version, put(keys, 2));
        let shelving = pair.fielded.shelving().unwrap();
        let shelf = pair.shelve(shelving);
        if version.is_multiple_of(9) {
            assert_kept(dir.path(), &shelf, &pair.memory);
        }
        layers(&shelf)
    };
    assert_eq!(shelve(2, 0..1), [0; 0], "all in the ground");
    let mut seen = Vec::new();
    for key in 0..64 {
        seen = shelve(u64::from(key).saturating_add(3), key..key.saturating_add(1));
        match key {
            6 => assert_eq!(seen, [1; 7]),
            7 => assert_eq!(seen, [8], "eight in one"),
            8 => assert_eq!(seen, [8, 1]),
            _ => assert!(seen.len() <= 14, "{seen:?}"),
        }
    }
    assert_eq!(seen, [64], "eight times eight");
    let files = fields_in(dir.path()).len();
    assert_eq!(files, 2, "the others went");
}

/// A state opened again goes on with the layers it was opened with.
#[test]
fn an_opened_state_goes_on_from_its_layers() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..100, 1));
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    let opened = Fielded::open(dir.path(), &shelf, &[], Version::new(1));
    pair.fielded.keys = opened.unwrap();
    pair.apply(2, put(0..3, 2));
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    assert_eq!(layers(&shelf), [3], "what changed since alone");
    assert_kept(dir.path(), &shelf, &pair.memory);
}

/// The keys of many files are read back a stretch at a time, whichever layer
/// has some there.
#[test]
fn a_large_state_is_read_back_from_all_its_layers() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing is forgotten meanwhile, which would change keys too.
    let mut pair = Pair::new(Some(dir.path()), 100);
    // So that two versions of each are within its page.
    let put = |keys, byte| put_of(keys, byte, 220);
    let shelve = |pair: &mut Pair| {
        let shelving = pair.fielded.shelving().unwrap();
        pair.shelve(shelving)
    };
    let files = || fields_in(dir.path()).len();
    pair.apply(1, put(0..90_000, 1));
    let _shelf = shelve(&mut pair);
    let ground = files();
    pair.apply(2, put(10_000..20_000, 2));
    let _shelf = shelve(&mut pair);
    let changed = files().saturating_sub(ground);
    assert!(changed >= 2, "{changed} files of what changed");
    // Some keys before, among and after those.
    pair.apply(3, put(9_900..10_100, 3));
    let _shelf = shelve(&mut pair);
    let gone = (12_000_u32..12_500).fold(WriteBatch::new(), |writes, key| {
        writes.delete(key.to_be_bytes())
    });
    pair.apply(4, Command::Kv(gone));
    pair.apply(5, put(19_900..20_200, 5));
    let shelf = shelve(&mut pair);
    assert_eq!(layers(&shelf).len(), 3, "over the ground");
    assert_kept(dir.path(), &shelf, &pair.memory);
}

/// A state opened again finds the keys that are due without reading them
/// all.
#[test]
fn an_opened_state_learns_from_its_files_which_keys_are_due() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..100, 1));
    pair.apply(2, put(3..5, 2));
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    pair.fielded.due = Due::Unknown;
    pair.fielded.due.learn(&pair.fielded.keys).unwrap();
    let Due::Known(due) = &pair.fielded.due else {
        panic!("it can tell");
    };
    let due: Vec<_> = due.iter().map(|(at, keys)| (at, keys.len())).collect();
    assert_eq!(due, [(Version::new(2), 2)]);
    pair.fielded.due = Due::Unknown;
    pair.apply(9, put(200..201, 9));
    pair.check();
    let held = pair.fielded.keys.listed().unwrap().unwrap();
    assert!(
        held.iter().all(|(_, at)| *at == Version::new(2)),
        "as gathered"
    );
}

/// A state opened as it was kept before leaves the files of what was kept
/// since, until that counts no more.
#[test]
fn an_opened_state_keeps_the_files_of_another_while_that_counts() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..100, 1));
    let shelving = pair.fielded.shelving().unwrap();
    let before = pair.shelve(shelving);
    pair.apply(2, put(100..103, 2));
    let shelved = pair.fielded.shelving().unwrap().write().unwrap();
    let since = shelved.shelf();
    let files = || fields_in(dir.path()).len();
    let both = files();
    let mut opened = Fielded::open(dir.path(), &before, &[since], Version::new(1)).unwrap();
    assert_eq!(files(), both, "both are there");
    opened.tidy(&[&before, since]).unwrap();
    assert_eq!(files(), both, "both count");
    opened.tidy(&[&before]).unwrap();
    assert!(files() < both, "the later went");
    let again = Fielded::open(dir.path(), &before, &[], Version::new(1));
    assert_eq!(again.unwrap().count(), 100, "the earlier stayed");
}

/// The leaves of the keys of `state` from label `first` to `last`.
fn leaves_of(state: &KvState, (first, last): (&[u8], &[u8])) -> StateLeaves {
    let all = state.all_versions().map(|record| {
        let (key, versions) = record.sure();
        let mut content = Vec::new();
        versions.encode(&mut content).unwrap();
        (Fielded::label(&key), content)
    });
    all.filter(|(label, _)| (first..=last).contains(&label.as_slice()))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// What was kept reads back in any part, and a state in fields becomes
    /// another from what differs.
    #[test]
    fn a_state_becomes_another_by_its_parts(
        steps in proptest::collection::vec((any::<u8>(), 0..40_u8, any::<bool>(), any::<bool>()), 1..20),
        behind in 0..20_u32,
        cuts in proptest::collection::btree_set(any::<u8>(), 0..6),
        home in prop_oneof![Just(Home::Memory), Just(Home::Fields)],
        bulk in prop_oneof![Just(0), Just(200), Just(u64::MAX)],
        lanes in 1..5_usize,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut pair = Pair::new((home == Home::Fields).then_some(dir.path()), 3);
        let mut old = pair.fielded.clone();
        let mut old_memory = pair.memory.clone();
        for (at, (from, many, puts, gathers)) in (0..).zip(steps) {
            let keys = from..from.saturating_add(many);
            let writes = keys.fold(WriteBatch::new(), |writes, key| {
                if puts { writes.put([key], [key; 3]) } else { writes.delete([key]) }
            });
            pair.apply(u64::from(at).saturating_add(1), Command::Kv(writes));
            if gathers && let Some(gathering) = pair.fielded.keys.gathering() {
                pair.install(gathering);
            }
            if at == behind {
                (old, old_memory) = (pair.fielded.clone(), pair.memory.clone());
            }
        }
        // Between two cuts the parts are asked for, or stay if they are
        // alike.
        let labels: Vec<Vec<u8>> = pair.memory.all_versions()
            .map(|record| Fielded::label(&record.sure().0)).collect();
        let part = |label: &Vec<u8>| cuts.iter().filter(|cut| **cut <= label[1]).count();
        let (mut parts, mut before) = (Vec::new(), None);
        for labels in labels.chunk_by(|one, next| part(one) == part(next)) {
            let ends = (labels.first().unwrap().as_slice(), labels.last().unwrap().as_slice());
            let now = leaves_of(&pair.memory, ends);
            if home == Home::Fields {
                let shelved = pair.fielded.clone().shelving().unwrap().write().unwrap();
                prop_assert_eq!(&Stock::of(&shelved).leaves(ends.0, ends.1).unwrap(), &now);
                let again = Stock::open(dir.path(), shelved.shelf()).unwrap();
                prop_assert_eq!(&again.leaves(ends.0, ends.1).unwrap(), &now);
                let named = now.iter().map(|(label, content)| {
                    (label.clone(), Fielded::named(content).unwrap())
                });
                let named: Vec<_> = named.collect();
                prop_assert_eq!(&again.digests(ends.0, ends.1).unwrap(), &named);
                prop_assert_eq!(pair.fielded.digests(ends.0, ends.1).unwrap(), named);
            }
            // None of the old between the part before and this one.
            let adjoins = before.replace(ends.1.to_vec()).is_some_and(|before| {
                let between = leaves_of(&old_memory, (&before, ends.0));
                between.iter().all(|(label, _)| *label == before || label == ends.0)
            });
            parts.push((ends.1.to_vec(), if leaves_of(&old_memory, ends) == now {
                if adjoins {
                    Mend::Further(ends.1.to_vec())
                } else {
                    Mend::Stay(ends.0.to_vec(), ends.1.to_vec())
                }
            } else if adjoins && {
                let old = leaves_of(&old_memory, ends);
                old.iter().all(|(label, _)| now.iter().any(|(held, _)| held == label))
            } {
                Mend::Hold(now)
            } else {
                Mend::Are(now)
            }));
        }
        let newest = pair.memory.version();
        let mut mending = Mending::new(old.keys, newest).of_at_most(bulk);
        let mut told = Vec::new();
        // So many at a time side by side, each after the last label before.
        let mut parts = parts.into_iter();
        while let Some((mut before, first)) = parts.next() {
            let rest = parts.by_ref().take(lanes.saturating_sub(1));
            let rest = rest.map(|(last, part)| (std::mem::replace(&mut before, last), part));
            mending.split(first, rest.collect(), Mending::take).unwrap();
            told.extend(mending.written());
            let twice = bulk.saturating_mul(2);
            prop_assert_eq!(mending.is_behind(), mending.changed().bytes() > twice);
            // Each takes one key at least.
            for _ in 0..=u8::MAX {
                let Some(gathering) = mending.gathering() else {
                    break;
                };
                mending.install(&gathering.write().unwrap()).unwrap();
            }
            let left = mending.changed().bytes();
            prop_assert!(home == Home::Memory || left <= bulk, "{} bytes left", left);
        }
        mending.end().unwrap();
        told.extend(mending.written());
        let keys = mending.finish();
        let mut head = Vec::new();
        pair.memory.encode_head(&mut head).unwrap();
        let mended = KvStateOn::reopen(&mut Reader::new(&head), keys).unwrap();
        assert_same(&mended, &pair.memory);
        for key in (0..=u8::MAX).map(|byte| vec![byte]) {
            let now = pair.memory.versions(&key).sure();
            let changed = old_memory.versions(&key).sure() != now;
            let label = Fielded::label(&key);
            let mut of_key = told.iter().filter(|(told, _)| *told == label);
            let digest = now.map(|now| now.digest());
            // One held whether it changed or not may be told as it was.
            let told = of_key.next().map(|(_, told)| *told);
            prop_assert!(told == Some(digest) || !changed && told.is_none());
            prop_assert_eq!(of_key.next(), None, "told once");
        }
    }
}

#[test]
fn the_keys_of_a_state_are_mended_in_order() {
    let mut pair = Pair::new(None, 3);
    pair.apply(1, put(0..4, 1));
    let all = leaves_of(&pair.memory, (b"k\0", b"k\xff"));
    let mending = || Mending::new(Fielded::default(), Version::new(1));
    let label = |at: usize| all[at].0.clone();
    let one = |at: usize| Mend::Are(vec![all[at].clone()]);
    let after = |first: Mend, second: Mend| {
        let mut mending = mending();
        mending.take(first).unwrap();
        mending.take(second).is_ok()
    };
    assert!(after(one(0), one(1)));
    assert!(!after(one(1), one(1)), "again");
    assert!(!after(one(1), one(0)), "back");
    let stay = |first: usize, last: usize| Mend::Stay(label(first), label(last));
    assert!(after(stay(0, 2), one(3)));
    assert!(!after(stay(0, 3), one(3)), "within");
    assert!(!after(one(1), stay(1, 2)), "from it on");
    let further = |last: usize| Mend::Further(label(last));
    assert!(after(one(1), further(2)));
    assert!(!after(one(1), further(1)) && !after(one(1), further(0)));
    let mut backwards = all.clone();
    backwards.swap(1, 2);
    assert!(mending().take(Mend::Are(backwards.clone())).is_err());
    assert!(mending().take(Mend::Hold(backwards)).is_err());
    let twice = vec![all[0].clone(), all[0].clone()];
    assert!(mending().take(Mend::Are(twice)).is_err(), "twice in one");
    let hold = |at: usize| Mend::Hold(vec![all[at].clone()]);
    assert!(after(hold(0), hold(1)) && !after(hold(1), hold(1)));
    assert!(mending().take(stay(2, 1)).is_err(), "ends before it starts");
    assert!(mending().take(stay(2, 2)).is_ok(), "one alone");
    assert!(mending().take(Mend::Are(all)).is_ok());
}

#[test]
fn few_keys_wait_in_memory_while_a_state_is_mended() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(None, 1);
    pair.apply(1, put(0..9, 1));
    let all = leaves_of(&pair.memory, (b"k\0", b"k\xff"));
    let mut mending = Mending::new(medium(Some(dir.path())), Version::new(1));
    assert_eq!((mending.waiting(), mending.changed().bytes()), (0, 0));
    mending.take(Mend::Are(all.clone())).unwrap();
    let everything = pair.memory.footprint().sure();
    assert_eq!((mending.waiting(), mending.changed()), (9, everything));
    assert!(mending.gathering().is_none(), "too few for a file");
    let mending = mending.of_at_most(everything.bytes());
    assert!(mending.gathering().is_none(), "as much as may wait");
    let half = everything.bytes().div_euclid(2);
    assert_eq!(half.saturating_mul(2), everything.bytes());
    let mending = mending.of_at_most(half);
    assert!(!mending.is_behind(), "one gathering makes room");
    let mending = mending.of_at_most(half.saturating_sub(1));
    assert!(mending.is_behind(), "more than that");
    let mut mending = mending.of_at_most(0);
    assert!(mending.fields().is_none(), "no file yet");
    let mut tree = tree_over(&pair.memory);
    for left in (0..9).rev() {
        let gathered = mending.gathering().unwrap().write().unwrap();
        mending.install(&gathered).unwrap();
        let (fields, since) = mending.since(&gathered).unwrap();
        replant(&mut tree, gathered.merged(), (fields, &since[..]), HANDS).unwrap();
        assert_eq!(mending.waiting(), left, "one key at a time");
    }
    assert_eq!(tree.root(), tree_over(&pair.memory).root(), "the root");
    assert!(mending.fields().is_some());
    assert_eq!((mending.waiting(), mending.changed().bytes()), (0, 0));
    let mut again = Mending::new(mending.finish(), Version::new(1));
    again.take(Mend::Are(all)).unwrap();
    assert_eq!((again.waiting(), again.written()), (0, Vec::new()), "alike");
}

/// How many keys each layer of `shelf` holds.
fn layers(shelf: &Shelf) -> Vec<u64> {
    shelf.layers().collect()
}

/// A layer holds what changed since the last alone, until they hold so many
/// keys that a state would take long to read them: the ground takes those in,
/// and their files go.
#[test]
fn the_ground_takes_in_what_changed() {
    let dir = tempfile::tempdir().unwrap();
    let files = || fields_in(dir.path()).len();
    // Nothing is forgotten meanwhile, which would change keys too.
    let mut pair = Pair::new(Some(dir.path()), 100);
    pair.apply(1, put(0..100, 1));
    let shelve = |pair: &mut Pair| {
        let shelving = pair.fielded.shelving().unwrap();
        let shelf = pair.shelve(shelving);
        assert_kept(dir.path(), &shelf, &pair.memory);
        layers(&shelf)
    };
    assert_eq!(shelve(&mut pair), [0; 0], "all in the ground");
    assert_eq!(shelve(&mut pair), [0], "nothing changed");
    pair.apply(2, put(0..12, 2));
    assert_eq!(shelve(&mut pair), [0, 12], "those that changed");
    pair.apply(3, put(12..13, 3));
    assert_eq!(shelve(&mut pair), [0, 12, 1], "an eighth of all");
    assert_eq!(files(), 4, "one for each");
    pair.apply(4, put(13..14, 4));
    assert_eq!(shelve(&mut pair), [0; 0], "one more is written in place");
    assert_eq!(files(), 1, "the others went");
    pair.apply(5, put(40..41, 5));
    assert_eq!(shelve(&mut pair), [1], "over the ground again");
    assert_eq!(files(), 2, "the ground and one over it");

    // What fields hold is in no layer after.
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    assert_eq!(files(), 3, "the fields too");
    assert_eq!(shelve(&mut pair), [0; 0], "they are the ground");
    assert_eq!(files(), 1, "the fields");
    pair.apply(6, put(0..1, 6));
    assert_eq!(shelve(&mut pair), [1], "beside the fields");
    assert_eq!(files(), 2, "the fields and it");

    // One started before another is written goes over that.
    let late = pair.fielded.shelving().unwrap();
    pair.apply(7, put(1..2, 7));
    let next = pair.fielded.shelving().unwrap();
    pair.apply(8, put(2..3, 8));
    let late = late.write().unwrap();
    pair.fielded.shelved(&late);
    let _shelf = pair.shelve(next);
    assert_eq!(
        shelve(&mut pair),
        [1, 0, 1, 1],
        "what changed since the one before"
    );
    assert_eq!(files(), 5, "the fields and each of them");

    // Once one is not written, the next holds every key in memory.
    pair.apply(9, put(3..4, 9));
    drop(pair.fielded.shelving());
    pair.apply(10, put(4..5, 10));
    assert_eq!(
        shelve(&mut pair),
        [0; 0],
        "every key in memory, in the ground"
    );
    assert_eq!(files(), 2, "the others went, though one was not written");
}

/// Where little changed of a field of the ground, and much of another, that
/// one alone is written again.
#[test]
fn the_ground_is_written_again_where_much_changed() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 100);
    pair.apply(1, put(0..50_000, 1));
    let files = || fields_in(dir.path());
    let shelving = pair.fielded.shelving().unwrap();
    let _shelf = pair.shelve(shelving);
    let ground = files();
    pair.apply(2, put(0..15_000, 2));
    pair.apply(3, put(49_990..50_000, 3));
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    assert_kept(dir.path(), &shelf, &pair.memory);
    assert_eq!(layers(&shelf), [10], "little changed there");
    let kept = files().intersection(&ground).count();
    assert_eq!((ground.len(), kept), (7, 4), "in a third, much");

    // What little changed is not among the next that become one, and is read
    // again only once more goes into the ground.
    let mut shelve = |version: u64, keys| {
        pair.apply(version, put(keys, 4));
        let shelving = pair.fielded.shelving().unwrap();
        (layers(&pair.shelve(shelving)), pair.memory.clone())
    };
    let (mut version, mut seen) = (3_u64, Vec::new());
    for key in 30_000..30_008 {
        version = version.saturating_add(1);
        (seen, _) = shelve(version, key..key.saturating_add(1));
    }
    assert_eq!(seen, [10, 8], "beside it");
    let (seen, memory) = shelve(version.saturating_add(1), 0..15_000);
    assert_eq!(seen, [18], "both in one");
    let shelving = pair.fielded.shelving().unwrap();
    let shelf = pair.shelve(shelving);
    assert_kept(dir.path(), &shelf, &memory);
}

/// Files go once nothing needs them, though a layer is always being written.
#[test]
fn files_go_while_the_next_layer_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..100, 1));
    let mut behind = (pair.fielded.shelving().unwrap(), pair.memory.clone());
    for version in 2..60_u8 {
        let one = u32::from(version);
        pair.apply(u64::from(version), put(one..one.saturating_add(9), version));
        if version.is_multiple_of(7) {
            let gathering = pair.fielded.keys.gathering().unwrap();
            pair.install(gathering);
        }
        let next = (pair.fielded.shelving().unwrap(), pair.memory.clone());
        let (shelving, then) = std::mem::replace(&mut behind, next);
        let shelf = pair.shelve(shelving);
        assert_kept(dir.path(), &shelf, &then);
        let files = fields_in(dir.path()).len();
        assert!(files <= 24, "{files} at {version}");
    }
}

/// Those that fields were in before go though no later layer was started, and
/// though the first of all is being written.
#[test]
fn files_go_whatever_was_started_since() {
    let dir = tempfile::tempdir().unwrap();
    let files = || fields_in(dir.path()).len();
    let mut pair = Pair::new(Some(dir.path()), 1);
    let gather = |pair: &mut Pair, version: u8| {
        pair.apply(u64::from(version), put(0..10, version));
        let gathering = pair.fielded.keys.gathering().unwrap();
        pair.install(gathering);
    };
    gather(&mut pair, 1);
    gather(&mut pair, 2);
    assert_eq!(files(), 2, "the fields before are there");
    let first = pair.fielded.shelving().unwrap();
    pair.fielded.tidy(&[]).unwrap();
    assert_eq!(files(), 1, "the first layer needs none of those");

    let _shelf = pair.shelve(first);
    gather(&mut pair, 3);
    pair.fielded.tidy(&[]).unwrap();
    assert_eq!(files(), 2, "the new fields, and the layer");
}

/// The layers being written as the keys split go over one another still: their
/// files go once the last is written.
#[test]
fn what_a_layer_goes_over_stays_until_it_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let files = || fields_in(dir.path()).len();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..100, 1));
    let first = pair.fielded.shelving().unwrap();
    pair.apply(2, put(0..1, 2));
    let second = pair.fielded.shelving().unwrap();
    pair.fielded.shelved(&first.write().unwrap());
    pair.fielded.tidy(&[]).unwrap();
    assert_eq!(files(), 1, "the second goes over it");
    pair.apply(3, put(1..2, 3));
    let (third, then) = (pair.fielded.shelving().unwrap(), pair.memory.clone());

    let beyond = [u8::MAX; 4];
    let _none = pair.fielded.split_off(&beyond, Fielded::default()).unwrap();
    pair.fielded.shelved(&second.write().unwrap());
    pair.fielded.tidy(&[]).unwrap();
    assert_eq!(files(), 2, "the third goes over both");
    let next = pair.fielded.shelving().unwrap();
    pair.fielded.tidy(&[]).unwrap();
    assert_eq!(files(), 2, "whatever was started since");

    let third = third.write().unwrap();
    pair.fielded.shelved(&third);
    assert!(pair.fielded.keys.stock().is_none(), "none since they split");
    pair.fielded.tidy(&[third.shelf()]).unwrap();
    assert_kept(dir.path(), third.shelf(), &then);
    let _shelf = pair.shelve(next);
    assert!(pair.fielded.keys.stock().is_some(), "the next");
    assert_eq!(files(), 1, "the one of all keys");
    let _none = pair.fielded.split_off(&beyond, Fielded::default()).unwrap();
    let _next = pair.fielded.shelving().unwrap();
    pair.fielded.tidy(&[]).unwrap();
    assert_eq!(files(), 0, "the next is to hold them all");
}

/// What is being written is as large as what it was set apart from was.
#[test]
fn a_layer_to_write_says_how_large_its_keys_are() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..100, 1));
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    pair.apply(2, put(50..60, 2));
    let [first, last] = [0_u32, 99].map(|key| Fielded::label(&key.to_be_bytes()));
    let extent = pair.fielded.keys.extent(&first, &last);
    assert!(extent > 50_000, "{extent}");
    let shelving = pair.fielded.shelving().unwrap();
    pair.apply(3, put(60..70, 3));
    assert_eq!(shelving.extent(&first, &last), extent);
}
