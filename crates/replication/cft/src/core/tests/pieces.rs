//! What a leader sends to a follower that is behind: pieces of its log, and
//! no more of them than it may have under way.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

use super::{Cluster, HEARTBEAT, committed_at_1000, deliver, node};
use crate::core::config::{Flow, PRESENT};
use crate::core::{CompactError, Core, Event, Hard, Recall, Standing, Time};
use crate::log::{Base, Entry, Fast, FastId, Log, Payload};
use crate::message::{Answer, Append, Message, Reach, Voice};
use crate::position::{Index, Position, Term};

/// The most in one append.
const PIECE: usize = Flow::USUAL.piece();

/// What each command weighs: a quarter of a piece, less what goes with it.
const COMMAND: usize = (PIECE >> 2) - 16;

/// How many of them a leader has under way to a follower at most.
const AHEAD: usize = 128;

/// n1 leads, and has `count` more entries than n2 and n3 were sent. What it
/// sent them is lost.
fn behind(count: usize) -> Cluster {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    propose(&mut cluster, count);
    cluster.flight.clear();
    cluster
}

fn propose(cluster: &mut Cluster, count: usize) {
    let leader = cluster.replicas.get_mut(&node(1)).unwrap();
    let commands = (0..count).map(|_| vec![7_u8; COMMAND]);
    let (_, step) = leader.core.propose(commands).unwrap();
    cluster.carry(node(1), step);
}

/// The appends that n1 sent n2 and that are under way, off the network.
fn sent(cluster: &mut Cluster) -> Vec<Append> {
    std::mem::take(&mut cluster.flight)
        .into_iter()
        .filter_map(|(_, to, message)| {
            if let Message::Append(append) = message {
                (to == node(2)).then_some(append)
            } else {
                None
            }
        })
        .collect()
}

/// n2 answers an append n1 stamped at `stamp`.
fn answer(cluster: &mut Cluster, answer: Answer, stamp: Time) {
    let core = &cluster.replicas[&node(2)].core;
    let message = Message::Ack {
        term: core.term(),
        answer,
        stamp: Some(stamp),
        incarnation: core.hard().incarnation(),
        voice: Voice::Counts,
    };
    let from = node(2);
    cluster.handle(node(1), Event::Received { from, message });
}

fn heartbeat(cluster: &mut Cluster, beats: u64) -> Time {
    let at = Time::from_millis(beats.saturating_mul(HEARTBEAT).saturating_add(1000));
    cluster.handle(node(1), Event::Tick(at));
    at
}

fn entries(appends: &[Append]) -> usize {
    appends.iter().map(|append| append.entries().len()).sum()
}

#[test]
fn a_leader_sends_its_log_in_pieces() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    propose(&mut cluster, 9);
    let appends = sent(&mut cluster);
    let shape: Vec<_> = appends
        .iter()
        .map(|append| {
            (
                append.prev().index().get(),
                append.entries().len(),
                append.reach(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            (2, 4, Reach::Short),
            (6, 4, Reach::Short),
            (10, 1, Reach::End)
        ]
    );
}

#[test]
fn an_entry_heavier_than_a_piece_goes_alone() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    let leader = cluster.replicas.get_mut(&node(1)).unwrap();
    let commands = [vec![1_u8], vec![2; PIECE + 1], vec![3]];
    let (_, step) = leader.core.propose(commands).unwrap();
    cluster.carry(node(1), step);
    let counts: Vec<_> = sent(&mut cluster)
        .iter()
        .map(|a| a.entries().len())
        .collect();
    assert_eq!(counts, [1, 1, 1]);
}

