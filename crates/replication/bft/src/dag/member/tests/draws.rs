//! Heights that ask for a random value have one that is the same for all.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_beacon::{Talk, Value};

use super::{Settling, Table, When, applied, change, keeping, plain, put, shedding, unwritten};
use crate::checkpoint::Height;
use crate::dag::{Message, Standing};
use crate::order::{Docket, Order};
use crate::view::Epoch;

fn ask() -> Vec<u8> {
    Order::Ask.encode()
}

/// `order`, whose height is to have a value.
fn asking(order: Vec<u8>) -> Vec<u8> {
    Docket::new(order).asking().as_bytes().to_vec()
}

/// The values of the heights that the member at `seat` ran, in order.
fn values(table: &Table, seat: usize) -> Vec<Value> {
    let each = table.settled[seat].iter();
    each.filter_map(|settling: &Settling| settling.value)
        .collect()
}

/// `table`, whose committee has dealt, as something asked once.
fn dealt(mut table: Table) -> Table {
    table.submit(0, ask());
    table.carry();
    table.say();
    assert!(values(&table, 0).is_empty(), "there was none to have");
    for seat in 0..4 {
        let mut draws = table.members[seat].holding().ledger().draws().clone();
        assert!(draws.take(99).is_some(), "seat {seat}");
    }
    table
}

#[test]
fn a_height_that_asks_has_a_value_that_is_the_same_for_all_and_new() {
    for when in When::EACH {
        let mut table = dealt(Table::when(unwritten, plain, when));
        for nonce in 1..=3 {
            table.submit(1, asking(put(nonce, "a", &[nonce])));
            table.carry();
        }
        let first = values(&table, 0);
        assert_eq!(first.len(), 3);
        assert!(first[0] != first[1] && first[1] != first[2]);
        for seat in 0..4 {
            assert_eq!(values(&table, seat), first, "seat {seat}");
            assert_eq!(table.ledger(seat), table.ledger(0));
            assert_eq!(applied(&table.ran(seat)), 3);
        }
    }
}

#[test]
fn one_silent_member_keeps_no_height_waiting() {
    let mut table = dealt(Table::new());
    table.cut = vec![1];
    table.submit(1, asking(put(1, "a", b"1")));
    table.carry();
    table.expire(&[1, 2, 3]);
    let first = values(&table, 1);
    assert_eq!(first.len(), 1);
    assert_eq!(values(&table, 3), first);
    // It finds the same once it is back.
    table.cut.clear();
    for _ in 0..4 {
        table.say();
    }
    assert_eq!(values(&table, 0), first);
    assert_eq!(table.ledger(0), table.ledger(1));
}

#[test]
fn heights_wait_in_order_until_the_shares_come() {
    let mut table = dealt(Table::new());
    table.drops = |message| matches!(message, Message::Talk(Talk::Shares(_)));
    let before = table.ledger(0).0;
    table.submit(0, asking(put(1, "a", b"1")));
    table.submit(0, put(2, "a", b"2"));
    while !table.members.iter().all(|member| member.dealer.owed() > 0) {
        let (from, to, message) = table.flights.pop_front().unwrap();
        table.hand(from, to, message);
    }
    for seat in 0..4 {
        assert_eq!(table.ledger(seat).0, before, "seat {seat} waits");
    }
    table.drops = |_| false;
    table.say();
    let first = values(&table, 0);
    assert_eq!(first.len(), 1);
    for seat in 0..4 {
        assert_eq!(values(&table, seat), first);
        assert_eq!(super::read(&table, seat, "a"), Some(b"2".to_vec()));
    }
}

#[test]
fn a_member_that_starts_again_opens_the_same_values() {
    for kept in [|_| unwritten(), |ledger| ledger] {
        let mut table = dealt(Table::new());
        table.submit(1, asking(put(1, "a", b"1")));
        table.carry();
        let (value, before) = (values(&table, 0), table.ledger(0));
        table.settled[2].clear();
        table.restart(2, kept);
        for _ in 0..3 {
            table.say();
        }
        assert_eq!(table.ledger(2), table.ledger(0));
        assert!(table.ledger(2).0 >= before.0);
        let again = values(&table, 2);
        assert!(again.is_empty() || again == value);
        // Its own shares are there yet: it opens the next with one other.
        table.cut = vec![1];
        table.submit(2, asking(put(2, "a", b"2")));
        table.carry();
        table.expire(&[1, 2, 3]);
        assert_eq!(values(&table, 2).last(), values(&table, 1).last());
        assert_eq!(values(&table, 1).len(), 2);
    }
}

#[test]
fn a_member_that_starts_again_is_behind_until_it_ran_what_it_had() {
    let mut table = dealt(Table::new());
    table.submit(1, asking(put(1, "a", b"1")));
    table.carry();
    // Nobody answers it yet.
    table.restart(2, |_| unwritten());
    let member = &table.members[2];
    assert!(!member.awaits() && member.dealer.is_resuming());
    assert_eq!(member.standing(), Standing::Behind);
    for _ in 0..3 {
        table.say();
    }
    assert!(!table.members[2].dealer.is_resuming());
}

