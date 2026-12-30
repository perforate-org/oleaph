//! Writes on the fast path, which witnesses record beside the leader.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_consensus::{FastId, GivenUp, NodeId, Wait, Witnessed};
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, Command, Deadline, Lifetime, Outcome, Stamp, Version, WriteBatch};

use super::super::Direct;
use super::{Scripted, conflict, misrouted};
use crate::remote::{Call, Reply};
use crate::shards::pauses::TRIES;
use crate::shards::{Ended, Error};

/// Shards whose space takes writes on the fast path: the replicas on
/// nodes 1 to 3, of which 2 and 3 give `answers`, and whose leader
/// answers from a script.
fn fast(answers: [Witnessed; 2], replies: impl IntoIterator<Item = Reply>) -> Scripted {
    let [second, third] = answers.map(Reply::Witnessed);
    let witnesses = BTreeMap::from([
        (NodeId::new(1), Reply::Witnessed(Witnessed::Declined)),
        (NodeId::new(2), second),
        (NodeId::new(3), third),
    ]);
    Scripted {
        witnesses: Some(witnesses),
        ..Scripted::new(replies)
    }
}

/// The leader's answer that it appended a write in term 3, among nodes 1
/// to 3, all of whose records it needs.
fn appended() -> Reply {
    Reply::Appended {
        term: 3,
        index: 8,
        voters: [1, 2, 3].into_iter().map(NodeId::new).collect(),
        needed: 3,
    }
}

fn accept(batch: &WriteBatch, wait: Wait) -> Call {
    Call::Accept {
        id: FastId::new(9, 1),
        given_up: GivenUp::default(),
        batch: batch.clone(),
        wait,
    }
}

fn store(shards: &Scripted, batch: WriteBatch) -> Result<(), Error> {
    Direct::new(shards)
        .store(SpaceId::DEFAULT, batch)
        .now_or_never()
        .expect("ready")
}

//= docs/architecture.md#consensus
//# a superquorum of the voters records a write as the leader appends it, and
//# the client has its answer after one round trip
#[test]
fn a_write_a_superquorum_recorded_in_the_leaders_term_is_done_in_one_round() {
    let recorded = Witnessed::Recorded(3);
    let shards = fast([recorded; 2], [appended()]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch.clone()), Ok(()));
    assert_eq!(
        *shards.calls.lock(),
        [accept(&batch, Wait::Appended)],
        "one call to the leader, besides the witnesses"
    );
    assert_eq!(*shards.finished.lock(), [Ended::Applied], "it applies");
}

#[test]
fn a_write_too_few_recorded_waits_until_it_applied() {
    for witnessed in [
        [Witnessed::Recorded(3), Witnessed::Declined],
        [Witnessed::Recorded(3), Witnessed::Recorded(2)],
    ] {
        let committed = Reply::Applied(Outcome::Committed(Version::new(5)));
        let shards = fast(witnessed, [appended(), committed]);
        let batch = WriteBatch::new().put("a", "1");
        assert_eq!(store(&shards, batch.clone()), Ok(()), "{witnessed:?}");
        assert_eq!(
            *shards.calls.lock(),
            [
                accept(&batch, Wait::Appended),
                accept(&batch, Wait::Applied)
            ],
            "asked again with the same id: {witnessed:?}"
        );
        assert!(shards.pauses.lock().is_empty(), "at once");
    }
}

#[test]
fn a_write_that_aborted_comes_again_with_the_same_id_after_a_pause() {
    let committed = Reply::Applied(Outcome::Committed(Version::new(5)));
    let shards = fast([Witnessed::Recorded(3); 2], [conflict(), committed]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch.clone()), Ok(()));
    assert_eq!(
        *shards.calls.lock(),
        [
            accept(&batch, Wait::Appended),
            accept(&batch, Wait::Applied)
        ]
    );
    assert_eq!(*shards.pauses.lock(), [Duration::from_millis(1)], "paused");
}

