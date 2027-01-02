//! Which states a member holds on to, and what it starts again from when
//! it stopped halfway to another.

use std::fs;
use std::path::Path;
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Path as Way;
use oleaph_wal::Options;

use super::super::STATES;
use super::super::archive::Lending;
use super::{
    BLOCKS, Message, Table, Told, change, change_in, checks, crossed, goes_on, keeping, open,
    plain, put, read, shedding, shown, unwritten,
};
use crate::checkpoint::{Height, Part, Tips};
use crate::dag::{CHECKED_FOR, Journal};
use crate::order::Order;
use crate::view::{Epoch, Time};

/// The files of the directory `from`, and those under it, as they are, in
/// `to`, which held others.
fn put_back(from: &Path, to: &Path) {
    if to.exists() {
        fs::remove_dir_all(to).unwrap();
    }
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            put_back(&entry.path(), &to);
        } else {
            let _bytes = fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// Stops the member at `seat`, has `change` what is on its disk, and starts
/// it again, with nothing but that.
fn disturbed(table: &mut Table, seat: usize, change: impl FnOnce(&Path)) {
    let node = table.members[seat].node().get();
    let spare = tempfile::tempdir().unwrap();
    let ledger = || keeping().every(crate::checkpoint::Interval::DEFAULT);
    let spare = open(&spare, node, &ledger(), table.shape);
    drop(std::mem::replace(&mut table.members[seat], spare).stop());
    change(table.dirs[seat].path());
    table.members[seat] = open(&table.dirs[seat], node, &ledger(), table.shape);
}

/// Forgets what shows the states in `dir` to others.
fn hide(dir: &Path) {
    for entry in fs::read_dir(dir.join(STATES)).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|kind| kind == "shown") {
            fs::remove_file(path).unwrap();
        }
    }
}

#[test]
fn a_member_that_stopped_before_it_settled_on_where_its_epoch_starts_does_so() {
    let mut table = Table::new();
    table.submit(0, change(1, &[1, 2, 3, 4]));
    table.carry();
    let ended = table.members[0].eras.since(Epoch::FIRST, 1).unwrap()[0].clone();
    assert_eq!(table.members[0].settled(), Some(ended.state().height()));
    disturbed(&mut table, 0, hide);
    let member = &table.members[0];
    assert_eq!(member.epoch(), Epoch::new(1));
    assert_eq!(member.settled(), Some(ended.state().height()));
    assert_eq!(member.shown(), Some(Message::Succeeded(Box::new(ended))));
}

#[test]
fn a_member_that_stopped_before_it_went_on_to_the_next_epoch_takes_its_state_again() {
    let (mut table, ended) = crossed(unwritten, 0);
    assert_eq!(table.leapt[3], Some(ended));
    // Its journal is as before it went on: the state it took is not where
    // its own epoch brought it.
    disturbed(&mut table, 3, |dir| {
        fs::remove_dir_all(dir.join(BLOCKS)).unwrap();
        drop(Journal::open(dir.join(BLOCKS), Options::default()).unwrap());
    });
    assert_eq!(table.members[3].epoch(), Epoch::FIRST);
    assert_eq!(table.ledger(3).0, Height::ZERO);
    assert_eq!(table.members[3].settled(), None);
    table.leapt[3] = None;
    table.succeeded[3] = None;
    table.tell(3, Told::Start);
    for _ in 0..8 {
        table.say();
    }
    assert_eq!(table.leapt[3], Some(ended));
    goes_on(&mut table, |_| unwritten());
}

#[test]
fn a_member_that_stopped_before_it_noted_the_state_it_took_starts_again_there() {
    let mut table = Table::shaped(keeping, shedding);
    table.cut = vec![4];
    for nonce in 1..=9 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    let before = tempfile::tempdir().unwrap();
    put_back(&table.dirs[3].path().join(BLOCKS), before.path());
    table.cut.clear();
    for _ in 0..6 {
        table.say();
    }
    let leapt = table.leapt[3].take().unwrap();
    disturbed(&mut table, 3, |dir| {
        put_back(before.path(), &dir.join(BLOCKS));
    });
    assert!(table.ledger(3).0 >= leapt);
    table.tell(3, Told::Start);
    for _ in 0..6 {
        table.say();
    }
    table.submit(3, put(20, "x", b"1"));
    table.carry();
    table.expire(&[0, 1, 2]);
    assert_eq!(table.leapt[3], None, "it took none anew");
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(read(&table, seat, "x"), Some(b"1".to_vec()), "seat {seat}");
    }
}

/// The blocks of the first epoch of `table` that were sent to the fourth
/// member and lost.
fn missed(table: &Table) -> Vec<(NodeId, Message)> {
    let lost = table.lost.iter().filter(|(_, to, _)| to.get() == 4);
    let lost = lost.map(|(from, _, message)| (*from, message.clone()));
    lost.filter(|sent| shown(sent).is_some()).collect()
}

