//! Commands applied in lanes against the same applied one after another.

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::ops::Bound::{Excluded, Included, Unbounded};

use proptest::prelude::*;

use super::fielded::parting::assert_tallied;
use super::retention;
use crate::across::{Deadline, Primary, TxnId};
use crate::command::Command;
use crate::command::script::{Act, Members, Op, Script, Watch, When};
use crate::command::two_phase::{Decide, Decision, Outline, Prepare};
use crate::command::txn::{KeyRange, ReadSet, Transaction, WriteBatch};
use crate::db::draft::Draft;
use crate::lifetime::Lifetime;
use crate::outcome::Outcome;
use crate::span::SpaceId;
use crate::state::medium::{Fielded, Gathers as _, Housing as _, Keys as _, Lanes, Memory};
use crate::state::{Depth, KvState, KvStateOn, Noted, Notes, Versions};
use crate::version::{HistoryLimit, Version};

/// How many keys there are, one byte each.
const KEYS: u8 = 200;

/// What was told of last, of each key, moment and transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Told {
    keys: BTreeMap<Vec<u8>, Option<Versions>>,
    others: BTreeSet<String>,
}

impl Notes for Told {
    fn note(&mut self, noted: Noted<'_>) {
        if let Noted::Key(key, versions) = noted {
            let _before = self.keys.insert(key.to_vec(), versions.cloned());
        } else {
            let _new = self.others.insert(format!("{noted:?}"));
        }
    }

    fn join(&mut self, mut later: Self) {
        self.keys.append(&mut later.keys);
        self.others.append(&mut later.others);
    }
}

/// A command to be, with how many versions before the newest of its height
/// it read at.
#[derive(Debug, Clone)]
enum Draw {
    Put(Vec<(u8, Option<u8>)>),
    Expiring(u8, u64),
    Txn(u64, Vec<u8>, Option<(u8, u8)>, Vec<(u8, Option<u8>)>),
    Everything(u64, u8),
    Add(Vec<u8>),
    Append(u8, u8),
    Watching(u64, u8, u8),
    Member(u8, u8),
    Clear(u8),
    App(u8),
    Prepare(u8, u8),
    Decide,
    Tick,
}

fn writes() -> impl Strategy<Value = Vec<(u8, Option<u8>)>> {
    proptest::collection::vec((0..KEYS, proptest::option::of(any::<u8>())), 1..3)
}

/// How far behind its own version a command reads: at times what no version
/// made yet.
fn behind() -> impl Strategy<Value = u64> {
    prop_oneof![3 => 0..200_u64, 1 => 0..3_u64]
}

fn draw() -> impl Strategy<Value = Draw> {
    let key = || 0..KEYS;
    let reads = proptest::collection::vec(key(), 0..3);
    let near = (key(), 0..6_u8).prop_map(|(from, len)| (from, from.saturating_add(len)));
    let scan = proptest::option::weighted(0.3, near);
    prop_oneof![
        200 => writes().prop_map(Draw::Put),
        20 => (key(), 0..40_u64).prop_map(|(key, at)| Draw::Expiring(key, at)),
        40 => (behind(), reads, scan, writes())
            .prop_map(|(behind, reads, scan, writes)| Draw::Txn(behind, reads, scan, writes)),
        1 => (behind(), key()).prop_map(|(behind, key)| Draw::Everything(behind, key)),
        60 => proptest::collection::vec(key(), 1..3).prop_map(Draw::Add),
        20 => (key(), any::<u8>()).prop_map(|(key, byte)| Draw::Append(key, byte)),
        20 => (behind(), key(), key())
            .prop_map(|(behind, watched, key)| Draw::Watching(behind, watched, key)),
        40 => (key(), any::<u8>()).prop_map(|(head, name)| Draw::Member(head, name)),
        10 => key().prop_map(Draw::Clear),
        1 => any::<u8>().prop_map(Draw::App),
        1 => (key(), key()).prop_map(|(read, wrote)| Draw::Prepare(read, wrote)),
        1 => Just(Draw::Decide),
        1 => Just(Draw::Tick),
    ]
}

/// The members kept under the key `head`.
fn members(head: u8) -> Members {
    Members::new([head, b'm'])
}

fn batch(writes: &[(u8, Option<u8>)]) -> WriteBatch {
    let none = WriteBatch::new();
    writes.iter().fold(none, |batch, (key, value)| match value {
        Some(value) => batch.put([*key], value.to_string()),
        None => batch.delete([*key]),
    })
}

const PRIMARY: &str = "z";

