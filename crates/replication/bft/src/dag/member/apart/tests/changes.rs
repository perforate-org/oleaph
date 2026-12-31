//! What a member keeps of what each height changed.

use std::num::NonZeroUsize;
use std::path::Path;

use oleaph_consensus::History;
use oleaph_feed::{Act, Recorder};
use oleaph_storage::{Command, Deadline, Install, Recording, WriteBatch};
use tempfile::TempDir;

use super::*;
use crate::replica::fixture::controlled;

/// As many writes to a height as several threads share, and some more.
const MANY: u64 = 400;

/// A member that applies in up to `hands` threads, and keeps what changes in
/// `dir`.
fn member(dir: &Path, hands: usize) -> Holding {
    let _made = std::fs::create_dir_all(dir);
    let states = TempDir::new_in(dir).unwrap().keep();
    let ledger = controlled(Ledger::new(ShardState::default()));
    let ledger = ledger.in_threads(NonZeroUsize::new(hands).unwrap());
    let kept = Archive::new(Depot::open(states).unwrap(), None);
    let recorder = Recorder::at(dir.join("changes"));
    let config = Config::new(NodeId::new(1), key(1), vouchers());
    Holding::new(Runner::new(
        ledger,
        (kept, recorder),
        Consents::default(),
        config,
    ))
}

/// The height `number`, which does `commands`.
fn height(number: u64, commands: impl IntoIterator<Item = Command>) -> Load {
    let signed = commands.into_iter().zip(1_000_000_u64..);
    let signed = signed.map(|(command, expiry)| {
        let nonce = u8::try_from(number).unwrap();
        let command = command.encode().unwrap().payload().to_vec();
        order(&ingress(expiry, nonce, command))
    });
    Load::new((Height::new(number), Time::new(number)), signed)
}

fn put(key: u64, value: u64) -> Command {
    Command::Kv(WriteBatch::new().put(key.to_be_bytes(), value.to_be_bytes()))
}

/// Heights that ask for changes to be kept, write many keys, some of them
/// twice, and then one more of these.
fn heights() -> [Load; 4] {
    let many = (0..MANY).map(|write| put(write.rem_euclid(MANY - 9), write));
    [
        height(
            1,
            [Command::Install(Install::Recording(Recording::Changes))],
        ),
        height(2, many),
        height(3, [put(1, 9_999)]),
        height(4, []),
    ]
}

fn run(member: &Holding, loads: impl IntoIterator<Item = Load>) {
    for load in loads {
        let due = Due::new(load, Naming::Latest);
        let ran = member.run(due, None, |_by, _runner| {}, |_parted| {});
        assert!(ran.is_ok(), "{ran:?}");
    }
}

fn history(member: &Holding, after: u64) -> History {
    // The last height is closed: what comes next is later.
    let time = (moment(after), moment(1 << 20));
    member.changed(time, moment(4)).unwrap()
}

fn moment(number: u64) -> Deadline {
    crate::replica::moment(Time::new(number))
}

/// The keys and the values that `history` tells of, by height.
fn told(history: History) -> Vec<(u64, u64, u64)> {
    let History::Changed { changes, .. } = history else {
        panic!("changes are kept: {history:?}");
    };
    let number = |bytes: Vec<u8>| u64::from_be_bytes(bytes.try_into().unwrap());
    let entries = changes.entries.into_iter().flat_map(|entry| {
        let height = (1..5).find(|height| moment(*height) == entry.moment);
        entry.acts.into_iter().map(move |act| {
            let Act::Put { key, value, .. } = act else {
                panic!("only keys are written: {act:?}");
            };
            (height.unwrap(), number(key), number(value))
        })
    });
    entries.collect()
}

#[test]
fn members_that_run_a_height_in_other_ways_keep_the_same() {
    let dir = TempDir::new().unwrap();
    let [one, four] = [1, 4].map(|hands| member(&dir.path().join(hands.to_string()), hands));
    assert_eq!(history(&one, 0), History::Unkept);
    run(&one, heights());
    run(&four, heights());
    assert_eq!(history(&one, 1), history(&four, 1));
    let written = (0..MANY).map(|write| (2, write.rem_euclid(MANY - 9), write));
    let all: Vec<_> = written.chain([(3, 1, 9_999)]).collect();
    assert_eq!(told(history(&one, 1)), all, "in the order they came");
    assert_eq!(told(history(&one, 2)), [(3, 1, 9_999)]);
    assert_eq!(history(&one, 0), History::Forgotten(moment(1)));
}

#[test]
fn a_member_that_starts_again_keeps_each_change_once() {
    let dir = TempDir::new().unwrap();
    run(&member(dir.path(), 1), heights());
    let again = member(dir.path(), 1);
    run(&again, heights());
    assert_eq!(told(history(&again, 2)), [(3, 1, 9_999)]);
}
