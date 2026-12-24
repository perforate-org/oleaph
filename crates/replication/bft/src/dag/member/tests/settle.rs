//! Which states a member holds on to, and what it starts again from when
//! it stopped halfway to another.

use std::fs;
use std::path::Path;

use oleaph_consensus::NodeId;

use super::super::STATES;
use super::{
    BLOCKS, Message, Table, Told, change, change_in, crossed, goes_on, keeping, open, plain, put,
    read, shedding, unwritten,
};
use crate::checkpoint::Height;
use crate::order::Order;
use crate::view::Epoch;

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
    let spare = open(&spare, node, ledger(), table.shape);
    drop(std::mem::replace(&mut table.members[seat], spare).stop());
    change(table.dirs[seat].path());
    table.members[seat] = open(&table.dirs[seat], node, ledger(), table.shape);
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
    assert_eq!(
        table.members[0].depot.settled(),
        Some(ended.state().height())
    );
    disturbed(&mut table, 0, hide);
    let member = &table.members[0];
    assert_eq!(member.epoch(), Epoch::new(1));
    assert_eq!(member.depot.settled(), Some(ended.state().height()));
    assert_eq!(member.shown, Some(Message::Succeeded(Box::new(ended))));
}

#[test]
fn a_member_that_stopped_before_it_went_on_to_the_next_epoch_takes_its_state_again() {
    let (mut table, ended) = crossed(unwritten, 0);
    assert_eq!(table.leapt[3], Some(ended));
    // Its journal is as before it went on: the state it took is not where
    // its own epoch brought it.
    disturbed(&mut table, 3, |dir| {
        fs::remove_dir_all(dir.join(BLOCKS)).unwrap();
    });
    assert_eq!(table.members[3].epoch(), Epoch::FIRST);
    assert_eq!(table.ledger(3).0, Height::ZERO);
    assert_eq!(table.members[3].depot.settled(), None);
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
