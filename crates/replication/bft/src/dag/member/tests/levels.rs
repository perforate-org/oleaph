//! That members of two releases go through a change of the level together, and
//! that one whose release does not know it stops, and goes on once it does.

use oleaph_levels::{Level, Release, Step, Turn};

use super::*;
use crate::ChangeCertificate;
use crate::committee::Running;
use crate::committee::{Endorsement, Tenure, Vouchers};
use crate::fixture::key_in;
use crate::rejection::Fault;

/// The ledger of a member that runs the release which brought the second level.
fn new_release(ledger: Ledger) -> Ledger {
    ledger.running(Running::new(Release::of(Level::FIRST.next())))
}

fn second() -> Ledger {
    new_release(unwritten())
}

/// The change by which the committee of `now` goes on, and the level takes
/// `step`, with who vouches from then on.
fn turning(now: &Vouchers, step: Step) -> (Vec<u8>, Vouchers) {
    let epoch = now.epoch().get();
    let next = change_to(epoch.saturating_add(1), &[1, 2, 3, 4]);
    let change = next.change().clone().turning(Turn::Step(step));
    let sign = |node| {
        Endorsement::sign(
            &key_in(epoch, node),
            now.domain(),
            NodeId::new(node),
            &change,
        )
    };
    let endorsed: Vec<_> = (1..=3).map(sign).collect();
    let after = now.after(&change);
    let order = Order::Change(ChangeCertificate::new(change, endorsed));
    (order.encode(), after)
}

/// Whether `error` is that the release does not know the level.
fn is_ahead(error: &oleaph_wal::Error) -> bool {
    matches!(error, oleaph_wal::Error::Io(error) if Fault::is_ahead(error))
}

/// The level that the member at `seat` does commands by.
fn level(table: &Table, seat: usize) -> Level {
    table.members[seat]
        .holding()
        .ledger()
        .terms()
        .course()
        .level()
}

/// Why the member at `seat`, once it stopped, does not start again, if the release
/// it runs then is the one before.
fn refused(table: &mut Table, seat: usize) -> oleaph_wal::Error {
    let node = u64::try_from(seat).unwrap().saturating_add(1);
    let config = Config::new(NodeId::new(node), key(node), vouchers());
    let spare = tempfile::tempdir().unwrap();
    let spare = open(&spare, node, &unwritten(), table.shape);
    drop(std::mem::replace(&mut table.members[seat], spare).stop());
    let dir = table.dirs[seat].path();
    let voter = Voter::new(config, keyring(dir, node));
    let old = unwritten().running(Running::new(Release::of(Level::FIRST)));
    let started = Restart::new(dir, &Options::default(), voter, &old);
    started
        .and_then(|restart| restart.member(BEAT))
        .map(drop)
        .unwrap_err()
}

/// The members after the first three went on to the next level, while the
/// fourth, which runs the release before, was cut off.
fn raised() -> Table {
    let mut table = Table::of(second);
    table.restart(3, |_| unwritten());
    table.cut = vec![4];
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    table.expire(&[0, 1, 2]);
    table.submit(0, turning(&vouchers(), Step::Raise).0);
    table.carry();
    table.expire(&[0, 1, 2]);
    assert_eq!(table.succeeded[..3], [Some(Epoch::new(1)); 3]);
    for seat in 0..3 {
        assert_eq!(level(&table, seat), Level::FIRST.next(), "seat {seat}");
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
    }
    table
}