//= docs/bft.md#start-a-committee
//# If the committee changed meanwhile, the member follows it to the new one first.
#[test]
fn a_member_that_lags_takes_no_block_once_its_committee_went_on() {
    let mut table = Table::new();
    table.cut = vec![4];
    let start = table.members[3].core.round();
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    let blocks = missed(&table);
    onward(&mut table, 1, &[1, 2, 3, 4]);
    // It was cut off for long: whoever has the keys that the others left
    // behind by now signs blocks as these are.
    let late = Time::new(table.clock).after(CHECKED_FOR);
    let late = late.after(CHECKED_FOR);
    let beat = table.members[3].beat(late).unwrap();
    for (from, block) in &blocks {
        let told = Told::Heard(*from, block.clone());
        let done = table.members[3].handle(late, told).unwrap();
        assert!(done.sends().is_empty(), "nor does it ask for more");
    }
    let core = &table.members[3].core;
    let mut signed = blocks.iter().filter_map(shown);
    assert!(signed.all(|block| core.vertex(block.header().id()).is_none()));
    // It asks the others, and none of them says that it stayed.
    let asks = beat.sends().iter();
    let asks: Vec<_> = asks
        .filter(|(_, message)| matches!(message, Message::Asks(..)))
        .cloned()
        .collect();
    assert_eq!(asks.len(), 3);
    for (to, ask) in asks {
        let seat = usize::try_from(to.get()).unwrap() - 1;
        let told = Told::Heard(NodeId::new(4), ask);
        let done = table.members[seat].handle(late, told).unwrap();
        assert!(!done.sends().iter().any(|(_, message)| checks(message)));
    }
    assert_eq!(table.members[3].core.round(), start);
    // How the epoch ended it learns all the same.
    table.clock = late.get();
    table.cut.clear();
    for _ in 0..6 {
        table.say();
    }
    assert_eq!(table.members[3].epoch(), Epoch::new(1));
    assert_eq!(table.ledger(3), table.ledger(0));
}

//= docs/bft.md#start-a-committee
//# A member that was away takes part again once a quorum of its committee has
//# confirmed that it still decides.
#[test]
fn a_member_takes_the_blocks_it_was_sent_once_its_committee_says_it_stayed() {
    let mut table = Table::new();
    table.cut = vec![4];
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    let blocks = missed(&table);
    table.members[3].staying.enter();
    let round = table.members[3].core.round();
    for (from, block) in blocks {
        table.tell(3, Told::Heard(from, block));
    }
    assert_eq!(table.members[3].core.round(), round, "it holds them back");
    table.cut.clear();
    table.check();
    assert!(table.members[3].core.round() > round);
}

/// Two that started one after the other know of each other at once.
#[test]
fn a_member_asks_back_whoever_asks_of_its_epoch_and_said_nothing_yet() {
    let mut table = Table::new();
    for seat in [0, 3] {
        table.members[seat].staying.enter();
    }
    let now = table.now();
    let _asks = table.members[0].beat(now).unwrap();
    let beat = table.members[3].beat(now).unwrap();
    let nonce = beat.sends().iter().find_map(|(_, message)| {
        let Message::Asks(_, nonce) = message else {
            return None;
        };
        Some(*nonce)
    });
    let mut asked_back = |from: u64, epoch: u64| {
        let ask = Message::Asks(Epoch::new(epoch), nonce.unwrap());
        let told = Told::Heard(NodeId::new(from), ask);
        let done = table.members[0].handle(now, told).unwrap();
        let sends = done.sends().iter();
        let asks = sends.filter(|(_, message)| matches!(message, Message::Asks(..)));
        asks.map(|(to, _)| to.get()).collect::<Vec<_>>()
    };
    assert_eq!(asked_back(4, 1), [0; 0], "of another epoch");
    assert_eq!(asked_back(9, 0), [0; 0], "no member");
    assert_eq!(asked_back(4, 0), [4]);
    assert_eq!(asked_back(4, 0), [0; 0], "once");
}

