use std::time::Duration;

use oleaph_cft::Term;
use oleaph_codec::Reader;
use oleaph_storage::Deadline;

use super::{AHEAD, Answered, MOST_BEHIND, Pledge, until};

const fn at(nanos: u64) -> Deadline {
    Deadline::from_nanos(nanos)
}

fn ahead() -> u64 {
    u64::try_from(AHEAD.as_nanos()).unwrap()
}

#[test]
fn commands_of_a_later_term_apply_past_what_was_pledged() {
    let mut pledge = Pledge::new();
    pledge.enter(Term::new(1));
    assert_eq!(pledge.applies_at(at(3)), at(3), "nothing was pledged");
    pledge.raise(at(9));
    pledge.raise(at(5));
    assert_eq!(pledge.upto(), at(9), "never back");
    pledge.enter(Term::new(1));
    assert_eq!(pledge.applies_at(at(3)), at(3), "its own leader knows");
    pledge.enter(Term::new(2));
    assert_eq!(pledge.applies_at(at(0)), at(10));
    assert_eq!(pledge.applies_at(at(3)), at(10));
    assert_eq!(pledge.applies_at(at(12)), at(12));
    pledge.raise(at(20));
    pledge.enter(Term::new(1));
    assert_eq!(pledge.applies_at(at(0)), at(10), "an earlier term is over");
}

#[test]
fn a_new_shard_starts_where_its_split_was_stamped() {
    assert_eq!(Pledge::new().parted(Deadline::ZERO), Pledge::new());
    let mut pledge = Pledge::new();
    pledge.enter(Term::new(4));
    pledge.raise(at(9));
    let mut right = pledge.parted(at(5));
    assert_eq!(right.applies_at(at(0)), at(5), "not all of the pledge");
    pledge.enter(Term::new(5));
    let later = pledge.parted(at(5));
    assert_eq!(later.applies_at(at(0)), at(10), "an earlier leader's");
    right.raise(at(20));
    right.enter(Term::new(1));
    assert_eq!(right.applies_at(at(0)), at(21), "its terms count anew");
}

#[test]
fn a_pledge_reads_back_as_written() {
    let mut pledge = Pledge::new();
    pledge.raise(at(9));
    pledge.enter(Term::new(4));
    pledge.raise(at(30));
    let mut out = Vec::new();
    pledge.put(&mut out);
    let mut reader = Reader::new(&out);
    assert_eq!(Pledge::read(&mut reader), Ok(pledge));
    assert_eq!(reader.finish(), Ok(()));
}

#[test]
fn commands_are_stamped_past_every_answer() {
    let answered = Answered::nothing();
    assert_eq!(answered.stamp(at(0)).moment(), at(0), "no answer yet");
    answered.answer(at(7));
    answered.answer(at(5));
    assert_eq!(answered.stamp(at(3)).moment(), at(8));
    assert_eq!(answered.stamp(at(8)).moment(), at(8));
    assert_eq!(answered.stamp(at(9)).moment(), at(9));
}

#[test]
fn a_leader_pledges_again_once_half_is_over() {
    let answered = Answered::nothing();
    let first = at(1_000 + ahead());
    assert_eq!(answered.next_pledge(at(1_000), at(0)), Some(first));
    assert_eq!(answered.next_pledge(at(1_000), at(0)), None, "asked");
    let half = 1_000 + u64::try_from(super::HALF.as_nanos()).unwrap();
    assert_eq!(answered.next_pledge(at(half), first), None);
    let next = at(half + 1 + ahead());
    assert_eq!(answered.next_pledge(at(half + 1), first), Some(next));
    let log = Answered::nothing();
    assert_eq!(log.next_pledge(at(1_000), first), None, "its log holds it");
}

#[test]
fn a_moment_is_worth_waiting_for_when_it_is_no_further_than_a_pledge() {
    assert_eq!(until(at(5), at(9)), Some(Duration::ZERO), "passed");
    assert_eq!(until(at(9), at(5)), Some(Duration::from_nanos(4)));
    assert_eq!(until(at(ahead()), at(0)), Some(AHEAD));
    assert_eq!(until(at(ahead() + 1), at(0)), None);
}

#[test]
fn a_leader_waits_for_its_clock_to_be_where_commands_apply() {
    assert_eq!(Pledge::new().behind(at(0)), Duration::ZERO, "nowhere yet");
    let mut pledge = Pledge::new();
    pledge.raise(at(ahead()));
    let mut next = pledge;
    next.enter(Term::new(1));
    let whole = AHEAD.saturating_add(Duration::from_nanos(1));
    assert_eq!(next.behind(at(0)), whole, "all of a pledge, and past it");
    assert_eq!(next.behind(at(ahead())), Duration::from_nanos(1));
    assert_eq!(next.behind(at(ahead() + 1)), Duration::ZERO);
    assert_eq!(next.behind(at(ahead() + 9)), Duration::ZERO, "past it");
    let far = pledge.parted(Deadline::from_millis(1 << 40));
    assert_eq!(far.behind(at(0)), MOST_BEHIND, "no longer");
}
