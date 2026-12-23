//! A state whose keys are in fields, but for those changed since, against
//! one in memory.

use std::num::NonZeroUsize;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::path::Path;

use oleaph_crypto::merkle::Tree;
use oleaph_field::{replant, tend};
use proptest::prelude::*;

use super::{Step, batch, everything, retention, step, transaction};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::txn::{ReadSet, WriteBatch};
use crate::state::medium::{Fielded, Gathering};
use crate::state::{Entry, Keeping, Keys as _, KvState, KvStateOn, Memory, Noted, Sure};
use crate::version::Version;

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
        let (version, now) = (Version::new(version), Deadline::new(0));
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
            tend(&mut self.tree, (&labels, keys), fields, HANDS).unwrap();
        } else {
            self.tree = tree_over(&self.memory);
        }
    }

    /// Puts what `gathering` writes in its place.
    fn install(&mut self, gathering: Gathering) {
        let gathered = gathering.write().unwrap();
        self.fielded.keys.install(&gathered).unwrap();
        let keys = &self.fielded.keys;
        let fields = (keys.fields().unwrap(), keys);
        replant(&mut self.tree, gathered.merged(), fields, HANDS).unwrap();
        assert!(self.fielded.keys.install(&gathered).is_err(), "only once");
    }

    fn check(&self) {
        assert_same(&self.fielded, &self.memory);
        assert_eq!(self.tree.root(), tree_over(&self.memory).root(), "the root");
    }
}

/// Whether both read the same.
fn assert_same(fielded: &KvStateOn<Fielded>, memory: &KvState) {
    assert_eq!(everything(fielded), everything(memory), "every key");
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
    }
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

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// A state in fields decides, reads, forgets and splits as one in
    /// memory does, whenever what changed is taken into fields and
    /// whatever changes meanwhile, and so does the tree over it.
    #[test]
    fn a_state_in_fields_matches_one_in_memory(
        kept in 1..5_u64,
        steps in proptest::collection::vec((1..3_u64, step(), any::<bool>()), 24),
        at in any::<u8>(),
        keeping in prop_oneof![3 => Just(Keeping::InPages), 1 => Just(Keeping::InMemory)],
    ) {
        let (dir, right_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let within = |dir| (keeping == Keeping::InPages).then_some(dir);
        let mut pair = Pair::new(within(dir.path()), kept);
        prop_assert_eq!(pair.fielded.keys.keeping(), keeping);
        let mut version = 0_u64;
        for (gap, step, gathers) in steps {
            version = version.checked_add(gap).unwrap();
            let gathering = gathers.then(|| pair.fielded.keys.gathering()).flatten();
            let command = match step {
                Step::Batch(writes) => Command::Kv(batch(&writes)),
                Step::Txn { behind, reads, writes, .. } => {
                    let read_at = pair.memory.version().get().saturating_sub(behind);
                    let reads = reads.iter().map(|key| vec![*key]).collect();
                    transaction(read_at, ReadSet::new(reads, Vec::new()), batch(&writes))
                }
            };
            pair.apply(version, command);
            if let Some(gathering) = gathering {
                pair.install(gathering);
            }
            pair.check();
            assert_same_ends(&pair.fielded, &pair.memory);
        }
        let before = pair.fielded.clone();
        let into = medium(within(right_dir.path()));
        let right = pair.fielded.split_off(&[at], into).unwrap();
        let whole = pair.memory.clone();
        let right_memory = pair.memory.split_off(&[at], Memory::default()).sure();
        assert_same(&pair.fielded, &pair.memory);
        assert_same(&right, &right_memory);
        assert_same(&before, &whole);
    }
}

/// Bytes that no key near another shares, so that a few MiB of them are a
/// few MiB.
fn put(keys: std::ops::Range<u32>, byte: u8) -> Command {
    let writes = keys.fold(WriteBatch::new(), |writes, key| {
        writes.put(key.to_be_bytes(), [byte; 1_000])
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
    let gathering = pair.fielded.keys.gathering().unwrap();
    pair.install(gathering);
    assert_eq!(pair.fielded.keys.changed().bytes(), 0, "all in fields");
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
    let mut other = KvState::new(retention(1));
    let _applied = other.apply(Version::new(1), put(50..60, 2)).sure();
    let stale = pair.fielded.keys.gathering();
    assert!(stale.is_none(), "all in fields");
    let medium = &mut pair.fielded.keys;
    crate::state::Medium::refill(medium, other.keys.clone(), Version::new(1)).unwrap();
    assert_same(&pair.fielded, &other);
}

/// A medium with a directory and one without do not split into one another:
/// what is in fields has nowhere to go.
#[test]
fn keys_in_fields_split_into_fields() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, put(0..10, 1));
    assert!(pair.fielded.split_off(&[0], Fielded::default()).is_err());
    let mut in_memory = Pair::new(None, 1);
    in_memory.apply(1, put(0..10, 1));
    let into = Fielded::new(dir.path()).unwrap();
    assert!(in_memory.fielded.split_off(&[0], into).is_err());
}