#[test]
fn a_follower_that_does_not_answer_is_sent_no_more_than_a_window() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    propose(&mut cluster, 2 * AHEAD);
    let first = sent(&mut cluster);
    assert!(
        (AHEAD - 4..=AHEAD).contains(&entries(&first)),
        "{} entries",
        entries(&first)
    );
    propose(&mut cluster, 1);
    assert_eq!(sent(&mut cluster), [], "nor when the log grows");
    let _at = heartbeat(&mut cluster, 1);
    let beat = sent(&mut cluster);
    let last = first.last().unwrap().last();
    assert_eq!(beat.len(), 1, "a heartbeat alone goes");
    assert_eq!(entries(&beat), 0);
    assert_eq!(beat[0].prev().index(), last, "after all it was sent");
    assert_eq!(beat[0].reach(), Reach::Short, "the log goes on");
    // Each piece it answers makes room for another.
    answer(
        &mut cluster,
        Answer::Holds(first[0].last()),
        Time::from_millis(1000),
    );
    let next = sent(&mut cluster);
    assert_eq!(entries(&next), first[0].entries().len());
    assert_eq!(next[0].prev().index(), last);
}

/// An append takes more than its entries: many small ones fill the window too.
#[test]
fn a_follower_that_does_not_answer_is_sent_so_many_small_appends() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    let mut count = 0;
    for _ in 0..(16 << 10) + 100 {
        let leader = cluster.replicas.get_mut(&node(1)).unwrap();
        let (_, step) = leader.core.propose([vec![7_u8]]).unwrap();
        cluster.carry(node(1), step);
        count += entries(&sent(&mut cluster));
    }
    assert!((15 << 10..=16 << 10).contains(&count), "{count} appends");
}

/// What is under way to a follower that lacked something fills a piece, with
/// what the append takes besides its entries.
#[test]
fn a_leader_that_went_back_sends_a_piece_and_no_more() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    let leader = cluster.replicas.get_mut(&node(1)).unwrap();
    let commands = (0..3).map(|_| vec![7_u8; PIECE - 1024 - 16]);
    let (_, step) = leader.core.propose(commands).unwrap();
    cluster.carry(node(1), step);
    cluster.flight.clear();
    let at = Time::from_millis(1000);
    answer(&mut cluster, Answer::Lacks(Index::new(2)), at);
    assert_eq!(entries(&sent(&mut cluster)), 1);
}

/// That a follower still holds what it held as the leader went back says
/// nothing of what was sent since.
#[test]
fn a_leader_waits_for_an_answer_to_what_it_sent_since_it_went_back() {
    let mut cluster = behind(3 * 4);
    let (end, at) = (Index::new(2), Time::from_millis(1000));
    answer(&mut cluster, Answer::Lacks(end), at);
    assert_eq!(entries(&sent(&mut cluster)), 4);
    answer(&mut cluster, Answer::Holds(end), at);
    assert_eq!(entries(&sent(&mut cluster)), 0);
}

#[test]
fn a_leader_goes_back_once_for_what_was_lost_together() {
    let mut cluster = behind(3 * 4);
    let end = Index::new(2);
    let at = Time::from_millis(1000);
    answer(&mut cluster, Answer::Lacks(end), at);
    let again = sent(&mut cluster);
    assert_eq!(entries(&again), 4, "a piece, until it is known to come");
    assert_eq!(again[0].prev().index(), end);
    for _ in 0..3 {
        answer(&mut cluster, Answer::Lacks(end), at);
        assert_eq!(sent(&mut cluster), [], "it answers what went before");
    }
    // The first piece comes: the rest follows it at once.
    answer(&mut cluster, Answer::Holds(again[0].last()), at);
    let rest = sent(&mut cluster);
    assert_eq!(entries(&rest), 8);
    assert_eq!(rest.last().unwrap().reach(), Reach::End);
}