impl Draw {
    /// The command, given the version it applies at.
    fn command(self, version: u64) -> Command {
        let read_at = |behind| Version::new(version.saturating_sub(behind));
        let deadline = Deadline::MAX;
        match self {
            Self::Put(writes) => Command::Kv(batch(&writes)),
            Self::Expiring(key, at) => {
                let lifetime = Lifetime::Until(Deadline::from_millis(at));
                Command::Kv(WriteBatch::new().put_for([key], "7", lifetime))
            }
            Self::Txn(behind, reads, scan, writes) => {
                let keys = reads.into_iter().map(|key| vec![key]).collect();
                let ranges =
                    scan.map(|(from, to)| KeyRange::new(Included(&[from]), Excluded(&[to])));
                let reads = ReadSet::new(keys, ranges.into_iter().collect());
                Command::Txn(Transaction::new(read_at(behind), reads, batch(&writes)))
            }
            Self::Everything(behind, key) => {
                let all = KeyRange::new(Unbounded, Included(b"app"));
                let reads = ReadSet::new(BTreeSet::new(), vec![all]);
                let writes = WriteBatch::new().put([key], "1");
                Command::Txn(Transaction::new(read_at(behind), reads, writes))
            }
            Self::Add(keys) => {
                let add = |script: Script, key| script.add([key], 1);
                Command::Script(keys.into_iter().fold(Script::new(), add))
            }
            Self::Append(key, byte) => Command::Script(Script::new().append([key], [byte])),
            Self::Watching(behind, watched, key) => {
                let watch = Watch::new(read_at(behind), [vec![watched]]);
                Command::Script(Script::new().add([key], 1).watching(watch))
            }
            Self::Member(head, name) => {
                let put = Act::Put {
                    value: vec![name],
                    when: When::Always,
                };
                Command::Script(Script::new().then(Op::Member {
                    member: members(head).member(&[name]),
                    act: put,
                }))
            }
            Self::Clear(head) => Command::Script(Script::new().then(Op::Clear {
                members: members(head),
            })),
            Self::App(byte) => {
                Command::Kv(WriteBatch::new().put([b"app/shop/", [byte].as_slice()].concat(), "1"))
            }
            Self::Prepare(read, wrote) => {
                let mut draft = Draft::new(Version::new(version.saturating_sub(1)));
                draft.put([wrote], "prepared");
                draft.put([read], "too");
                let part = draft.into_part(SpaceId::DEFAULT);
                let primary = Primary::new(SpaceId::DEFAULT, PRIMARY);
                let outline = Outline::alone(&part).unwrap();
                Command::Prepare(Prepare::new(
                    TxnId::new(1),
                    primary,
                    deadline,
                    outline,
                    part,
                ))
            }
            Self::Decide => {
                let primary = Primary::new(SpaceId::DEFAULT, PRIMARY);
                Command::Decide(Decide::new(
                    TxnId::new(1),
                    primary,
                    deadline,
                    Decision::Abort,
                ))
            }
            Self::Tick => Command::Tick,
        }
    }
}

/// Applies `commands` to both, in turn to one and in lanes to the other.
fn apply_both<M: Lanes>(
    (serial, laned): (&mut KvState, &mut KvStateOn<M>),
    moment: Deadline,
    commands: Vec<(Version, Command)>,
    hands: NonZeroUsize,
) -> Told {
    let mut expected = Told::default();
    let in_turn: Vec<Outcome> = commands
        .iter()
        .map(|(version, command)| {
            let noted = |noted: Noted<'_>| expected.note(noted);
            let applied = serial.apply_owing((*version, moment), command.clone(), noted);
            applied.unwrap()
        })
        .collect();
    let mut told = Told::default();
    let outcomes = laned.apply_apart(moment, commands, hands, &mut told);
    assert_eq!(outcomes.unwrap(), in_turn);
    assert!(told == expected, "told the same");
    serial.forget_owed(|noted| expected.note(noted)).unwrap();
    laned.forget_apart(hands, &mut told).unwrap();
    assert!(told == expected, "forgot the same");
    told
}

/// What `state` is written as.
fn encoded<M: crate::Medium>(state: &KvStateOn<M>) -> Vec<u8> {
    let mut out = Vec::new();
    state.encode(&mut out).unwrap();
    out
}

/// Versions for `draws`, from past `version` on, and the last.
fn stamped(draws: Vec<Draw>, version: &mut u64) -> Vec<(Version, Command)> {
    let numbered = draws.into_iter().map(|draw| {
        *version = version.checked_add(1).unwrap();
        (Version::new(*version), draw.command(*version))
    });
    numbered.collect()
}

/// How many changes each of several threads told of.
#[derive(Debug, Default)]
struct Shares {
    own: usize,
    others: Vec<usize>,
}

impl Notes for Shares {
    fn note(&mut self, noted: Noted<'_>) {
        if let Noted::Key(..) = noted {
            self.own = self.own.checked_add(1).unwrap();
        }
    }

