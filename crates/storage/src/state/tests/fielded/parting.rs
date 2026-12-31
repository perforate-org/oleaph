//! States in fields that take changes in bit by bit, split and go on.

use tempfile::TempDir;

use super::*;
use crate::command::kept::usage::charge::Charge;
use crate::state::holding::charges::Charges;

/// What a test does next.
#[derive(Debug, Clone)]
enum Act {
    /// Writes each key a value of as many bytes, or takes it out.
    Write(Vec<(u8, Option<u8>)>),
    /// Starts taking changes into fields.
    Gather,
    /// Puts what the last took in place, if it still fits.
    Install,
    Shelve,
    /// Splits at a key, and goes on with one of the sides.
    Split(u8, Side),
}

#[derive(Debug, Clone, Copy)]
enum Side {
    Left,
    /// Whose keys are housed at once, or some time after.
    Right(Housed),
}

#[derive(Debug, Clone, Copy)]
enum Housed {
    AtOnce,
    Later,
}

fn writes() -> impl Strategy<Value = Vec<(u8, Option<u8>)>> {
    proptest::collection::vec(
        (any::<u8>(), proptest::option::weighted(0.8, 0..90_u8)),
        1..12,
    )
}

fn act() -> impl Strategy<Value = Act> {
    let side = prop_oneof![
        Just(Side::Left),
        Just(Side::Right(Housed::AtOnce)),
        Just(Side::Right(Housed::Later)),
    ];
    prop_oneof![
        8 => writes().prop_map(Act::Write),
        6 => Just(Act::Gather),
        6 => Just(Act::Install),
        2 => Just(Act::Shelve),
        1 => (any::<u8>(), side).prop_map(|(at, side)| Act::Split(at, side)),
    ]
}

/// Key `at` of all there may be: some in the areas of apps, some of which
/// charge one, and some of neither.
fn key(at: u8) -> Vec<u8> {
    let area = match at.div_euclid(64) {
        0 => "app/cart/",
        1 => "app/shop/",
        2 => "objects/bucket/k/",
        _ => "x/",
    };
    format!("{area}{at:03}").into_bytes()
}

/// What `keys` writes, as `writes` says.
fn written(writes: &[(u8, Option<u8>)]) -> WriteBatch {
    writes.iter().fold(WriteBatch::new(), |batch, (at, size)| {
        let Some(size) = size else {
            return batch.delete(key(*at));
        };
        let mut value = Vec::new();
        let app = if size % 2 == 0 { "cart" } else { "shop" };
        Charge::new(app.parse().unwrap(), u64::from(*size)).encode(&mut value);
        value.resize(usize::from(*size).max(value.len()), *size);
        batch.put(key(*at), value)
    })
}