#[test]
fn a_member_that_takes_the_others_state_goes_on_with_the_values_after_it() {
    let mut table = dealt(Table::shaped(keeping, shedding));
    table.cut = vec![4];
    for nonce in 2..=12 {
        table.submit(0, asking(put(nonce, &nonce.to_string(), b"1")));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    table.cut.clear();
    for _ in 0..6 {
        table.say();
    }
    assert!(table.leapt[3].is_some(), "it took their state");
    table.submit(3, asking(put(13, "a", b"1")));
    table.carry();
    table.expire(&[0, 1, 2, 3]);
    assert_eq!(values(&table, 0).len(), 12);
    assert_eq!(values(&table, 3).last(), values(&table, 0).last());
    assert_eq!(table.ledger(3), table.ledger(0));
}

#[test]
fn the_next_committee_deals_anew() {
    let mut table = dealt(Table::new());
    table.submit(0, asking(put(1, "a", b"1")));
    table.carry();
    table.submit(0, change(1, &[1, 2, 3, 4]));
    table.carry();
    assert_eq!(table.succeeded, [Some(Epoch::new(1)); 4]);
    table.submit(0, asking(put(2, "a", b"2")));
    table.carry();
    assert_eq!(values(&table, 0).len(), 1, "nothing dealt before counts");
    table.say();
    table.submit(0, asking(put(3, "a", b"3")));
    table.carry();
    let all = values(&table, 0);
    assert_eq!(all.len(), 2);
    for seat in 0..4 {
        assert_eq!(values(&table, seat), all, "seat {seat}");
        assert_eq!(table.ledger(seat), table.ledger(0));
    }
}

/// What a storm does next, the same for the same seed.
struct Storm(u64);

impl Storm {
    /// One of the `count` numbers from 0.
    fn draw(&mut self, count: usize) -> usize {
        self.0 ^= self.0.wrapping_shl(13);
        self.0 ^= self.0.wrapping_shr(7);
        self.0 ^= self.0.wrapping_shl(17);
        let count = u64::try_from(count).unwrap();
        usize::try_from(self.0.checked_rem(count).unwrap()).unwrap()
    }

    /// Carries up to `most` messages, in any order, and loses one in twelve.
    fn carry(&mut self, table: &mut Table, most: usize) {
        for _ in 0..most {
            if table.flights.is_empty() {
                break;
            }
            let at = self.draw(table.flights.len());
            let (from, to, message) = table.flights.remove(at).unwrap();
            if self.draw(12) > 0 {
                table.hand(from, to, message);
            }
        }
        let _moved = table.apply();
    }

    /// Loses nothing more, until every member applied what it committed and no
    /// message is on its way. As members make blocks for as long as a height
    /// waits, they say what they lack and wait no longer for one another every
    /// so many messages, as with time.
    fn calm(table: &mut Table) {
        let mut beats = 0_u32;
        while beats < 6 || !table.flights.is_empty() {
            for node in 0..4 {
                Self::pass(table, node);
            }
            let soon = table.flights.len().min(200);
            let soon: Vec<_> = table.flights.drain(..soon).collect();
            for (from, to, message) in soon {
                table.hand(from, to, message);
            }
            let _moved = table.apply();
            beats = beats.saturating_add(1);
            assert!(beats < 60, "the members never rest");
        }
    }

    /// Has the member at `seat` say what it lacks, and wait no longer for the
    /// leaders of its round.
    fn pass(table: &mut Table, seat: usize) {
        // The first beat after long may ask for nothing.
        for _ in 0..2 {
            let now = table.now();
            let beaten = table.members[seat].beat(now).unwrap();
            table.took(seat, &beaten);
        }
        let from = table.members[seat].node();
        let said = table.members[seat].says().into_iter();
        let said = said.map(|(to, message)| (from, to, message));
        table.flights.extend(said);
        if let Some(round) = table.timers[seat].take() {
            table.tell(seat, super::Told::Expired(round));
        }
    }

    /// Does one thing to the members of `table`: a height is asked for, one of
    /// them starts again or is cut off, or time passes.
    fn strike(&mut self, table: &mut Table, nonce: u8) {
        let seat = self.draw(4);
        match self.draw(8) {
            0 => table.restart(seat, |ledger| ledger),
            1 => table.restart(seat, |_| unwritten()),
            2 => table.cut = vec![u64::try_from(seat).unwrap().saturating_add(1)],
            3 => table.cut.clear(),
            4 => table.submit(seat, put(nonce, "b", &[nonce])),
            _ => table.submit(seat, asking(put(nonce, "a", &[nonce]))),
        }
        let passes = self.draw(4);
        Self::pass(table, passes);
    }
}

/// The value of each height that any member ran: one, whoever ran it and
/// however often.
fn agreed(table: &Table, seed: u64) -> BTreeMap<Height, Option<Value>> {
    let mut agreed = BTreeMap::new();
    for settling in table.settled.iter().flatten() {
        let known = agreed.entry(settling.height()).or_insert(settling.value);
        assert_eq!(*known, settling.value, "seed {seed}");
    }
    agreed
}

//= docs/apps.md#draw-random-values
//# Every replica draws the same, no two calls do, and nobody knows a value
//# ahead
#[test]
fn whatever_is_lost_each_height_has_one_value_and_no_two_the_same() {
    for seed in 12..=19 {
        let when = When::EACH[usize::from(seed % 2 == 0)];
        let (mut table, mut storm) = (dealt(Table::when(unwritten, plain, when)), Storm(seed));
        for nonce in 1..=30 {
            storm.strike(&mut table, nonce);
            let most = storm.draw(120);
            storm.carry(&mut table, most);
        }
        table.cut.clear();
        Storm::calm(&mut table);
        table.submit(0, asking(put(31, "a", b"last")));
        Storm::calm(&mut table);
        let agreed = agreed(&table, seed);
        let values: Vec<Value> = agreed.values().copied().flatten().collect();
        let apart: BTreeSet<[u8; 32]> = values.iter().map(|value| *value.as_bytes()).collect();
        assert_eq!(apart.len(), values.len(), "seed {seed}");
        for seat in 0..4 {
            let ledger = table.ledger(seat);
            assert_eq!(ledger, table.ledger(0), "seed {seed}, seat {seat}");
            let last = super::read(&table, seat, "a");
            assert_eq!(last, Some(b"last".to_vec()), "seed {seed}, seat {seat}");
        }
    }
}