#[test]
fn a_member_says_what_it_holds_once_when_a_quorum_says_it_stayed() {
    let mut table = Table::new();
    for member in &mut table.members {
        member.staying.beat();
    }
    table.members[3].staying.enter();
    let now = table.now();
    let beat = table.members[3].beat(now).unwrap();
    let held = |sent: &[(NodeId, Message)]| {
        let holds = |(_, message): &&(NodeId, Message)| matches!(message, Message::Holds(..));
        sent.iter().filter(holds).count()
    };
    assert_eq!(held(beat.sends()), 0, "it takes no block yet");
    let asks = beat.sends().iter();
    let asks: Vec<_> = asks.filter(|(_, message)| checks(message)).collect();
    let mut said = Vec::new();
    for (to, ask) in asks {
        let seat = usize::try_from(to.get()).unwrap() - 1;
        let told = Told::Heard(NodeId::new(4), ask.clone());
        let answer = table.members[seat].handle(now, told).unwrap();
        let own = |(whom, _): &&(NodeId, Message)| whom.get() == 4;
        for (_, stay) in answer.sends().iter().filter(own) {
            let stays = Told::Heard(*to, stay.clone());
            let done = table.members[3].handle(now, stays).unwrap();
            said.push((held(done.sends()), done.sends().is_empty()));
        }
    }
    // One other is no quorum, and with a third it knew already.
    assert_eq!(said, [(0, true), (3, false), (0, true)]);
}