//= docs/bft.md#levels
//# a member whose release does not know the level stops, and goes on once its release does.
#[test]
fn a_member_that_does_not_know_the_level_stops_until_its_release_does() {
    let mut table = raised();
    // What it hears from the others once nothing keeps it from them.
    let told = std::mem::take(&mut table.lost).into_iter();
    let told = told.filter(|(_, to, _)| *to == NodeId::new(4));
    let mut stopped = None;
    for (from, _, message) in told {
        let now = table.now();
        let done = table.members[3].handle(now, Told::Heard(from, message));
        if let Err(why) = done {
            stopped = Some(why);
            break;
        }
    }
    let stopped = stopped.expect("it went along");
    assert!(is_ahead(&stopped), "{stopped}");
    // Started again with the release that knows it, it goes on as the others.
    table.restart(3, |_| second());
    table.cut.clear();
    for _ in 0..8 {
        table.say();
    }
    table.submit(3, put(9, "x", b"1"));
    table.carry();
    table.say();
    for seat in 0..4 {
        assert_eq!(level(&table, seat), Level::FIRST.next(), "seat {seat}");
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(read(&table, seat, "x"), Some(b"1".to_vec()), "seat {seat}");
    }
}

#[test]
fn a_member_takes_no_state_on_a_level_that_it_does_not_know() {
    let mut table = raised();
    table.lost.clear();
    table.cut.clear();
    let mut stopped = None;
    for _ in 0..8 {
        for seat in 0..4 {
            let from = table.members[seat].node();
            let said = table.members[seat].says().into_iter();
            let said = said.map(|(to, message)| (from, to, message));
            table.flights.extend(said);
        }
        while let Some((from, to, message)) = table.flights.pop_front() {
            if to != NodeId::new(4) {
                table.hand(from, to, message);
                continue;
            }
            let now = table.now();
            match table.members[3].handle(now, Told::Heard(from, message)) {
                Ok(done) => table.took(3, &done),
                Err(why) => {
                    stopped = Some(why);
                    break;
                }
            }
        }
        if stopped.is_some() {
            break;
        }
    }
    let stopped = stopped.expect("it asks for the state again");
    assert!(is_ahead(&stopped), "{stopped}");
    assert_eq!(table.ledger(3).0, Height::ZERO, "it took none");
}

#[test]
fn a_member_that_starts_again_after_the_change_is_on_its_level() {
    let mut table = raised();
    let before = table.ledger(0);
    let why = refused(&mut table, 0);
    assert!(is_ahead(&why), "{why}");
    // From the state it kept, and by the heights since.
    table.restart(0, |_| second());
    assert_eq!(table.ledger(0), before);
    assert_eq!(level(&table, 0), Level::FIRST.next());
    table.submit(0, put(2, "b", b"1"));
    table.carry();
    table.expire(&[0, 1, 2]);
    for seat in 0..3 {
        assert_eq!(read(&table, seat, "b"), Some(b"1".to_vec()), "seat {seat}");
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
    }
}

//= docs/bft.md#levels
//# A node can go back to the release before once its disk holds the shard as it is since.
#[test]
fn a_member_goes_back_to_the_release_before_once_the_level_did() {
    let mut table = raised();
    table.submit(0, put(2, "b", b"1"));
    table.carry();
    table.expire(&[0, 1, 2]);
    // Each drew the key that it votes with after, as it posts it.
    for member in &mut table.members[..3] {
        let _post = member.renewal(Tenure::Next).unwrap();
    }
    let (_raise, now) = turning(&vouchers(), Step::Raise);
    table.submit(0, turning(&now, Step::Lower).0);
    table.carry();
    table.expire(&[0, 1, 2]);
    assert_eq!(level(&table, 0), Level::FIRST);
    let before = table.ledger(0);
    table.restart(0, |_| {
        unwritten().running(Running::new(Release::of(Level::FIRST)))
    });
    table.carry();
    assert_eq!(table.ledger(0), before);
    assert_eq!(read(&table, 0, "b"), Some(b"1".to_vec()), "written since");
    table.submit(0, put(3, "c", b"1"));
    table.carry();
    table.expire(&[0, 1, 2]);
    for seat in 0..3 {
        assert_eq!(read(&table, seat, "c"), Some(b"1".to_vec()), "seat {seat}");
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
    }
}