#[test]
fn a_write_that_did_not_fit_goes_as_any_write() {
    let committed = Reply::Applied(Outcome::Committed(Version::new(5)));
    let shards = fast([Witnessed::Recorded(3); 2], [misrouted(), committed]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch.clone()), Ok(()));
    assert_eq!(
        *shards.calls.lock(),
        [
            accept(&batch, Wait::Appended),
            Call::Propose(Command::Kv(batch))
        ]
    );
    assert_eq!(
        *shards.finished.lock(),
        [Ended::GaveUp],
        "not told it applied"
    );
}

#[test]
fn a_write_no_leader_settles_is_uncertain_after_its_tries() {
    let shards = fast([Witnessed::Recorded(3); 2], []);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch), Err(Error::Uncertain));
    assert_eq!(shards.calls.lock().len(), TRIES, "tried as often as any");
    assert_eq!(*shards.finished.lock(), [Ended::GaveUp], "given up on");
}

#[test]
fn a_write_that_fails_otherwise_says_so() {
    let ran = Reply::Applied(Outcome::Prepared(Stamp::new(
        Version::new(5),
        Deadline::ZERO,
    )));
    let shards = fast([Witnessed::Recorded(3); 2], [ran.clone()]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch), Err(Error::of(ran)));
    assert_eq!(*shards.finished.lock(), [Ended::Applied], "it applied so");
}

#[test]
fn a_write_whose_values_expire_or_that_the_space_keeps_otherwise_goes_as_any() {
    let committed = || Reply::Applied(Outcome::Committed(Version::new(5)));
    let expiring = WriteBatch::new().put_for("a", "1", Lifetime::Until(Deadline::from_millis(9)));
    let shards = fast([Witnessed::Recorded(3); 2], [committed()]);
    assert_eq!(store(&shards, expiring.clone()), Ok(()));
    assert_eq!(*shards.calls.lock(), [Call::Propose(Command::Kv(expiring))]);
    let slow = Scripted::new([committed()]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&slow, batch.clone()), Ok(()));
    assert_eq!(*slow.calls.lock(), [Call::Propose(Command::Kv(batch))]);
}

#[test]
fn a_write_withheld_never_applies_and_says_so() {
    let withheld = Reply::Applied(Outcome::Aborted(Abort::Withheld));
    let shards = fast([Witnessed::Recorded(3); 2], [withheld]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch), Err(Error::Refused(Abort::Withheld)));
    assert_eq!(shards.calls.lock().len(), 1, "asked once");
    assert_eq!(
        *shards.finished.lock(),
        [Ended::Applied],
        "the shard took what it named"
    );
}

#[test]
fn a_write_off_the_fast_path_follows_one_that_names_the_writes_given_up_on() {
    let committed = || Reply::Applied(Outcome::Committed(Version::new(5)));
    let expiring = WriteBatch::new().put_for("a", "1", Lifetime::Until(Deadline::from_millis(9)));
    let shards = Scripted {
        given_up: std::iter::once(4).collect::<GivenUp>(),
        ..fast([Witnessed::Recorded(3); 2], [committed(), committed()])
    };
    assert_eq!(store(&shards, expiring.clone()), Ok(()));
    let empty = Call::Accept {
        id: FastId::new(9, 1),
        given_up: std::iter::once(4).collect::<GivenUp>(),
        batch: WriteBatch::new(),
        wait: Wait::Applied,
    };
    assert_eq!(
        *shards.calls.lock(),
        [empty.clone(), Call::Propose(Command::Kv(expiring.clone()))]
    );
    assert_eq!(*shards.finished.lock(), [Ended::Applied], "they are held");
    let unsure = Scripted {
        given_up: std::iter::once(4).collect::<GivenUp>(),
        ..fast([Witnessed::Recorded(3); 2], [])
    };
    assert_eq!(store(&unsure, expiring), Err(Error::Unanswered));
    assert_eq!(*unsure.calls.lock(), [empty], "the write was not sent");
    assert_eq!(*unsure.finished.lock(), [Ended::GaveUp]);
}