#[test]
fn a_leader_goes_back_again_for_what_it_sent_since() {
    let mut cluster = behind(3 * 4);
    let end = Index::new(2);
    answer(&mut cluster, Answer::Lacks(end), Time::from_millis(1000));
    assert_eq!(entries(&sent(&mut cluster)), 4);
    // That is lost too, which n2 tells at the next heartbeat.
    let at = heartbeat(&mut cluster, 1);
    assert_eq!(entries(&sent(&mut cluster)), 0, "no room for more");
    answer(&mut cluster, Answer::Lacks(end), at);
    assert_eq!(entries(&sent(&mut cluster)), 4, "once more");
}

#[test]
fn a_leader_goes_back_further_at_once() {
    let mut cluster = behind(3 * 4);
    let at = Time::from_millis(1000);
    answer(&mut cluster, Answer::Lacks(Index::new(2)), at);
    drop(sent(&mut cluster));
    answer(&mut cluster, Answer::Lacks(Index::new(1)), at);
    let again = sent(&mut cluster);
    assert_eq!(again[0].prev().index(), Index::new(1), "it lacks more");
}

#[test]
fn a_follower_far_behind_catches_up() {
    let mut cluster = behind(AHEAD + 9);
    for beats in 1..60 {
        let _at = heartbeat(&mut cluster, beats);
        for _ in 0..4 {
            deliver(&mut cluster);
            cluster.sync(node(1));
            cluster.sync(node(2));
            cluster.sync(node(3));
        }
    }
    let last = cluster.replicas[&node(1)].core.log.last_index();
    assert_eq!(last, Index::new(2 + 128 + 9));
    for id in 1..=3 {
        assert_eq!(cluster.replicas[&node(id)].core.commit(), last, "n{id}");
    }
    assert_eq!(cluster.replicas[&node(1)].core.standing(), Standing::Leader);
}

/// A replica that forgot is whole once it holds the leader's log to its
/// end: a piece that stops before says nothing of the rest.
#[test]
fn a_piece_that_stops_short_heals_nothing() {
    let mut cluster = super::loose::loose_commit();
    cluster.flight.clear();
    cluster.crash(node(2));
    let core = &mut cluster.replicas.get_mut(&node(2)).unwrap().core;
    assert_eq!(core.hard().recall(), Recall::Forgetful);
    let reaching = |reach| {
        let own = core.hard().incarnation();
        Append::new(
            core.term(),
            Position::ORIGIN,
            vec![super::founding(3)],
            Index::ZERO,
        )
        .addressed(Some(own))
        .reaching(reach)
    };
    let (short, whole) = (reaching(Reach::Short), reaching(Reach::End));
    for (append, recall) in [(short, Recall::Forgetful), (whole, Recall::Whole)] {
        let message = Message::Append(append);
        let from = node(1);
        let _step = core.handle(Event::Received { from, message });
        assert_eq!(core.hard().recall(), recall);
    }
}

/// What follows a snapshot goes once the follower took it: until then it
/// can only answer that it lacks what comes before.
#[test]
fn what_follows_a_snapshot_waits_for_it() {
    let mut cluster = super::compacted();
    cluster.flight.clear();
    cluster.propose();
    let at = heartbeat(&mut cluster, 1);
    cluster.flight.clear();
    let core = &cluster.replicas[&node(3)].core;
    let lacks = Message::Ack {
        term: core.term(),
        answer: Answer::Lacks(Index::ZERO),
        stamp: Some(at),
        incarnation: core.hard().incarnation(),
        voice: Voice::Counts,
    };
    let received = |from, message| Event::Received { from, message };
    cluster.handle(node(1), received(node(3), lacks));
    let sent = std::mem::take(&mut cluster.flight).into_iter();
    let snapshot: Vec<Message> = sent
        .filter_map(|(_, to, message)| (to == node(3)).then_some(message))
        .collect();
    assert!(
        matches!(snapshot.as_slice(), [Message::Snapshot { .. }]),
        "{snapshot:?}"
    );
    let [taken] = <[Message; 1]>::try_from(snapshot).unwrap();
    cluster.propose();
    let mut more = cluster.flight.iter().map(|(_, _, message)| message);
    assert!(
        !more.any(|message| matches!(message, Message::Snapshot { .. })),
        "it is on its way"
    );
    cluster.flight.clear();
    cluster.handle(node(3), received(node(1), taken));
    for beats in 2..5 {
        let _at = heartbeat(&mut cluster, beats);
        deliver(&mut cluster);
        cluster.sync(node(3));
        deliver(&mut cluster);
    }
    let log = &cluster.replicas[&node(3)].core.log;
    assert_eq!(log.last_index(), Index::new(5), "the snapshot and the rest");
    assert_eq!(log.after(Index::new(3)).len(), 2);
}