/// Has the first three members of `table` run a command each before and
/// after they go on to the epoch `epoch`, whose committee is `members`.
fn onward(table: &mut Table, epoch: u8, members: &[u64]) {
    let key = |step: u8| epoch.wrapping_mul(10).wrapping_add(step);
    let domain = table.members[0].vouchers().domain();
    // Each has the key it is to vote with there.
    for member in &mut table.members[..3] {
        let _key = member.keyring.upcoming().unwrap();
    }
    let made = Order::Change(change_in(domain, epoch.into(), members)).encode();
    let first = put(key(1), &key(1).to_string(), b"1");
    let last = put(key(2), &key(2).to_string(), b"1");
    for command in [first, made, last] {
        table.submit(0, command);
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    assert_eq!(table.members[0].epoch(), Epoch::new(epoch.into()));
}

#[test]
fn a_member_many_epochs_behind_goes_on_to_the_last_at_once() {
    for ledger in [unwritten, keeping] {
        let mut table = Table::of(ledger);
        table.cut = vec![4];
        for epoch in 1..=3 {
            onward(&mut table, epoch, &[1, 2, 3, 4]);
        }
        assert_eq!(table.members[3].epoch(), Epoch::FIRST);
        table.cut.clear();
        for _ in 0..10 {
            table.say();
        }
        assert_eq!(table.succeeded[3], Some(Epoch::new(3)));
        assert_eq!(table.members[3].epoch(), Epoch::new(3));
        assert_eq!(table.ledger(3), table.ledger(0));
        // It shows another as much as those that went through each.
        let since = |seat: usize| {
            table.members[seat]
                .eras
                .since(Epoch::FIRST, usize::MAX)
                .unwrap()
                .len()
        };
        assert_eq!(since(3), 3);
        // It posted no key to vote with there, and follows.
        table.submit(0, put(50, "x", b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
        for seat in 0..4 {
            assert_eq!(read(&table, seat, "x"), Some(b"1".to_vec()), "seat {seat}");
        }
    }
}

#[test]
fn a_member_the_next_committee_leaves_out_hands_its_state_over() {
    let mut table = Table::shaped(unwritten, plain);
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    table.submit(0, change(1, &[1, 2, 3, 5]));
    table.carry();
    let retired = Some(Epoch::new(1));
    assert_eq!(table.members[3].retired(), retired);
    // The one that takes its seat hears of no other that has the state.
    table.cut = vec![1, 2, 3];
    table.join();
    for _ in 0..4 {
        table.say();
    }
    for _ in 0..24 {
        let now = table.now();
        let done = table.members[4].beat(now).unwrap();
        table.took(4, &done);
        table.carry();
    }
    assert_eq!(table.succeeded[4], retired);
    assert_eq!(table.members[4].node(), NodeId::new(5));
    assert_eq!(read(&table, 4, "a"), Some(b"1".to_vec()));
}

/// Has the first member of `table` settle on another state, and returns its
/// height, and what its clock reads.
fn another(table: &mut Table) -> (Height, Time) {
    let before = table.members[0].settled();
    let height = table.members[0].applied().height().get();
    for nonce in height.saturating_mul(8).. {
        if table.members[0].settled() != before {
            break;
        }
        let nonce = u8::try_from(nonce).unwrap();
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    let member = &table.members[0];
    (member.settled().unwrap(), member.now)
}

#[test]
fn a_state_someone_takes_stays_until_nobody_does() {
    let mut table = Table::shaped(keeping, shedding);
    let hands = |table_of: &mut Table, height: Height, now: Time| {
        let part = Part::Keys(Way::TOP, Tips::default());
        let lending = &mut table_of.members[0].lending;
        let part = lending.part(NodeId::new(4), (height, part), now);
        part.is_some_and(|part| part.make().is_some())
    };
    let (first, _) = another(&mut table);
    let (second, began) = another(&mut table);
    assert!(!hands(&mut table, first, began), "nobody took it");
    assert!(hands(&mut table, second, began));
    // It settles on others meanwhile, and hands over both.
    let (third, _) = another(&mut table);
    let (fourth, at) = another(&mut table);
    assert!(hands(&mut table, second, at), "someone takes it");
    assert!(!hands(&mut table, third, at), "nobody took it");
    assert!(hands(&mut table, fourth, at));
    // Once nobody asks for a while, it lets go of the one before.
    let later = at.after(Duration::from_secs(30));
    assert_eq!(table.members[0].lending.passes(None, later), None);
    assert!(hands(&mut table, second, at), "just as long");
    let late = later.after(Duration::from_nanos(1));
    let _passed = table.members[0].lending.passes(None, late);
    assert!(!hands(&mut table, second, at), "nobody takes it");
    assert!(hands(&mut table, fourth, at), "the one it settled on stays");
}

#[test]
fn a_state_goes_after_so_many_others_though_someone_takes_it() {
    let mut table = Table::shaped(keeping, shedding);
    for nonce in 1..=9 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    let offered = table.members[0].lending.offered().cloned();
    let height = table.members[0].settled().unwrap();
    let mut lending = Lending::new(offered);
    let lasted = (0..100).take_while(|_| {
        let part = lending.part(NodeId::new(4), (height, Part::Manifest), Time::ZERO);
        lending.settle(None, Time::ZERO);
        part.is_some()
    });
    assert_eq!(lasted.count(), 64);
}

#[test]
fn the_blocks_after_a_state_someone_takes_stay_for_a_while() {
    let mut table = Table::shaped(keeping, shedding);
    // It knows of a height for as long as it holds the blocks up to that.
    let holds = |table_of: &Table, height| table_of.members[0].core.base(height).is_some();
    let (first, _) = another(&mut table);
    assert!(!holds(&table, first));
    let (second, began) = another(&mut table);
    assert!(!holds(&table, second), "nobody took the one before");
    let lending = &mut table.members[0].lending;
    assert!(
        lending
            .part(NodeId::new(4), (second, Part::Manifest), began)
            .is_some()
    );
    let (third, _) = another(&mut table);
    let (last, at) = another(&mut table);
    for height in [third, last] {
        assert!(holds(&table, height), "whoever took it goes on");
    }
    // Whoever has the state asks for more of the blocks after it.
    let more = Told::Heard(NodeId::new(4), Message::more(&table.members[0].core));
    let asked = at.after(Duration::from_secs(25));
    assert!(table.members[0].handle(asked, more).is_ok());
    let mut beat = |secs| {
        let now = at.after(Duration::from_secs(secs));
        assert!(table.members[0].beat(now).is_ok());
        [third, last].map(|height| holds(&table, height))
    };
    assert_eq!(beat(50), [true, true], "it still goes on");
    // After one beat so late it finds that its node stood still.
    let _still = beat(60);
    assert_eq!(beat(60), [false, false], "nobody takes it");
}

#[test]
fn the_blocks_after_a_state_someone_takes_go_after_so_many_others() {
    let mut table = Table::shaped(keeping, shedding);
    let (height, _) = another(&mut table);
    let mut lending = Lending::new(table.members[0].lending.offered().cloned());
    assert_eq!(
        lending.passes(Some(height), Time::ZERO),
        Some(height),
        "nobody takes it"
    );
    assert_eq!(lending.passes(None, Time::ZERO), None, "it said so");
    assert!(
        lending
            .part(NodeId::new(4), (height, Part::Manifest), Time::ZERO)
            .is_some()
    );
    let mut kept = 0;
    let passed = loop {
        lending.settle(None, Time::ZERO);
        let next = Height::new(height.get() + kept + 1);
        if let Some(passed) = lending.passes(Some(next), Time::ZERO) {
            break passed;
        }
        kept += 1;
    };
    assert_eq!((kept, passed.get()), (7, height.get() + 8));
}

#[test]
fn whoever_goes_on_with_the_blocks_after_the_last_state_takes_that() {
    let mut table = Table::shaped(keeping, shedding);
    let (height, _) = another(&mut table);
    let offered = table.members[0].lending.offered().cloned();
    let at = |secs| Time::ZERO.after(Duration::from_secs(secs));
    let keeps_blocks = |is_taken: bool| {
        let mut lending = Lending::new(offered.clone());
        if is_taken {
            let _part = lending.part(NodeId::new(4), (height, Part::Manifest), at(0));
        }
        lending.goes_on(at(20));
        lending.settle(None, at(40));
        lending.passes(Some(height), at(40)).is_none()
    };
    assert!(keeps_blocks(true));
    assert!(!keeps_blocks(false), "nobody took the state");
}
