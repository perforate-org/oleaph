//! What a member tells of its heights gives its ledger again.

use std::num::NonZeroU64;
use std::time::Duration;

use oleaph_codec::Reader;
use oleaph_shard::ShardState;
use oleaph_storage::{KvState, Retention};

use super::{Table, keeping, put, unwritten};
use crate::checkpoint::{Height, Milestone};
use crate::dag::{Certificate, Lineage, Passed, Replay, Settling, Unfounded};
use crate::fixture::{change_to, vouchers};
use crate::order::Order;
use crate::rejection::Rejection;
use crate::replica::Ledger;
use crate::view::Epoch;

/// What the member at `seat` told of its heights, as a record keeps it.
fn record(table: &Table, seat: usize) -> Vec<Passed> {
    let passed = table.settled[seat].iter().map(Settling::passed);
    let kept = passed.map(|passed| {
        let mut bytes = Vec::new();
        passed.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        let read = Passed::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(read, passed, "it reads back");
        read
    });
    kept.collect()
}

/// A certificate of the ledger at `height`.
fn word(table: &Table, height: Height) -> &Certificate {
    let of = |word: &&Certificate| word.applied().height() == height;
    table.words.iter().find(of).unwrap()
}

/// Writes `count` keys, a height each.
fn write(table: &mut Table, count: u8) {
    for nonce in 1..=count {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
}

fn replay(ledger: Ledger) -> Replay {
    Replay::new(ledger, Lineage::new(vouchers()))
}

#[test]
fn a_record_gives_each_state_the_committee_signed() {
    let mut table = Table::of(keeping);
    write(&mut table, 7);
    let record = record(&table, 1);
    let mut replay = replay(keeping());
    let mut shown = 0;
    for passed in &record {
        replay.pass(passed).unwrap();
        let of = |word: &&Certificate| word.applied().height() == passed.height();
        if let Some(word) = table.words.iter().find(of) {
            replay.show(word).unwrap();
            shown += 1;
        }
    }
    assert!(shown >= 2, "{shown}");
    assert_eq!(replay.ledger().height(), Height::new(7));
    let ledger = table.members[0].ledger();
    assert_eq!(replay.ledger().attested(), ledger.attested());
}

/// The state the member at seat 0 kept last, and the heights after it.
fn halfway(table: &mut Table) -> (Milestone, Vec<u8>, Vec<Passed>) {
    let (height, encoded) = table.members[0].depot.newest().unwrap().unwrap();
    let mut record = record(table, 0);
    let state = record.iter().find(|passed| passed.height() == height);
    let state = state.and_then(Passed::kept).unwrap();
    record.retain(|passed| passed.height() > height);
    (state, encoded, record)
}

#[test]
fn a_record_plays_on_from_a_state_the_shard_kept() {
    let mut table = Table::of(keeping);
    write(&mut table, 7);
    let (state, encoded, later) = halfway(&mut table);
    let mut replay = replay(keeping());
    replay.leap(state, &encoded).unwrap();
    assert_eq!(state.height(), Height::new(6));
    let loose = Err(Unfounded::Loose(6));
    let early = word(&table, Height::new(6));
    assert_eq!(replay.show(early), loose, "it names the one kept before");
    for passed in &later {
        replay.pass(passed).unwrap();
    }
    replay.show(word(&table, Height::new(7))).unwrap();

    // A state that is not the one named is none to start from.
    let mut other = Replay::new(keeping(), Lineage::new(vouchers()));
    let named = Milestone::new(Height::new(5), state.root());
    assert!(other.leap(named, b"garbage").is_err());
}

#[test]
fn a_record_that_was_tampered_with_shows() {
    let mut table = Table::of(unwritten);
    write(&mut table, 3);
    let record = record(&table, 0);
    let [first, second, third] = record.as_slice() else {
        panic!("a height each");
    };
    let word = word(&table, Height::new(3));

    let mut skipping = replay(unwritten());
    skipping.pass(first).unwrap();
    let astray = Unfounded::Astray {
        height: 3,
        after: 1,
    };
    assert_eq!(skipping.pass(third), Err(astray), "a height left out");
    let elsewhere = Unfounded::Elsewhere {
        certified: 3,
        height: 1,
    };
    assert_eq!(skipping.show(word), Err(elsewhere), "of another height");

    // The second height without its command, and at another time.
    let place = (second.height(), second.time(), second.epoch());
    let commands = vec![put(2, "2", b"1")];
    let later = third.time().after(Duration::from_secs(1));
    let late = (second.height(), later, second.epoch());
    for changed in [
        Passed::new(place, Vec::new(), None),
        Passed::new(late, commands, None),
    ] {
        let mut replay = replay(unwritten());
        for passed in [first, &changed, third] {
            replay.pass(passed).unwrap();
        }
        assert_eq!(replay.show(word), Err(Unfounded::Other(3)));
    }

    let unknown = Passed::new(
        (first.height(), first.time(), Epoch::new(4)),
        Vec::new(),
        None,
    );
    let mut replay = replay(unwritten());
    assert_eq!(
        replay.pass(&unknown),
        Err(Unfounded::Unknown(Epoch::new(4)))
    );
    // A certificate no committee of the shard signed.
    for passed in &record {
        replay.pass(passed).unwrap();
    }
    let forged = Certificate::of(word.applied(), []);
    let short = Rejection::Short { have: 0, need: 2 };
    assert_eq!(replay.show(&forged), Err(Unfounded::Forged(short)));
}

/// A ledger whose state keeps what one version before the newest wrote.
fn forgetful() -> Ledger {
    let retention = Retention::new(NonZeroU64::MIN);
    let shard = ShardState::default().shard().clone();
    Ledger::new(ShardState::new(shard, KvState::new(retention)))
}

#[test]
fn a_certificate_long_after_the_last_shows_nothing_of_the_heights_between() {
    let mut table = Table::of(forgetful);
    write(&mut table, 4);
    let mut replay = replay(forgetful());
    let record = record(&table, 0);
    for passed in &record {
        replay.pass(passed).unwrap();
    }
    let last = word(&table, Height::new(4));
    assert_eq!(replay.show(last), Err(Unfounded::Loose(4)));
}

#[test]
fn a_record_goes_on_through_the_committees_the_shard_had() {
    let mut table = Table::new();
    write(&mut table, 1);
    table.submit(1, Order::Change(change_to(1, &[1, 2, 3])).encode());
    table.carry();
    table.submit(0, put(9, "later", b"1"));
    table.carry();
    let record = record(&table, 0);
    let last = record.last().unwrap();
    assert_eq!(last.epoch(), Epoch::new(1), "the next committee decided it");

    let mut lineage = Lineage::new(vouchers());
    for succession in table.members[0].successions(Epoch::FIRST) {
        lineage.learn(&succession).unwrap();
        lineage.learn(&succession).unwrap();
    }
    let mut replay = Replay::new(unwritten(), lineage);
    for passed in &record {
        replay.pass(passed).unwrap();
    }
    replay.show(word(&table, last.height())).unwrap();
}