/// Whether both tally the same.
pub(in crate::state::tests) fn assert_tallied(fielded: &KvStateOn<Fielded>, memory: &KvState) {
    let newest = memory.version();
    let (keys, memory) = (&fielded.keys, &memory.keys);
    assert_eq!(
        keys.areas(),
        Charges::of(memory, newest).sure().areas(),
        "what each app holds"
    );
    let all = memory.footprint(newest).sure().bytes();
    assert_eq!(keys.footprint(newest).unwrap().bytes(), all);
    for part in 0..=5_u64 {
        let bytes = all.checked_mul(part).unwrap().div_euclid(4);
        assert_eq!(
            keys.reaching(bytes, newest).unwrap(),
            memory.reaching(bytes, newest).sure(),
            "{bytes} of {all}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// However few changes are taken into fields at once, and wherever the
    /// state splits, both sides hold and count what one in memory does.
    #[test]
    fn a_state_that_moves_bit_by_bit_matches_one_in_memory(
        acts in proptest::collection::vec(act(), 1..40),
        taking in 1..2_000_u64,
        kept in 1..4_u64,
    ) {
        let mut dirs: Vec<TempDir> = vec![tempfile::tempdir().unwrap()];
        let mut pair = Pair::new(Some(dirs[0].path()), kept);
        pair.fielded.keys = pair.fielded.keys.taking(taking);
        let mut version = 0_u64;
        let mut started = None;
        for act in acts {
            match act {
                Act::Write(writes) => {
                    version = version.saturating_add(1);
                    pair.apply(version, Command::Kv(written(&writes)));
                }
                Act::Gather => {
                    let gathering = pair.fielded.keys.gathering();
                    started = gathering.map(|gathering| gathering.write().unwrap());
                }
                Act::Install => {
                    if let Some(gathered) = started.take() {
                        pair.put(&gathered);
                    }
                }
                Act::Shelve => {
                    if let Some(shelving) = pair.fielded.shelving() {
                        let shelf = pair.shelve(shelving);
                        let dir = dirs.last().unwrap();
                        assert_kept(dir.path(), &shelf, &pair.memory);
                    }
                }
                Act::Split(at, side) => {
                    started = None;
                    let at = key(at);
                    let own = tempfile::tempdir().unwrap();
                    let into = match side {
                        Side::Right(Housed::AtOnce) => Fielded::new(own.path()).unwrap(),
                        Side::Left | Side::Right(Housed::Later) => Fielded::default(),
                    };
                    let fielded = pair.fielded.split_off(&at, into).unwrap();
                    let memory = pair.memory.split_off(&at, Memory::default()).sure();
                    if let Some(fields) = pair.fielded.keys.fields() {
                        let _right = cut(&mut pair.tree, &Fielded::label(&at), fields).unwrap();
                    }
                    let mut right = Pair { tree: tree_over(&memory), fielded, memory };
                    assert_same(&right.fielded, &right.memory);
                    assert_tallied(&right.fielded, &right.memory);
                    if matches!(side, Side::Right(_)) {
                        settle(&mut pair);
                        if matches!(side, Side::Right(Housed::Later)) {
                            right.fielded.house(own.path()).unwrap();
                        }
                        dirs.push(own);
                        pair = right;
                    }
                    settle(&mut pair);
                }
            }
            pair.check();
            assert_tallied(&pair.fielded, &pair.memory);
        }
    }
}

/// A key that went while the first fields were written, which hold it, stays
/// gone for one who opens what a layer written since says.
#[test]
fn a_key_that_went_while_the_first_fields_were_written_does_not_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut pair = Pair::new(Some(dir.path()), 1);
    pair.apply(1, Command::Kv(written(&[(151, Some(9)), (3, Some(9))])));
    let gathered = pair.fielded.gathering().unwrap().write().unwrap();
    pair.apply(2, Command::Kv(written(&[(151, None)])));
    for version in 3..6 {
        pair.apply(version, Command::Kv(written(&[(4, Some(1))])));
    }
    assert_eq!(pair.memory.versions(&key(151)).sure(), None, "forgotten");
    for step in [None, Some(gathered)] {
        if let Some(gathered) = step {
            pair.put(&gathered);
        }
        let shelving = pair.fielded.shelving().unwrap();
        let shelf = pair.shelve(shelving);
        assert_kept(dir.path(), &shelf, &pair.memory);
    }
}

/// A side of a split takes as much into fields at once as the medium it was
/// given does, or as the whole did if that has no fields.
#[test]
fn a_side_takes_its_keys_into_fields_as_its_home_does() {
    let (own, others) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = |dir| {
        let mut whole = Pair::new(dir, 1);
        let writes: Vec<_> = (0..8).map(|at| (at, Some(50))).collect();
        whole.apply(1, Command::Kv(written(&writes)));
        whole.fielded
    };
    let one = |fielded: Fielded| fielded.taking(1);
    let home = one(Fielded::new(own.path()).unwrap());
    let housed = keys(None).split_off(&key(3), home).unwrap();

    let whole = tempfile::tempdir().unwrap();
    let mut fielded = keys(Some(whole.path()));
    fielded.keys = one(fielded.keys);
    let mut later = fielded.split_off(&key(3), Fielded::default()).unwrap();
    later.house(others.path()).unwrap();

    for mut side in [housed, later] {
        assert_eq!(side.waiting(), 5, "none is in fields yet");
        for left in (0..5).rev() {
            let gathered = side.gathering().unwrap().write().unwrap();
            side.install(&gathered).unwrap();
            assert_eq!(side.waiting(), left, "one key at a time");
        }
        assert!(side.gathering().is_none());
    }
}

/// Plants the tree of `pair` anew, over the keys that are left of a split,
/// once it saw that what is there names them.
fn settle(pair: &mut Pair) {
    let keys = &pair.fielded.keys;
    pair.tree = if let Some(fields) = keys.fields() {
        let mut tree = Tree::new();
        plant(&mut tree, (fields, &keys.written(&Bounds::ALL)), HANDS).unwrap();
        assert_eq!(tree.root(), tree_over(&pair.memory).root(), "planted");
        tree
    } else {
        tree_over(&pair.memory)
    };
}
