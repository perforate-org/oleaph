//! Calls that ran before their turn, and apply beside others.

use std::collections::BTreeMap;
use std::num::{NonZeroU8, NonZeroUsize};

use proptest::prelude::*;

use super::interpreting;
use crate::across::Deadline;
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::body::{Chance, Random};
use crate::command::call::Call;
use crate::command::install::{Curb, Install};
use crate::command::kept::usage::Spent;
use crate::command::script::graphing::Graphless;
use crate::command::txn::WriteBatch;
use crate::outcome::{Interpreted, Outcome};
use crate::span::{Span, Spans};
use crate::state::{Coming, KvState, Memory, Noted, Notes, Tried};
use crate::version::Version;

const NOW: Deadline = Deadline::from_nanos(9);

/// Apps, whose areas lie far apart, and what a call of each does: some reach
/// for keys that all may, and some fail.
const APPS: [(&str, &str); 11] = [
    ("cart", "get a\nconfig a\nconfig b"),
    ("shop", "get a\nconfig c"),
    ("zoo", "get a"),
    ("a", "read far/a\nput far/a 2\nput far/x 1"),
    ("b", "read far/x\nput far/m 3\nconfig a"),
    ("c", "read far/m\nread far/z"),
    ("d", "put far/b 1\nput far/n 2\nput far/z 3"),
    ("e", "read far/b\nput far/b 2"),
    ("f", "put far/c 1\nnonsense"),
    ("g", "put far/zz 4"),
    ("h", "burn 7"),
];

/// What was told of each key last, and how often of anything else.
#[derive(Debug, Default, PartialEq, Eq)]
struct Told {
    keys: BTreeMap<Vec<u8>, String>,
    others: BTreeMap<String, usize>,
}

impl Notes for Told {
    fn note(&mut self, noted: Noted<'_>) {
        let told = format!("{noted:?}");
        if let Noted::Key(key, _) = noted {
            let _before = self.keys.insert(key.to_vec(), told);
        } else {
            let times = self.others.entry(told).or_default();
            *times = times.saturating_add(1);
        }
    }

    fn join(&mut self, mut later: Self) {
        self.keys.append(&mut later.keys);
        for (told, often) in later.others {
            let times = self.others.entry(told).or_default();
            *times = times.saturating_add(often);
        }
    }
}

/// The call of the `nth` app, given `arg`.
fn call(nth: usize, arg: u8) -> Call {
    let (app, _) = APPS.get(nth).unwrap();
    let (app, area) = (app.parse().unwrap(), vec![Vec::new()]);
    Call::app(app, Vec::new(), area, vec![vec![arg]])
        .with_shared(vec![b"far/".to_vec()])
        .told_apart([1; 16])
}

/// A shard that runs all of those.
fn shard() -> KvState {
    interpreting();
    let mut state = KvState::default();
    for (app, body) in APPS {
        let app: AppName = app.parse().unwrap();
        let grants = Install::Grants {
            app: app.clone(),
            grants: "write:far/".parse().unwrap(),
        };
        let body = body.as_bytes().to_vec();
        let _app = turn(&mut state, Command::Install(Install::App { app, body }));
        let _granted = turn(&mut state, Command::Install(grants));
    }
    state
}

fn next(state: &KvState) -> Version {
    Version::new(state.version().get().checked_add(1).unwrap())
}

/// Applies `command` in its turn.
fn turn(state: &mut KvState, command: Command) -> Outcome {
    let stamp = (next(state), NOW);
    let outcome = state.apply_tried(stamp, (command, None, Chance::Call), &mut Graphless, |_| {});
    outcome.unwrap_or_else(|never| match never {})
}

fn put(key: &str) -> Command {
    Command::Kv(WriteBatch::new().put(key, "9"))
}