    fn join(&mut self, later: Self) {
        self.others.push(later.own);
    }
}

/// The bytes keys were told to take, and those they took before, added up.
#[derive(Debug, Default)]
struct Taken {
    now: u64,
    before: u64,
}

impl Notes for Taken {
    fn note(&mut self, noted: Noted<'_>) {
        if let Noted::Took(_, before, now) = noted {
            self.before = self.before.checked_add(before).unwrap();
            self.now = self.now.checked_add(now).unwrap();
        }
    }

    fn join(&mut self, later: Self) {
        self.before = self.before.checked_add(later.before).unwrap();
        self.now = self.now.checked_add(later.now).unwrap();
    }
}

/// The bytes of the keys of `state`, each with its newest value.
fn newest_bytes(state: &KvState) -> usize {
    let keys = state
        .keys
        .range(Unbounded, Unbounded, Depth::whole(state.version()));
    keys.map(|record| {
        let (key, history) = record.unwrap();
        let newest = history.at(history.newest());
        newest.map_or(0, |value| key.len().checked_add(value.len()).unwrap())
    })
    .sum()
}

/// Many commands on keys of their own are shared out alike, and so are the
/// versions they leave behind.
#[test]
fn lanes_take_alike() {
    let mut state = KvState::new(retention(1));
    let hands = NonZeroUsize::new(4).unwrap();
    let moment = Deadline::ZERO;
    let mut version = 0;
    for _height in 0..2 {
        // The first time it learns when each key is due.
        state.forget_apart(hands, &mut Shares::default()).unwrap();
        let puts = (0..KEYS).map(|key| Draw::Put(vec![(key, Some(key))]));
        let commands = stamped(puts.collect(), &mut version);
        let mut told = Shares::default();
        let _outcomes = state
            .apply_apart(moment, commands, hands, &mut told)
            .unwrap();
        assert_eq!((told.own, told.others), (0, vec![50; 4]));
    }
    let mut alone = state.clone();
    let mut told = Shares::default();
    state.forget_apart(hands, &mut told).unwrap();
    // The key written last keeps its version before.
    assert_eq!((told.own, told.others), (0, vec![49, 50, 50, 50]));
    let mut told = Shares::default();
    alone.forget_apart(NonZeroUsize::MIN, &mut told).unwrap();
    assert_eq!((told.own, told.others), (199, Vec::new()), "in one thread");
    assert_eq!(alone, state);
}

/// Commands too few for two lanes apply without any.
#[test]
fn few_commands_take_no_lane() {
    let mut state = KvState::new(retention(1));
    let puts = (0..31).map(|key| Draw::Put(vec![(key, Some(key))]));
    let commands = stamped(puts.collect(), &mut 0);
    let mut told = Shares::default();
    let hands = NonZeroUsize::new(4).unwrap();
    let applied = state.apply_apart(Deadline::ZERO, commands, hands, &mut told);
    assert_eq!(applied.unwrap().len(), 31);
    assert_eq!((told.own, told.others), (31, Vec::new()));
}

/// How far back a state with a [limit](HistoryLimit) reads goes by what the
/// commands before wrote over: it comes to the same in several threads.
#[test]
fn a_state_with_a_limit_forgets_the_same() {
    let limit = HistoryLimit::new(NonZeroU64::new(100).unwrap());
    let mut serial = KvState::new(retention(4096)).limited(limit);
    let mut laned = serial.clone();
    let hands = NonZeroUsize::new(4).unwrap();
    let mut version = 0;
    for _height in 0..3 {
        let puts = (0..KEYS).map(|key| Draw::Put(vec![(key, Some(key))]));
        let commands = stamped(puts.collect(), &mut version);
        let _told = apply_both((&mut serial, &mut laned), Deadline::ZERO, commands, hands);
        assert_eq!(laned, serial);
        assert_eq!(encoded(&laned), encoded(&serial));
    }
    let versions = serial.version().get().checked_sub(serial.horizon().get());
    assert!(versions.unwrap() < 200, "{versions:?} of 600 are kept");
}

/// What a key is found by is counted too: many that are removed would be kept for
/// as many versions as those after it are, had they no values to speak of.
#[test]
fn a_state_with_a_limit_forgets_keys_without_values() {
    let limit = HistoryLimit::new(NonZeroU64::new(1_000).unwrap());
    let mut state = KvState::new(retention(4096)).limited(limit);
    let mut version = 0;
    let mut write = |state: &mut KvState, value: Option<u8>| {
        let draws = (0..KEYS).map(|key| Draw::Put(vec![(key, value)]));
        let _told = apply_both(
            (&mut state.clone(), state),
            Deadline::ZERO,
            stamped(draws.collect(), &mut version),
            NonZeroUsize::MIN,
        );
    };
    write(&mut state, Some(1));
    assert_eq!(state.horizon().get(), 0, "new keys leave nothing behind");
    write(&mut state, None);
    let kept = state.version().get().checked_sub(state.horizon().get());
    // Each takes 64 bytes, its key and its value.
    assert!(matches!(kept, Some(5..=14)), "{kept:?} are kept");
}

