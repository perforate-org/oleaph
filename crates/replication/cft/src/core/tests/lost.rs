//! What a replica that lost what it held may still count on, and what the
//! others may of it.

use super::*;

const OWN: Incarnation = Incarnation::new(10);

/// n1 of three voters, whose disk lost something, as `recall` says: it is
/// in [`OWN`] since.
fn lost(recall: Recall) -> Cluster {
    let mut cluster = Cluster::new(3, 1);
    let replica = cluster.replicas.get_mut(&node(1)).unwrap();
    replica.hard = Hard::new(Term::new(1), None)
        .kept(Keeping::Synced, recall)
        .incarnated(OWN);
    replica.disk = vec![founding(3), Entry::new(Term::new(1), Payload::Blank)];
    cluster.crash(node(1));
    cluster.handle(node(1), Event::Tick(Time::from_millis(5000)));
    cluster
}

/// `from` answers n1.
fn answer(cluster: &mut Cluster, from: u64, message: Message) {
    let from = node(from);
    cluster.handle(node(1), Event::Received { from, message });
}

fn would_vote(asked: Incarnation) -> Message {
    Message::PreVoted {
        term: Term::new(2),
        verdict: Verdict::Granted(Disk::Kept),
        incarnation: Incarnation::new(0),
        asked,
    }
}

fn vote(asked: Incarnation) -> Message {
    Message::Vote {
        term: Term::new(2),
        verdict: Verdict::Granted(Disk::Kept),
        testimony: Vec::new(),
        asked,
    }
}

/// `from` holds n1's log up to `index`.
fn holds(cluster: &mut Cluster, from: u64, index: u64) {
    let own = first(cluster);
    let log = (1..=index).map(|at| own.entry(Index::new(at)).unwrap().clone());
    let log = log.collect();
    cluster.replicas.get_mut(&node(from)).unwrap().disk = log;
    let message = Message::Ack {
        term: Term::new(2),
        answer: Answer::Holds(Index::new(index)),
        stamp: Some(cluster.replicas[&node(1)].core.now),
        incarnation: Incarnation::new(0),
        voice: Voice::Counts,
    };
    answer(cluster, from, message);
}

/// [`lost`], which the votes of all revived in term 2, at the head of a log
/// of three entries.
fn revived(recall: Recall) -> Cluster {
    let mut cluster = lost(recall);
    for from in [2, 3] {
        answer(&mut cluster, from, would_vote(OWN));
    }
    for from in [2, 3] {
        answer(&mut cluster, from, vote(OWN));
    }
    let core = &cluster.replicas[&node(1)].core;
    assert_eq!(core.standing(), Standing::Leader);
    assert_eq!(core.last(), Position::new(Index::new(3), Term::new(2)));
    cluster
}

fn first(cluster: &Cluster) -> &Core {
    &cluster.replicas[&node(1)].core
}

#[test]
fn an_answer_to_what_it_asked_before_a_loss_counts_for_nothing() {
    let before = Incarnation::new(0);
    let mut cluster = lost(Recall::Lost);
    for from in [2, 3] {
        answer(&mut cluster, from, would_vote(before));
    }
    assert_eq!(first(&cluster).standing(), Standing::PreCandidate);
    for from in [2, 3] {
        answer(&mut cluster, from, would_vote(OWN));
    }
    assert_eq!(first(&cluster).standing(), Standing::Candidate);
    for from in [2, 3] {
        answer(&mut cluster, from, vote(before));
    }
    assert_eq!(first(&cluster).standing(), Standing::Candidate);
    for from in [2, 3] {
        answer(&mut cluster, from, vote(OWN));
    }
    assert_eq!(first(&cluster).standing(), Standing::Leader);
}

#[test]
fn a_candidate_that_lost_its_disk_is_another_one() {
    let ask = |incarnation| {
        let last = Position::new(Index::new(1), Term::ZERO);
        Ask::new(
            Term::new(1),
            last,
            Plea::Vote,
            Incarnation::new(incarnation),
        )
    };
    let voted = Hard::new(Term::new(1), None)
        .grants(node(2), &ask(0))
        .unwrap();
    assert_eq!(
        voted.grants(node(2), &ask(0)),
        Some(voted),
        "it asks once more"
    );
    assert_eq!(voted.grants(node(2), &ask(10)), None, "it lost its disk");
    assert_eq!(voted.grants(node(3), &ask(0)), None, "another");
}

#[test]
fn a_vote_for_a_revival_is_for_who_the_candidate_met() {
    for recall in [Recall::Whole, Recall::Forgetful, Recall::Lost] {
        let voter = Hard::new(Term::new(2), None)
            .kept(Keeping::Synced, recall)
            .incarnated(OWN);
        let grants = |met| {
            let ask = Ask::new(
                Term::new(2),
                Position::ORIGIN,
                Plea::Revive(met),
                Incarnation::new(0),
            );
            voter.grants(node(2), &ask).is_some()
        };
        assert!(grants(Some(OWN)), "{recall:?}");
        assert!(!grants(Some(Incarnation::new(0))), "{recall:?}, before");
        assert!(!grants(None), "{recall:?}, unmet");
    }
}

/// The revival itself writes nothing: what the leader lost may be missing
/// from its disk again if it stops at once.
#[test]
fn a_damaged_replica_a_revival_makes_the_leader_is_whole_once_its_disk_holds_its_log() {
    let mut cluster = revived(Recall::Damaged);
    assert_eq!(first(&cluster).recall(), Recall::Damaged);
    cluster.sync(node(1));
    assert_eq!(first(&cluster).recall(), Recall::Whole);
    holds(&mut cluster, 2, 3);
    assert_eq!(first(&cluster).commit(), Index::new(3));
}