/// `commands`, each at a version and with what it came to before its turn, if
/// it is a call: run one after another.
fn tried(state: &KvState, commands: Vec<Command>) -> Vec<(Version, Command, Option<Tried>)> {
    let (trials, held) = (state.trials((NOW, Chance::Call)), Spans::from(Span::FULL));
    let versions = (next(state).get()..).map(Version::new);
    let each = versions.zip(commands).map(|(version, command)| {
        let tried = command.call().map(|call| {
            let tried = trials.try_call(call, &held).unwrap();
            assert!(state.may_apart(call, (&tried, Chance::Call)));
            tried
        });
        (version, command, tried)
    });
    each.collect()
}

/// What becomes of `commands` side by side, if none strays: then it is what
/// does one after another.
fn apart(state: &mut KvState, commands: Vec<Command>, hands: u8) -> Option<Vec<Outcome>> {
    let all = tried(state, commands);
    let before = state.clone();
    let mut in_turn = state.clone();
    let (mut told, mut expected) = (Told::default(), Told::default());
    let came = all.iter().map(|(version, command, _)| {
        let noted = |noted: Noted<'_>| expected.note(noted);
        let one = (command.clone(), None, Chance::Call);
        let outcome = in_turn.apply_tried((*version, NOW), one, &mut Graphless, noted);
        outcome.unwrap_or_else(|never| match never {})
    });
    let came: Vec<_> = came.collect();
    let coming = all.into_iter().map(|(version, command, tried)| {
        let coming = tried.map_or(Coming::Command(command), |tried| {
            Coming::Tried(tried.into())
        });
        (version, coming)
    });
    let hands = NonZeroUsize::from(NonZeroU8::new(hands).unwrap_or(NonZeroU8::MIN));
    let applied = state.apply_tried_apart(NOW, coming.collect(), hands, &mut told);
    let applied = applied.unwrap_or_else(|never| match never {});
    let (same, notes) = if applied.is_some() {
        (&in_turn, expected)
    } else {
        (&before, Told::default())
    };
    assert_eq!(told, notes);
    let outcomes = applied.as_ref().unwrap_or(&came);
    assert_eq!(outcomes, &came);
    assert_eq!(state, same);
    assert_eq!(encoded(state), encoded(same));
    for at in ["app/cart/b", "app/f", "far/m"] {
        let halves = [&*state, same].map(|whole| {
            let mut left = whole.clone();
            let right = left.split_off(at.as_bytes(), Memory::default()).unwrap();
            [spent(&left), spent(&right)]
        });
        let [own, others] = halves;
        assert_eq!(own, others, "parted at {at}");
    }
    assert_eq!(spent(state), spent(same));
    applied
}

/// What each app spent on `state`.
fn spent(state: &KvState) -> Vec<(AppName, Spent)> {
    let each = state.usage();
    each.map(|(app, spent)| (app.clone(), spent)).collect()
}

/// What `state` is written as, and what it keeps beside that.
fn encoded(state: &KvState) -> Vec<u8> {
    let mut out = Vec::new();
    state.encode(&mut out).unwrap();
    out
}

#[test]
fn calls_of_keys_far_apart_apply_beside_each_other() {
    let mut state = shard();
    let every = APPS.len();
    for hands in [1, 2, 4] {
        let commands = (0..every.checked_mul(4).unwrap()).map(|at| {
            let nth = at.checked_rem(every).unwrap();
            Command::Call(call(nth, u8::try_from(at).unwrap()))
        });
        assert!(apart(&mut state, commands.collect(), hands).is_some());
    }
    assert_eq!(
        state.get(b"far/m").unwrap().as_deref(),
        Some(b"3".as_slice())
    );
}

#[test]
fn none_applies_where_one_strays() {
    let mut state = shard();
    let reads = || Command::Call(call(4, 0));
    let mut commands: Vec<_> = (0..12).map(|_| reads()).collect();
    assert!(apart(&mut state, commands.clone(), 2).is_some());
    commands.insert(6, put("far/y"));
    assert!(apart(&mut state, commands.clone(), 2).is_some());
    // It would find what this wrote.
    commands.insert(6, put("far/x"));
    for hands in [1, 2] {
        assert_eq!(apart(&mut state, commands.clone(), hands), None);
    }
}