/// n2 leads term 3 over three entries of term 1, and n3's log ends in one of
/// term 2 in place of the last two.
fn n3_ends_in_term_2() -> (Core, Vec<Entry>) {
    let entry = |term| Entry::new(Term::new(term), Payload::Blank);
    let log = vec![super::founding(3), entry(1), entry(2)];
    let hard = Hard::new(Term::new(2), None);
    let core = Core::recover(super::config(3, 1), hard, Base::default(), log);
    (core, vec![entry(1), entry(1), entry(3)])
}

/// Hands `core` what the leader n2 of term 3 sends from `after` on, and
/// returns the answers.
fn hand(core: &mut Core, after: Position, entries: &[Entry]) -> Vec<Answer> {
    let term = Term::new(3);
    let append = Append::new(term, after, entries.to_vec(), Index::ZERO).reaching(Reach::Short);
    let message = Message::Append(append);
    let from = node(2);
    let step = core.handle(Event::Received { from, message });
    let (_, _, _, _, sends, _) = step.into_parts();
    sends
        .into_iter()
        .filter_map(|outgoing| {
            if let Message::Ack { answer, .. } = outgoing.message() {
                Some(*answer)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn pieces_that_cut_the_log_wait_for_an_entry_of_the_leaders_term() {
    let (mut core, entries) = n3_ends_in_term_2();
    let at = |index| Position::new(Index::new(index), Term::new(1));
    let ended = core.log.last();
    let took = |index| vec![Answer::Took(Index::new(index))];
    assert_eq!(hand(&mut core, at(2), &entries[..1]), took(3));
    assert_eq!(core.log.last(), ended, "its log stays");
    assert_eq!(hand(&mut core, at(3), &[]), took(3), "a heartbeat after it");
    assert_eq!(
        hand(&mut core, at(4), &entries[2..]),
        [Answer::Lacks(Index::new(3))],
        "one was lost before it"
    );
    assert_eq!(hand(&mut core, at(3), &entries[1..2]), took(4));
    assert_eq!(hand(&mut core, at(2), &entries[..1]), took(4), "once more");
    assert_eq!(core.log.last(), ended);
    let _written = hand(&mut core, at(4), &entries[2..]);
    assert_eq!(core.log.after(Index::new(2)), entries, "all at once");
}

/// The leader went back further than the pieces that came begin.
#[test]
fn a_piece_before_those_that_came_takes_their_place() {
    let (mut core, entries) = n3_ends_in_term_2();
    let ended = core.log.last();
    let at = |index, term| Position::new(Index::new(index), Term::new(term));
    let took = |index| vec![Answer::Took(Index::new(index))];
    assert_eq!(hand(&mut core, at(2, 1), &entries[..2]), took(4));
    let earlier = [entries[0].clone(), entries[0].clone()];
    assert_eq!(hand(&mut core, at(1, 0), &earlier), took(3));
    assert_eq!(core.log.last(), ended);
    let _written = hand(&mut core, at(3, 1), &entries[1..]);
    assert_eq!(core.log.after(Index::new(2)), entries, "all at once");
}

#[test]
fn a_later_leader_starts_the_pieces_over() {
    let (mut core, entries) = n3_ends_in_term_2();
    let at = Position::new(Index::new(2), Term::new(1));
    drop(hand(&mut core, at, &entries[..1]));
    let entry = Entry::new(Term::new(4), Payload::Blank);
    let message = Message::Append(Append::new(Term::new(4), at, vec![entry], Index::ZERO));
    let from = node(1);
    let _step = core.handle(Event::Received { from, message });
    let last = Position::new(Index::new(3), Term::new(4));
    assert_eq!(core.log.last(), last);
}

/// The leader goes on with what follows a piece the follower took aside.
#[test]
fn a_leader_goes_on_after_what_a_follower_took_aside() {
    let mut cluster = behind(3 * 4);
    let at = Time::from_millis(1000);
    answer(&mut cluster, Answer::Lacks(Index::new(2)), at);
    let first = sent(&mut cluster);
    let matched = cluster.replicas[&node(1)].core.commit();
    answer(&mut cluster, Answer::Took(first[0].last()), at);
    assert_eq!(entries(&sent(&mut cluster)), 8);
    cluster.sync(node(1));
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        matched,
        "it counts for nothing"
    );
}

/// A follower that took all there is aside is sent nothing for it: each empty
/// append would have it answer again.
#[test]
fn a_leader_sends_nothing_to_a_follower_that_took_it_all() {
    let mut cluster = behind(4);
    let at = Time::from_millis(1000);
    answer(&mut cluster, Answer::Lacks(Index::new(2)), at);
    let all = sent(&mut cluster);
    assert_eq!(entries(&all), 4);
    let last = all.last().unwrap().last();
    answer(&mut cluster, Answer::Took(last), at);
    assert_eq!(sent(&mut cluster), []);
}

/// Entries before its log's start a follower cannot compare: a piece of
/// those tells it nothing of what it holds. It says that the piece came, or
/// the leader would wait for that and never send the next.
#[test]
fn a_piece_before_the_logs_start_verifies_nothing() {
    let one = Term::new(1);
    let base = super::compacted().replicas[&node(1)].base.clone();
    assert_eq!(base.last(), Position::new(Index::new(3), one));
    let hard = Hard::new(one, None);
    let mut core = Core::recover(super::config(3, 1), hard, base, Vec::new());
    let piece = [Entry::new(one, Payload::Blank)];
    let after = Position::new(Index::new(1), Term::ZERO);
    let took = [Answer::Took(Index::new(2))];
    assert_eq!(hand(&mut core, after, &piece), took);
    let last = Position::new(Index::new(3), one);
    let holds = Answer::Holds(Index::new(3));
    assert_eq!(hand(&mut core, last, &[]), [holds]);
}

/// A follower started again from its snapshot, and the leader of a later term
/// went back to the entries before it, on an answer from before. It goes on
/// to where the follower's log starts, and sends it what follows.
#[test]
fn a_leader_goes_on_past_what_is_before_a_followers_start() {
    let mut cluster = behind(8);
    let _at = heartbeat(&mut cluster, 1);
    cluster.now = Time::from_millis(1050);
    beat(&mut cluster, 30);
    let last = Index::new(10);
    for id in 1..=3 {
        assert_eq!(cluster.replicas[&node(id)].core.commit(), last);
        cluster.crash(node(id));
    }
    cluster.flight.clear();
    while cluster.leader().is_none() {
        beat(&mut cluster, 1);
    }
    beat(&mut cluster, 30);
    let leader = cluster.leader().unwrap();
    let behind = [1, 2, 3].map(node).into_iter().find(|id| *id != leader);
    let behind = behind.unwrap();
    cluster.compact(behind);
    let core = &cluster.replicas[&behind].core;
    let message = Message::Ack {
        term: core.term(),
        answer: Answer::Lacks(Index::new(2)),
        stamp: Some(cluster.now),
        incarnation: core.hard().incarnation(),
        voice: Voice::Counts,
    };
    let from = behind;
    cluster.handle(leader, Event::Received { from, message });
    cluster.flight.clear();
    cluster.crash(behind);
    cluster.propose();
    beat(&mut cluster, 300);
    assert_eq!(cluster.leader(), Some(leader));
    let sent = cluster.replicas[&leader].core.last();
    assert_eq!(cluster.replicas[&behind].core.last(), sent);
}

/// Time passes `steps` times, and all that is sent arrives.
fn beat(cluster: &mut Cluster, steps: usize) {
    for _ in 0..steps {
        cluster.now = Time::from_millis(cluster.now.as_millis().saturating_add(10));
        let now = cluster.now;
        for id in [1, 2, 3].map(node) {
            cluster.handle(id, Event::Tick(now));
            cluster.sync(id);
        }
        deliver(cluster);
    }
}

/// The writes a leader took back and its blank entry go together, however
/// heavy.
#[test]
fn a_piece_ends_with_the_blank_entry_after_what_a_leader_took_back() {
    let mut log = Log::default();
    let write = |term, write| {
        let id = FastId::new(1, write);
        let fast = Fast::new(id, [vec![1]], vec![0; COMMAND]);
        Entry::new(Term::new(term), Payload::Fast(fast))
    };
    let _first = log.push(super::founding(3));
    for at in 0..6 {
        let _at = log.push(write(1, at));
    }
    let _blank = log.push(Entry::new(Term::new(1), Payload::Blank));
    for at in 6..12 {
        let _at = log.push(write(1, at));
    }
    let count = |after| log.piece(Index::new(after), PIECE).len();
    assert_eq!(count(0), 8, "past a piece, to the blank entry");
    assert_eq!(count(3), 5);
    assert_eq!(count(8), 4, "writes after it go as others do");
    let ends = |index| log.may_end(Index::new(index));
    assert!(ends(1) && ends(8) && ends(9) && ends(14));
    assert!(!ends(2) && !ends(7), "before the blank entry");
}

/// Nor does a snapshot end among them.
#[test]
fn no_snapshot_ends_among_what_a_leader_took_back() {
    let one = Term::new(1);
    let fast = Fast::new(FastId::new(1, 1), [vec![1]], vec![7]);
    let log = [Payload::Fast(fast), Payload::Blank].map(|payload| Entry::new(one, payload));
    let log = std::iter::once(super::founding(3)).chain(log).collect();
    let hard = Hard::new(one, None);
    let mut core = Core::recover(super::config(3, 1), hard, Base::default(), log);
    let after = Position::new(Index::new(3), one);
    let append = Append::new(one, after, Vec::new(), Index::new(3));
    let message = Message::Append(append);
    let from = node(1);
    let _step = core.handle(Event::Received { from, message });
    assert_eq!(core.commit(), Index::new(3));
    let refused = Err(CompactError::Opening);
    assert_eq!(core.compactable(Index::new(2)), refused);
    core.shed(Index::new(2));
    assert_eq!(core.compactable(Index::new(3)), Ok(()));
}

/// Gives each replica room for commands of so many bytes in memory.
pub(super) fn room(cluster: &mut Cluster, bytes: u64) {
    for replica in cluster.replicas.values_mut() {
        let config = replica.config.clone().within(bytes);
        replica.config = config.clone();
        replica.core.config = config;
    }
}

/// Has a few heartbeats pass, and all that goes between those of `among`
/// come, which sync their disks at once.
fn exchange(cluster: &mut Cluster, beats: std::ops::Range<u64>, among: &[u64]) {
    let has = |id: &NodeId| among.iter().any(|n| node(*n) == *id);
    for beat in beats {
        let _at = heartbeat(cluster, beat);
        for _ in 0..4 {
            let flight = &mut cluster.flight;
            flight.retain(|(from, to, _)| has(from) && has(to));
            deliver(cluster);
            for n in among {
                cluster.sync(node(*n));
            }
        }
    }
}

#[test]
fn a_follower_without_room_takes_no_more_than_is_under_way() {
    let count = 2 * AHEAD;
    let mut cluster = behind(count);
    let last = |of: &Cluster, n| of.replicas[&node(n)].core.log.last_index();
    // n3 has it all first, so that the leader commits it without n2.
    exchange(&mut cluster, 1..10, &[1, 3]);
    let all = last(&cluster, 1);
    assert_eq!(cluster.replicas[&node(1)].core.commit(), all);
    let room = u64::try_from(8 * COMMAND).unwrap();
    let small = cluster.replicas.get_mut(&node(2)).unwrap();
    small.core.config = small.config.clone().within(room);
    exchange(&mut cluster, 10..30, &[1, 2, 3]);
    let took = last(&cluster, 2);
    let most = Index::new(2).plus(AHEAD + 8).unwrap();
    assert!(Index::new(10) <= took && took <= most, "{took:?}");
    // It answers all the same, and the leader needs it for what is new.
    assert_eq!(cluster.replicas[&node(1)].core.standing(), Standing::Leader);
    // A snapshot in place of what it has makes room for more.
    let full = cluster.replicas.get_mut(&node(2)).unwrap();
    let _step = full.core.compact(took).unwrap();
    exchange(&mut cluster, 30..31, &[1, 2, 3]);
    assert!(last(&cluster, 2) > took);
}

#[test]
fn what_a_follower_let_go_since_its_snapshot_takes_its_room_too() {
    let mut cluster = behind(2 * AHEAD);
    let last = |of: &Cluster, n| of.replicas[&node(n)].core.log.last_index();
    exchange(&mut cluster, 1..10, &[1, 3]);
    let small = cluster.replicas.get_mut(&node(2)).unwrap();
    let room = u64::try_from(8 * COMMAND).unwrap();
    small.core.config = small.config.clone().within(room);
    exchange(&mut cluster, 10..30, &[1, 2, 3]);
    let took = last(&cluster, 2);
    let shed = cluster.replicas.get_mut(&node(2)).unwrap();
    shed.core.log.spread(took);
    shed.core.shed(took);
    assert!(shed.core.log.tail().is_empty());
    exchange(&mut cluster, 30..50, &[1, 2, 3]);
    assert_eq!(last(&cluster, 2), took);
    let full = &cluster.replicas[&node(2)].core;
    assert!(full.grew() >= room, "{} bytes", full.grew());
}

#[test]
fn a_leader_knows_who_is_up_and_has_the_log_past_its_snapshot() {
    let mut cluster = committed_at_1000();
    exchange(&mut cluster, 1..3, &[1, 2, 3]);
    let abreast = |of: &Cluster, n| of.replicas[&node(n)].core.abreast();
    assert_eq!(abreast(&cluster, 1), BTreeSet::from([node(2), node(3)]));
    assert_eq!(abreast(&cluster, 2), BTreeSet::new(), "it does not lead");
    propose(&mut cluster, 1);
    exchange(&mut cluster, 3..5, &[1, 2]);
    let leader = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let commit = leader.commit();
    let _step = leader.compact(commit).unwrap();
    assert_eq!(
        abreast(&cluster, 1),
        BTreeSet::from([node(2)]),
        "n3 lacks it"
    );
    let later = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    later.now = later.now.after(PRESENT);
    assert_eq!(abreast(&cluster, 1), BTreeSet::new(), "none was heard from");
}

#[test]
fn a_follower_without_room_tells_of_what_is_not_committed() {
    let mut cluster = committed_at_1000();
    let small = cluster.replicas.get_mut(&node(2)).unwrap();
    small.core.config = small.config.clone().within(0);
    propose(&mut cluster, 8);
    exchange(&mut cluster, 1..3, &[1, 2]);
    let core = &cluster.replicas[&node(1)].core;
    assert_eq!(core.commit(), Index::new(10), "a quorum needs n2");
}
