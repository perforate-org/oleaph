//! A replica remembers across a restart what it must not do twice, and
//! what it may have to send again.

use oleaph_wal::Options;

use super::{
    certify, config, follower, proposal, proposal_in, ranked, receive, stall, top, votes_in,
};
use crate::core::{Core, Event, Recovered};
use crate::message::Message;
use crate::rejection::Rejection;
use crate::replica::Journal;
use crate::view::{Rank, View};
use crate::vote::{Justify, Stage};

#[test]
fn a_replica_remembers_its_shares_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let node = top(1);
    let (mut journal, fresh) = Journal::open(dir.path(), Options::default()).unwrap();
    assert_eq!(fresh, Recovered::default(), "nothing yet");
    let mut replica = Core::recover(config(node), fresh);
    let _held = replica.handle(Event::Submitted(b"command".to_vec()));
    let first = journal.persist(replica.handle(Event::Start)).unwrap();
    let proposed = proposal_in(&first).unwrap();
    drop(journal);

    let (_journal, recovered) = Journal::open(dir.path(), Options::default()).unwrap();
    let mut restarted = Core::recover(config(node), recovered);
    let _held_again = restarted.handle(Event::Submitted(b"command".to_vec()));
    let again = restarted.handle(Event::Start).persisted();
    assert_eq!(restarted.view(), View::new(1), "back in its view");
    assert!(proposal_in(&again).is_none(), "proposes once a view");
    let twin = ranked(1, Rank::TOP, Justify::Genesis, b"twin");
    assert_ne!(twin.block().id(), proposed.block().id(), "another block");
    let effects = receive(&mut restarted, Message::Proposal(twin));
    assert_eq!(
        effects.rejected(),
        Some(Rejection::Voted(View::new(1), Rank::TOP)),
        "notarizes once a rank"
    );
    // Some replicas may have missed the proposal, and those that heard
    // it may have restarted too: it passes it on again as its view stalls.
    let stalled = stall(&mut restarted);
    assert_eq!(proposal_in(&stalled), Some(proposed), "sent again");
}

#[test]
fn a_replica_sends_its_shares_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let node = follower(&[1, 2]);
    let (mut journal, fresh) = Journal::open(dir.path(), Options::default()).unwrap();
    let mut replica = Core::recover(config(node), fresh);
    let _start = journal.persist(replica.handle(Event::Start)).unwrap();
    let first = proposal(1, Justify::Genesis);
    let from = top(1);
    let proposed = Message::Proposal(first.clone());
    let _noted = journal
        .persist(replica.handle(Event::Received {
            from,
            message: proposed,
        }))
        .unwrap();
    let Justify::Certified(certificate) = certify(1, first.block().id()) else {
        panic!("a notarization");
    };
    let certified = Message::Certificate(certificate);
    let _entered = journal
        .persist(replica.handle(Event::Received {
            from,
            message: certified,
        }))
        .unwrap();
    assert_eq!(replica.view(), View::new(2), "moved on");
    drop(journal);

    // Should every replica have restarted, none holds the notarization
    // it entered on: their shares form it again.
    let (_journal, recovered) = Journal::open(dir.path(), Options::default()).unwrap();
    let mut restarted = Core::recover(config(node), recovered);
    let _restart = restarted.handle(Event::Start).persisted();
    let stalled = stall(&mut restarted);
    let id = first.block().id();
    let votes = votes_in(&stalled);
    assert!(
        votes.contains(&(View::new(1), Stage::Notarize(Rank::TOP), id)),
        "its notarization share again: {votes:?}"
    );
    assert!(
        votes.contains(&(View::new(1), Stage::Finalize, id)),
        "and its finalization share: {votes:?}"
    );
}

#[test]
fn a_stalled_replica_sends_the_shares_it_keeps_again() {
    let dir = tempfile::tempdir().unwrap();
    let node = follower(&[1, 2, 3]);
    let (mut journal, fresh) = Journal::open(dir.path(), Options::default()).unwrap();
    let mut replica = Core::recover(config(node), fresh);
    let mut events = vec![Event::Start];
    let first = proposal(1, Justify::Genesis);
    let after_first = certify(1, first.block().id());
    let second = proposal(2, after_first.clone());
    let after_second = certify(2, second.block().id());
    for (proposed, certified) in [(&first, after_first), (&second, after_second)] {
        let Justify::Certified(certificate) = certified else {
            panic!("a notarization");
        };
        events.push(Event::Received {
            from: top(1),
            message: Message::Proposal(proposed.clone()),
        });
        events.push(Event::Received {
            from: top(1),
            message: Message::Certificate(certificate),
        });
    }
    for event in events {
        let _step = journal.persist(replica.handle(event)).unwrap();
    }
    assert_eq!(replica.view(), View::new(3), "moved on twice");
    drop(journal);
    let (_journal, recovered) = Journal::open(dir.path(), Options::default()).unwrap();
    let mut restarted = Core::recover(config(node), recovered);
    let _restart = restarted.handle(Event::Start).persisted();

    let (first, second) = (first.block().id(), second.block().id());
    let top = Stage::Notarize(Rank::TOP);
    for core in [&mut replica, &mut restarted] {
        let votes = votes_in(&stall(core));
        assert!(
            votes.contains(&(View::new(1), Stage::Finalize, first)),
            "the finalization shares of views not decided: {votes:?}"
        );
        assert!(
            votes.contains(&(View::new(2), Stage::Finalize, second)),
            "{votes:?}"
        );
        assert!(
            votes.contains(&(View::new(2), top, second)),
            "the notarization shares of the view before: {votes:?}"
        );
        assert!(
            !votes.contains(&(View::new(1), top, first)),
            "but not those of views before that: {votes:?}"
        );
    }
}