#[test]
fn a_call_that_only_reads_names_the_version_before_it() {
    let mut state = shard();
    let reads = Command::Call(call(5, 0));
    let commands = (0..12).flat_map(|_| [reads.clone(), put("far/q")]);
    let before = state.version();
    let outcomes = apart(&mut state, commands.collect(), 2).unwrap();
    let Some(Outcome::Called { at, reply, .. }) = outcomes.first() else {
        panic!("{outcomes:?}");
    };
    assert_eq!(at.version(), before);
    assert_eq!(*reply, Interpreted::Replied(b"".to_vec()));
}

#[test]
fn a_call_of_an_app_that_is_not_to_spend_more_waits_for_its_turn() {
    let mut state = shard();
    let calls = [call(0, 0), call(1, 0)];
    let commands = calls.iter().cloned().map(Command::Call).collect();
    let tries = tried(&state, commands);
    let curb = Install::Curb {
        app: "cart".parse().unwrap(),
        curb: Curb::Full,
    };
    let _curbed = turn(&mut state, Command::Install(curb));
    let may = calls.iter().zip(&tries);
    let may = may
        .map(|(call, (.., tried))| state.may_apart(call, (tried.as_ref().unwrap(), Chance::Call)));
    assert_eq!(may.collect::<Vec<_>>(), [false, true]);
    let [cart, shop] = &calls;
    let of_cart = tries.first().and_then(|(.., tried)| tried.as_ref());
    assert!(
        !shard().may_apart(shop, (of_cart.unwrap(), Chance::Call)),
        "another call"
    );
    assert!(shard().may_apart(cart, (of_cart.unwrap(), Chance::Call)));
}

#[test]
fn a_call_that_drew_of_another_chance_than_it_is_to_waits_for_its_turn() {
    let mut state = shard();
    let (cart, held) = (call(0, 0), Spans::from(Span::FULL));
    let [of, other] = [1, 2].map(|drawn| Chance::Drawn([drawn; 32]));
    let tried = state.trials((NOW, of)).try_call(&cart, &held).unwrap();
    let may = [of, other, Chance::Missing, Chance::Call];
    let may = may.map(|chance| state.may_apart(&cart, (&tried, chance)));
    assert_eq!(may, [true, false, false, false]);

    let stamp = (next(&state), NOW);
    let mut in_turn = state.clone();
    let one = (Command::Call(cart), None, of);
    let outcome = in_turn.apply_tried(stamp, one, &mut Graphless, |_| {});
    let coming = vec![(stamp.0, Coming::Tried(tried.into()))];
    let mut told = Told::default();
    let applied = state.apply_tried_apart(NOW, coming, NonZeroUsize::MIN, &mut told);
    assert_eq!(applied.unwrap(), Some(vec![outcome.unwrap()]));
    assert_eq!(state, in_turn);
}

#[test]
fn a_call_that_was_given_what_it_draws_of_waits_for_its_turn() {
    let (state, held) = (shard(), Spans::from(Span::FULL));
    let given = call(0, 0).drawing(Some(Random::Given([7; 32])));
    let tried = state.trials((NOW, Chance::Missing)).try_call(&given, &held);
    let tried = tried.expect("it runs ahead");
    assert!(!state.may_apart(&given, (&tried, Chance::Missing)));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    #[test]
    fn calls_beside_others_come_to_what_one_after_another_does(
        heights in prop::collection::vec(
            prop::collection::vec((0..13_usize, any::<u8>()), 0..60),
            1..4,
        ),
        hands in 1..6_u8,
    ) {
        let mut state = shard();
        let every = APPS.len();
        for height in heights {
            let commands = height.into_iter().map(|(nth, arg)| {
                if nth < every {
                    Command::Call(call(nth, arg))
                } else if arg < 250 {
                    put(["far/d", "far/r"].get(nth.saturating_sub(every)).unwrap())
                } else {
                    put("far/x")
                }
            });
            let _applied = apart(&mut state, commands.collect(), hands);
        }
    }
}
