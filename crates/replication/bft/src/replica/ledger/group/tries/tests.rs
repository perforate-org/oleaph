//! Calls that run before their turn come to what they do in it.

use std::num::NonZeroUsize;

use oleaph_shard::Applied;
use oleaph_storage::{Call, Command, Install, Interpreted, Outcome, WriteBatch};
use proptest::prelude::*;

use super::{FEW, Hurry, turns};
use crate::fixture::{tick, vouchers};
use crate::order::Docket;
use crate::replica::Ledger;
use crate::replica::ledger::group::Trying as _;
use crate::replica::ledger::tests::rehearsals::rehearsed;
use crate::replica::rules::calls::HEIGHT_FUEL;
use crate::replica::rules::fixture::{DRAWS, installed, runs, shop, with_value};
use crate::view::Time;
use crate::{Annals, Settled};

/// Has the app add to each of the keys `adds`, where it says it touches
/// `declares`, once it burned `burns`.
fn adding(declares: &[&str], (burns, adds): (u64, &[&str])) -> Call {
    let words = |words: &[&str]| words.iter().map(|word| word.as_bytes().to_vec()).collect();
    let mut args: Vec<Vec<u8>> = words(adds);
    args.insert(0, burns.to_string().into_bytes());
    Call::app(shop(), b"adds".to_vec(), words(declares), args)
}

/// One that says what it touches, as the app counts its runs by `id`.
fn add(id: &str, keys: &[&str]) -> Command {
    let all: Vec<&str> = [&[id], keys].concat();
    Command::Call(adding(&all, (0, &all)))
}

fn threads(hands: usize) -> Ledger {
    installed().in_threads(NonZeroUsize::new(hands).unwrap())
}

/// How many of `commands` run before their turn on `ledger`.
fn tried(ledger: &Ledger, commands: Vec<Command>) -> usize {
    let block = tick(1, commands);
    let dockets: Vec<Docket> = block
        .commands()
        .map(|order| Docket::new(order.to_vec()))
        .collect();
    let dockets: Vec<&Docket> = dockets.iter().collect();
    let tries = ledger.try_calls((Time::new(1), &dockets));
    tries.tried.len()
}

/// What each of `commands` replied in the next height of `ledger`.
fn replies(ledger: &mut Ledger, nonce: u8, commands: Vec<Command>) -> Vec<Vec<u8>> {
    let settled = ledger.apply(&tick(nonce, commands), &vouchers());
    let replies = settled.into_iter().map(|settled| {
        let Settled::Applied(Applied::Data(Outcome::Called { reply, .. })) = settled else {
            panic!("{settled:?}");
        };
        let Interpreted::Replied(reply) = reply else {
            panic!("{reply:?}");
        };
        reply
    });
    replies.collect()
}

/// Whether a call `settled` as one that replied what is `expected`.
fn replied(settled: &Settled, expected: &[u8]) -> bool {
    matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Called { reply: Interpreted::Replied(reply), .. }))
            if reply == expected
    )
}

#[test]
fn calls_wait_for_those_that_declare_what_they_do() {
    let beside = |declared: &[&[&str]]| {
        let calls: Vec<Call> = declared.iter().map(|keys| adding(keys, (0, &[]))).collect();
        turns(calls.iter()).beside()
    };
    assert_eq!(beside(&[]), 0);
    assert_eq!(beside(&[&["a"], &["b"], &["c"]]), 2, "each alone");
    assert_eq!(beside(&[&["a"], &["a"], &["a"]]), 0, "one after another");
    assert_eq!(beside(&[&["a", "b"], &["b", "c"], &["c", "d"]]), 0);
    assert_eq!(beside(&[&["b", "a"], &["c", "d"], &["b", "d"]]), 1);
    assert_eq!(
        beside(&[&["a"], &["ab"], &["ac"], &["b"]]),
        1,
        "in a prefix"
    );
    assert_eq!(beside(&[&["ac"], &["ab"], &["a"], &["b"]]), 1);
    assert_eq!(beside(&[&["a"], &[], &["b"]]), 0, "every key of the app");
}

/// The ids `name` numbers, enough of them to wake a thread for.
fn ids(name: &str) -> Vec<String> {
    (0..=FEW)
        .map(|number| format!("{name}-{number:02}"))
        .collect()
}

