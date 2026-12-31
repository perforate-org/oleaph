//! A replica that starts from the seed of a new shard for the first time:
//! it heard from no leader, so it waits for none.

use super::{founded, node};
use crate::core::{Core, Event, Sprout, Standing, Time};
use crate::message::{Ask, Disk, Message, Plea, Verdict};
use crate::position::{Incarnation, Term};

/// What `core` answers a pre-vote for term 1 from replica 3.
fn pre_voted(core: &mut Core) -> Option<Verdict> {
    let last = core.last();
    let step = core.handle(Event::Received {
        from: node(3),
        message: Message::PreVote(Ask::new(
            Term::new(1),
            last,
            Plea::Vote,
            Incarnation::new(0),
        )),
    });
    step.sends().iter().find_map(|sent| {
        if let Message::PreVoted { verdict, .. } = sent.message() {
            Some(*verdict)
        } else {
            None
        }
    })
}

#[test]
fn a_sprouted_replica_votes_at_once_and_a_restarted_one_waits() {
    let mut restarted = founded(2, 3, 7);
    assert_eq!(pre_voted(&mut restarted), Some(Verdict::Refused), "waits");
    let mut sprouted = founded(2, 3, 7);
    sprouted.sprout(Sprout::Votes);
    assert_eq!(
        pre_voted(&mut sprouted),
        Some(Verdict::Granted(Disk::Kept)),
        "free"
    );
    let _step = sprouted.handle(Event::Tick(Time::from_millis(1)));
    assert_eq!(sprouted.standing(), Standing::Follower, "it waits to stand");
}

#[test]
fn a_replica_sprouted_to_stand_asks_for_votes_on_its_first_tick() {
    let mut core = founded(1, 3, 7);
    core.sprout(Sprout::Stands);
    let step = core.handle(Event::Tick(Time::from_millis(1)));
    assert_eq!(core.standing(), Standing::PreCandidate);
    let asked = step
        .sends()
        .iter()
        .filter(|sent| matches!(sent.message(), Message::PreVote(_)))
        .count();
    assert_eq!(asked, 2, "both other voters");
}
