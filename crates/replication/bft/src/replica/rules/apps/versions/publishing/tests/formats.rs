//! The formats of an app's data, which go on as a job's version runs.

use oleaph_data::{Format, unmarked};
use oleaph_shard::Applied;
use oleaph_storage::{Abort, Outcome, WriteBatch};

use super::super::super::super::super::fixture::ANEW;
use super::*;
use crate::fixture::tick;

const KEY: &str = "app/shop/m1";

/// One whose app has a value from before, and whose jobs make versions live.
fn keeping() -> Desk {
    let trust = Trust::keys_only().with(Callers::AnyAlgorithm);
    let mut ledger = controlled(Ledger::new(ShardState::default()).trust(trust));
    let entry = WriteBatch::new().put(KEY, b"a".to_vec());
    let _put = ledger.apply(&tick(0, vec![Command::Kv(entry)]), &vouchers());
    let mut desk = Desk::of(ledger);
    desk.enrols(CI, &jobs(Grant::Live(main())));
    for member in 1..=3 {
        assert_eq!(desk.sees(member, "k", modulus()), Settled::Seen);
    }
    desk
}

/// The format of the value.
fn format(desk: &Desk) -> Format {
    let value = desk.ledger.kv().get(KEY.as_bytes()).unwrap().unwrap();
    unmarked(&value).unwrap().0
}

#[track_caller]
fn applied(settled: &Settled) {
    let is_made = matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Committed(_)))
    );
    assert!(is_made, "{settled:?}");
}

/// Has `desk` run `body`, which a job brings after `turn` changes, by the pass
/// that this gives.
fn runs(desk: &mut Desk, id: &str, turn: u64, body: &[u8]) -> Pass {
    let pass = desk.sends(id, (Right::Live, turn), body);
    refused(&desk.brings(&Delivery::Format(pass)), "does not run");
    applied(&desk.brings(&Delivery::Version(pass)));
    assert_eq!(desk.live(), Digest::component(body));
    pass
}

#[test]
fn a_version_goes_on_to_its_format_once_its_bringer_says_so() {
    let mut desk = keeping();
    let pass = runs(&mut desk, "a", 1, ANEW);
    assert_eq!(desk.settles(&Order::Tick), Settled::Ticked);
    assert_eq!(format(&desk), Format::FIRST, "another shard may lag");
    refused(&desk.brings(&Delivery::Version(pass)), "changed 2 times");
    applied(&desk.brings(&Delivery::Format(pass)));
    assert_eq!(desk.settles(&Order::Tick), Settled::Ticked);
    assert_eq!(format(&desk), Format::new(2));
    refused(&desk.brings(&Delivery::Format(pass)), "no pass");
}

#[test]
fn a_token_for_the_version_that_runs_has_it_go_on_too() {
    let mut desk = keeping();
    let _broke_off = runs(&mut desk, "a", 1, ANEW);
    let asked = ask(CI, (Right::Live, 2), ANEW);
    let again = token("b", &asked, seconds(desk.now));
    let brought = desk.brings(&brings(&again, &asked, ANEW));
    assert_eq!(brought, Settled::Delivered);
    applied(&desk.brings(&Delivery::Format(pass(&again))));
}

#[test]
fn a_pass_has_no_other_version_go_on() {
    let mut desk = keeping();
    let first = runs(&mut desk, "a", 1, ANEW);
    let _second = runs(&mut desk, "b", 2, b"three");
    refused(&desk.brings(&Delivery::Format(first)), "does not run");
}

#[test]
fn a_candidate_has_nothing_go_on() {
    let mut desk = Desk::new();
    let pass = desk.sends("a", (Right::Candidate, 1), b"one");
    refused(&desk.brings(&Delivery::Format(pass)), "does not run");
}

#[test]
fn a_version_that_does_not_read_the_data_is_refused_as_it_is_tried() {
    let mut desk = keeping();
    let pass = runs(&mut desk, "a", 1, ANEW);
    let next = desk.sends("b", (Right::Live, 2), b"three");
    applied(&desk.brings(&Delivery::Trial(next)));
    let kept = desk.editions().unwrap();
    assert_eq!(kept.tried(), [Digest::component(b"three")]);
    assert_eq!(kept.live(), Digest::component(ANEW), "it runs yet");
    applied(&desk.brings(&Delivery::Version(next)));
    applied(&desk.asks(Desk::approval(ANEW, 3)));

    refused(&desk.brings(&Delivery::Format(next)), "does not run");
    applied(&desk.brings(&Delivery::Format(pass)));
    assert_eq!(desk.settles(&Order::Tick), Settled::Ticked);
    let late = desk.sends("c", (Right::Live, 4), b"four");
    let outdated = Abort::Outdated(Format::new(2));
    let outdated = Settled::Applied(Applied::Data(Outcome::Aborted(outdated)));
    for step in [Delivery::Trial(late), Delivery::Version(late)] {
        assert_eq!(desk.brings(&step), outdated);
    }
    assert_eq!(desk.live(), Digest::component(ANEW));
}