fn adds(ids: &[String]) -> Vec<Command> {
    ids.iter().map(|id| add(id, &[])).collect()
}

#[test]
fn calls_that_meet_nowhere_run_once_before_their_turn() {
    let ids = ids("once");
    let ran = || ids.iter().map(|id| runs(id)).collect::<Vec<_>>();
    assert_eq!(tried(&threads(2), adds(&ids)), ids.len());
    assert_eq!(ran(), vec![1; ids.len()]);
    let replied = replies(&mut threads(2), 1, adds(&ids));
    assert_eq!(replied, vec![b"1 "; ids.len()]);
    assert_eq!(ran(), vec![2; ids.len()], "none ran again in its turn");
}

#[test]
fn calls_that_ran_before_their_turn_draw_of_the_value_of_their_height() {
    let draws = ids("draws").into_iter().map(|id| {
        let declared = vec![id.into_bytes()];
        Command::Call(Call::app(shop(), b"lottery".to_vec(), declared, Vec::new()))
    });
    let draws: Vec<Command> = draws.collect();
    let (app, body) = (shop(), DRAWS.to_vec());
    let install = Command::Install(Install::App { app, body });
    let kept = |hands: usize| {
        let mut ledger = threads(hands).dealt(&vouchers());
        let _installed = ledger.apply(&tick(1, vec![install.clone()]), &vouchers());
        for (nonce, value) in [(2, 7), (3, 8)] {
            let settled = with_value(&mut ledger, &tick(nonce, draws.clone()), value);
            assert!(settled.iter().all(|each| replied(each, &[value; 32])));
        }
        ledger.kv().clone()
    };
    let ran = || runs("app/shop/lottery");
    let beside = kept(3);
    assert_eq!(ran(), draws.len() * 2, "none ran again in its turn");
    assert_eq!(beside, kept(1));
}

#[test]
fn calls_that_meet_find_what_those_before_left() {
    let mut commands = adds(&ids("meet"));
    let alone = commands.len();
    commands.extend(["meet-a", "meet-b"].map(|id| add(id, &["meet-03"])));
    let mut ledger = threads(3);
    let met = replies(&mut ledger, 1, commands).split_off(alone);
    assert_eq!(met, [b"1 2 ".as_slice(), b"1 3 "]);
    assert_eq!(["meet-03", "meet-a", "meet-b"].map(runs), [1; 3]);
}

#[test]
fn threads_beside_a_height_wake_for_fewer_calls() {
    let hands = |hurry: Hurry, most: usize, beside: usize| {
        let most = NonZeroUsize::new(most).unwrap();
        hurry.hands(most, beside).map(NonZeroUsize::get)
    };
    let now = [0, 31, 32, 64, 500].map(|beside| hands(Hurry::Now, 4, beside));
    assert_eq!(now, [None, None, Some(2), Some(3), Some(4)]);
    let later = [0, 7, 8, 12, 500].map(|beside| hands(Hurry::Later, 4, beside));
    assert_eq!(later, [Some(1), Some(1), Some(2), Some(3), Some(3)]);
    assert_eq!(hands(Hurry::Later, 1, 500), None, "no other");
}

#[test]
fn threads_wake_for_enough_calls_alone() {
    let calls = adds(&ids("few"));
    let fewer = calls.iter().skip(1).cloned().collect();
    assert_eq!(tried(&threads(2), fewer), 0, "one row, and too few");
    assert_eq!(
        tried(&threads(1), calls.clone()),
        0,
        "no thread but its own"
    );
    assert_eq!(tried(&threads(2), calls.clone()), calls.len());
}

#[test]
fn only_calls_their_sender_may_make_run_before() {
    let mut commands = adds(&ids("may"));
    let own = commands.len();
    let shard = oleaph_storage::Caller::Shard;
    commands.push(Command::Call(adding(&["other"], (0, &["other"])).by(shard)));
    commands.push(Command::Kv(WriteBatch::new().put("k", "v")));
    let mut ledger = threads(2);
    assert_eq!(tried(&ledger, commands.clone()), own);
    let _settled = ledger.apply(&tick(1, commands.clone()), &vouchers());
    assert_eq!(tried(&ledger, commands), 0, "each is taken once");
}