/// It may have voted for a candidate of a later term, and lost that vote.
#[test]
fn an_empty_leader_counts_itself_once_the_others_vouch_for_it() {
    let mut cluster = revived(Recall::Lost);
    cluster.sync(node(1));
    holds(&mut cluster, 2, 3);
    let core = first(&cluster);
    assert_eq!(core.recall(), Recall::Lost, "n3 may vote for that one");
    assert!(core.commit() < Index::new(3), "n2 alone is no quorum");
    assert!(core.read().is_err(), "nor does it hold a lease");
    holds(&mut cluster, 3, 3);
    let whole = first(&cluster);
    assert_eq!(whole.recall(), Recall::Whole);
    assert_eq!(whole.commit(), Index::new(3));
    assert!(whole.read().is_ok());
}

#[test]
fn an_empty_leader_the_others_vouch_for_is_whole_once_its_disk_holds_its_log() {
    let mut cluster = revived(Recall::Lost);
    for from in [2, 3] {
        holds(&mut cluster, from, 3);
    }
    assert_eq!(first(&cluster).recall(), Recall::Lost);
    cluster.sync(node(1));
    assert_eq!(first(&cluster).recall(), Recall::Whole);
}

/// The leader's snapshot may end in an earlier term than the log it takes
/// the place of, which the replica may have acknowledged.
#[test]
fn a_snapshot_in_place_of_a_log_leaves_where_that_ended() {
    let mut core = Core::recover(
        config(2, 1),
        Hard::new(Term::new(4), None),
        Base::default(),
        vec![founding(3), Entry::new(Term::new(3), Payload::Blank)],
    );
    let ended = core.last();
    let base = Base::new(
        Position::new(Index::new(5), Term::new(2)),
        Some((Index::new(1), Members::new(group(3), BTreeSet::new()))),
    );
    let message = Message::Snapshot {
        term: Term::new(4),
        base: base.clone(),
    };
    let from = node(1);
    let _step = core.handle(Event::Received { from, message });
    assert_eq!(core.last(), base.last());
    assert_eq!(core.hard().ended(), ended);
}

/// n1's snapshot ends in an entry of term 1 that a leader of term 3
/// committed. Its disk lost its term, so it hears the leader of term 2,
/// whose late append has another entry in that place.
#[test]
fn a_late_append_puts_nothing_in_the_place_of_what_is_committed() {
    let base = Base::new(
        Position::new(Index::new(3), Term::new(1)),
        Some((Index::new(1), Members::new(group(3), BTreeSet::new()))),
    );
    let hard = Hard::new(Term::new(1), None);
    let mut core = Core::recover(config(1, 3), hard, base.clone(), Vec::new());
    let blank = |term| Entry::new(Term::new(term), Payload::Blank);
    let append = |prev, entries| Message::Append(append(prev, entries));
    let from = node(2);
    let prev = Position::new(Index::new(2), Term::new(1));
    for entries in [vec![blank(2)], vec![blank(2), blank(2)]] {
        let message = append(prev, entries);
        let step = core.handle(Event::Received { from, message });
        assert_eq!(core.last(), base.last(), "it takes nothing");
        assert!(step.sends().is_empty(), "and answers nothing");
    }
    let message = append(prev, vec![blank(1), blank(2)]);
    let _step = core.handle(Event::Received { from, message });
    assert_eq!(core.last(), Position::new(Index::new(4), Term::new(2)));
}

fn append(prev: Position, entries: Vec<Entry>) -> Append {
    Append::new(Term::new(2), prev, entries, Index::ZERO)
}

/// `from`, which leads `term`, sends n1 `count` entries of its own after the
/// second, as to `incarnation`.
fn leads(cluster: &mut Cluster, (from, term): (u64, u64), count: usize, to: Incarnation) {
    let term = Term::new(term);
    let entries = vec![Entry::new(term, Payload::Blank); count];
    let prev = Position::new(Index::new(2), Term::new(1));
    let append = Append::new(term, prev, entries, Index::ZERO).addressed(Some(to));
    answer(cluster, from, Message::Append(append));
}

#[test]
fn a_damaged_follower_is_whole_once_its_disk_holds_the_log_of_a_leader_that_heard_from_it() {
    let mut cluster = lost(Recall::Damaged);
    leads(&mut cluster, (2, 2), 2, OWN);
    assert_eq!(first(&cluster).recall(), Recall::Damaged, "not on disk yet");
    cluster.sync(node(1));
    assert_eq!(first(&cluster).recall(), Recall::Whole);
    assert_eq!(first(&cluster).hard().renewed(), Index::new(4));
}

/// The log that took its place may lack what the replica acknowledged.
#[test]
fn a_damaged_follower_whose_log_was_cut_since_is_not_whole_by_its_length() {
    let mut cluster = lost(Recall::Damaged);
    leads(&mut cluster, (2, 2), 2, OWN);
    leads(&mut cluster, (3, 3), 2, Incarnation::new(0));
    cluster.sync(node(1));
    let core = first(&cluster);
    assert_eq!(core.durable(), Index::new(4));
    assert_eq!(core.recall(), Recall::Damaged, "n3 did not hear from it");
}