/// One that reads at a version that only an aborted command could have made
/// aborts, whichever versions the others make meanwhile.
#[test]
fn a_read_ahead_of_the_last_version_aborts() {
    let read = |behind| Draw::Txn(behind, Vec::new(), None, vec![(1, Some(1))]);
    let many = |from: u8| (from..from + 40).map(|key| Draw::Put(vec![(key, Some(key))]));
    let draws = many(0).chain([read(0), read(1), read(2)]).chain(many(60));
    let mut version = 0;
    let commands = stamped(draws.collect(), &mut version);
    let mut serial = KvState::new(retention(4096));
    let mut laned = serial.clone();
    let hands = NonZeroUsize::new(4).unwrap();
    let both = (&mut serial, &mut laned);
    let _told = apply_both(both, Deadline::ZERO, commands, hands);
    assert_eq!(laned, serial);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    /// What each write says its key takes adds up to what the keys take,
    /// however many threads tell it, and whoever else is told.
    #[test]
    fn what_keys_take_adds_up(
        heights in proptest::collection::vec(proptest::collection::vec(draw(), 0..220), 1..5),
        hands in 1..6_usize,
    ) {
        let hands = NonZeroUsize::new(hands).unwrap();
        let mut state = KvState::new(retention(20));
        let mut version = 0;
        let mut told = (Taken::default(), Told::default());
        for (now, draws) in (0..).zip(heights) {
            let commands = stamped(draws, &mut version);
            let _outcomes = state
                .apply_apart(Deadline::from_millis(now), commands, hands, &mut told)
                .unwrap();
            state.forget_apart(hands, &mut told).unwrap();
            let grown = told.0.now.checked_sub(told.0.before);
            prop_assert_eq!(grown, u64::try_from(newest_bytes(&state)).ok());
        }
        let keys = told.1.keys.into_iter().filter(|(_, versions)| versions.is_some());
        prop_assert_eq!(keys.count(), usize::try_from(state.keys.count()).unwrap());
    }

    /// However many lanes there are, a state in memory, and one whose keys
    /// are in fields, comes to what it does without any.
    #[test]
    fn lanes_come_to_what_one_after_another_does(
        kept in prop_oneof![1..200_u64, Just(4096)],
        heights in proptest::collection::vec(
            (0..8_u64, proptest::collection::vec(draw(), 0..220), any::<bool>()),
            1..6,
        ),
        hands in 1..6_usize,
        taking in 1..4_000_u64,
    ) {
        let hands = NonZeroUsize::new(hands).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut serial = KvState::new(retention(kept));
        let mut other = serial.clone();
        let mut laned = KvStateOn::<Memory>::new(retention(kept));
        let mut fielded = KvStateOn::on(Fielded::new(dir.path()).unwrap().taking(taking), retention(kept));
        let (mut version, mut now) = (0, 0_u64);
        for (later, draws, gathers) in heights {
            now = now.checked_add(later).unwrap();
            let moment = Deadline::from_millis(now);
            let commands = stamped(draws, &mut version);
            let told = apply_both((&mut serial, &mut laned), moment, commands.clone(), hands);
            prop_assert!(apply_both((&mut other, &mut fielded), moment, commands, hands) == told);
            prop_assert_eq!(&laned, &serial);
            prop_assert_eq!(encoded(&laned), encoded(&serial));
            prop_assert_eq!(encoded(&fielded), encoded(&serial));
            assert_tallied(&fielded, &serial);
            if gathers && let Some(gathering) = fielded.gathering() {
                fielded.install(&gathering.write().unwrap()).unwrap();
            }
            // Every key that changed since the last layer is in this one.
            let shelved = fielded.shelving().unwrap().write().unwrap();
            fielded.shelved(&shelved);
            let apart = tempfile::tempdir().unwrap();
            for file in std::fs::read_dir(dir.path()).unwrap() {
                let file = file.unwrap();
                std::fs::hard_link(file.path(), apart.path().join(file.file_name())).unwrap();
            }
            let kept = Fielded::open(apart.path(), shelved.shelf(), &[], serial.version()).unwrap();
            prop_assert!(kept == fielded.keys, "as kept");
            fielded.tidy(&[shelved.shelf()]).unwrap();
        }
    }
}