#[test]
fn calls_run_before_as_far_as_a_height_may_burn() {
    let ids = ids("fuel");
    let burning = |fuel: u64| {
        let burn = |id: &String| Command::Call(adding(&[id], (fuel, &[id])));
        ids.iter().map(burn).collect::<Vec<_>>()
    };
    let ledger = threads(2);
    // Those that start as the first still runs are a thread each.
    assert!((1..=2).contains(&tried(&ledger, burning(HEIGHT_FUEL))));
    let fits = HEIGHT_FUEL >> 6;
    assert_eq!(tried(&ledger, burning(fits)), ids.len());
}

#[test]
fn calls_run_once_while_the_height_before_theirs_applies() {
    let [first, second] = ["soon-a", "soon-b"].map(ids);
    let heights = [adds(&first), adds(&second)];
    let ticks = [1, 85].into_iter().zip(heights);
    let ticks = ticks.map(|(nonce, asks)| tick(nonce, asks));
    let ran = rehearsed(&threads(4), &ticks.collect::<Vec<_>>());
    assert_eq!(ran.len(), 2);
    let runs: Vec<_> = first.iter().chain(&second).map(|id| runs(id)).collect();
    assert_eq!(runs, vec![1; runs.len()]);
}

#[test]
fn calls_find_what_the_height_before_theirs_is_to_write() {
    let ids = ids("chain");
    let heights = [1, 41, 81, 121, 161].map(|nonce| tick(nonce, adds(&ids)));
    let mut ledger = threads(4);
    for ran in rehearsed(&ledger, &heights) {
        let _settled = ran.adopted_by(&mut ledger).unwrap();
    }
    let ran: Vec<_> = ids.iter().map(|id| runs(id)).collect();
    assert_eq!(ran, vec![5; ids.len()], "none ran again in its turn");
    assert_eq!(
        replies(&mut ledger, 201, adds(&ids)),
        vec![b"6 "; ids.len()]
    );
}

/// What one ingress asks: which keys to add to, of which it declares the
/// first or all, or to write beside the app's keys.
type Ask = (Vec<usize>, u8);

/// Two that begin alike among many.
const KEYS: [&str; 24] = [
    "a", "ab", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
    "s", "t", "u", "v", "w",
];

fn command((keys, how): &Ask) -> Command {
    let keys: Vec<&str> = keys
        .iter()
        .filter_map(|key| KEYS.get(*key).copied())
        .collect();
    match how {
        0..10 => Command::Kv(WriteBatch::new().put("beside", keys.concat())),
        10..20 => Command::Call(adding(keys.get(..1).unwrap_or(&[]), (0, &keys))),
        20 => Command::Call(adding(&[], (0, &keys))),
        21..23 => Command::Call(adding(&keys, (HEIGHT_FUEL >> 2, &keys))),
        _ => Command::Call(adding(&keys, (7, &keys))),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    #[test]
    fn threads_come_to_what_one_after_another_does(
        heights in proptest::collection::vec(
            proptest::collection::vec(
                (proptest::collection::vec(0..KEYS.len(), 1..3), 0..200_u8),
                0..84,
            ),
            1..4,
        ),
    ) {
        let [mut one, mut four] = [threads(1), threads(4)];
        for (nonce, asks) in (1..).step_by(84).zip(&heights) {
            let block = tick(nonce, asks.iter().map(command).collect());
            prop_assert_eq!(one.apply(&block, &vouchers()), four.apply(&block, &vouchers()));
            prop_assert_eq!(one.attested(), four.attested());
            prop_assert_eq!(one.burned(), four.burned());
            let annals = Annals::default();
            let [same, own] = [&one, &four].map(|ledger| {
                ledger.clone().checkpoint_from(&annals, &[]).unwrap()
            });
            prop_assert_eq!(same.milestone(), own.milestone());
        }
        // The same heights, each beside the calls of the one after it.
        let mut beside = threads(4);
        let ticks = (1..).step_by(84).zip(&heights);
        let ticks = ticks.map(|(nonce, asks)| tick(nonce, asks.iter().map(command).collect()));
        for ran in rehearsed(&beside, &ticks.collect::<Vec<_>>()) {
            prop_assert!(ran.adopted_by(&mut beside).unwrap().is_some());
        }
        beside.name().unwrap();
        prop_assert_eq!(beside.attested(), one.attested());
    }
}
