//! Replicas on no threads of their own: a test paces them, with a clock,
//! disks and a network that move only when it says.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future as _;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_wal::Options;

use super::{Fragile, Post, Record, Wire, node};
use crate::core::{Config, Flow, Patience, Time};
use crate::journal::Journal;
use crate::log::{Fast, FastId, Payload};
use crate::members::Part;
use crate::node::{
    Clock, Compaction, Handle, Link, Mail, Node, Outcome, Pace, Start, Stopped, Syncs, Trail,
    Trailed,
};
use crate::position::Index;

/// A clock that moves only when the test moves it.
#[derive(Clone, Default)]
struct Manual(Arc<AtomicU64>);

impl Manual {
    fn pass(&self, millis: u64) {
        let _before = self.0.fetch_add(millis, Ordering::SeqCst);
    }
}

impl Clock for Manual {
    fn now(&self) -> Time {
        Time::from_millis(self.0.load(Ordering::SeqCst))
    }
}

/// Paced replicas, a clock and the messages in flight, delivered only
/// when the test turns.
pub(super) struct Paced {
    clock: Manual,
    nodes: BTreeMap<NodeId, (Node, Pace)>,
    machines: BTreeMap<NodeId, Record>,
    posts: mpsc::Receiver<Post>,
    /// Every message delivered, in order.
    delivered: Vec<String>,
    /// Who no message comes from or gets to.
    away: Option<NodeId>,
    dir: tempfile::TempDir,
}

impl Paced {
    pub(super) fn new(voters: u64) -> Self {
        Self::starting(voters, |_, start, _| start)
    }

    /// Replicas that each start as `started` makes of how it would, which gets
    /// the directory they are in too.
    fn starting(
        voters: u64,
        started: impl Fn(NodeId, Start<Wire, Record>, &Path) -> Start<Wire, Record>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Manual::default();
        let (post, posts) = mpsc::channel();
        let (mut nodes, mut machines) = (BTreeMap::new(), BTreeMap::new());
        for id in (1..=voters).map(node) {
            let config = Config::new(id, Patience::new(30, 60), 10, id.get());
            let journal = dir.path().join(id.get().to_string());
            let opened = Journal::open(journal, Options::default()).unwrap();
            let wire = Wire {
                me: id,
                post: post.clone(),
            };
            let machine = machines.entry(id).or_insert_with(Record::default).clone();
            let start = Start::new(config, opened, wire, machine);
            let start = started(id, start, dir.path());
            let _none = nodes.insert(id, Node::paced(start, clock.clone()).unwrap());
        }
        Self {
            clock,
            nodes,
            machines,
            posts,
            delivered: Vec::new(),
            away: None,
            dir,
        }
    }

    pub(super) fn handle(&self, id: u64) -> Handle {
        self.nodes[&node(id)].0.handle()
    }

    /// No message comes from `id`, or gets to it, from now on.
    pub(super) fn cut_off(&mut self, id: u64) {
        self.away = Some(node(id));
    }

    pub(super) fn machine(&self, id: u64) -> &Record {
        &self.machines[&node(id)]
    }

    /// One turn: the clock moves a pulse, every replica looks at it and
    /// syncs its disk, and every message sent so far arrives.
    pub(super) fn turn(&mut self) {
        self.turn_but_for(&[]);
    }

    /// One turn, in which the disks of `slow` sync nothing.
    fn turn_but_for(&mut self, slow: &[NodeId]) {
        self.clock.pass(5);
        for (id, (_, pace)) in &self.nodes {
            let _next = pace.tick();
            if !slow.contains(id) {
                pace.sync();
            }
        }
        let posts: Vec<Post> = self.posts.try_iter().collect();
        for (to, from, mail) in posts {
            if self.away.is_some_and(|away| [to, from].contains(&away)) {
                continue;
            }
            self.delivered.push(format!("{from}->{to} {mail:?}"));
            if let Some((started, _)) = self.nodes.get(&to) {
                started.handle().deliver(from, mail);
            }
        }
    }

    /// Turns until `ticket` answers, at most `turns` times.
    pub(super) fn until<T>(&mut self, ticket: &crate::node::Ticket<T>, turns: usize) -> Option<T> {
        for _ in 0..turns {
            if let Some(answer) = ticket.try_take() {
                return Some(answer);
            }
            self.turn();
        }
        ticket.try_take()
    }
}

/// Founds a shard of three and commits a command, as the test paces it:
/// what was delivered, in order.
fn found_and_commit() -> Vec<String> {
    let mut paced = Paced::new(3);
    let founding = paced.handle(1).found((1..=3).map(node).collect());
    let unsettled = paced.handle(1).status().unwrap();
    assert!(!unsettled.settled(), "the founding is under way");
    assert_eq!(
        paced.until(&founding, 200),
        Some(Outcome::Committed(Index::new(1))),
        "the founding entry commits"
    );
    let proposed = paced.handle(1).propose(b"a".to_vec());
    assert!(
        matches!(paced.until(&proposed, 200), Some(Outcome::Applied(_, ()))),
        "the founder leads and commits a command"
    );
    paced.delivered
}

#[test]
fn a_paced_shard_runs_the_same_way_every_time() {
    let first = found_and_commit();
    assert!(!first.is_empty(), "the replicas spoke");
    assert_eq!(found_and_commit(), first, "and said the same, in order");
}

/// Founds a shard of three led by its founder, whose others are then gone,
/// and has it propose a command that commits nowhere: the shard, and the
/// ticket.
fn forsaken() -> (Paced, crate::node::Ticket<Outcome>) {
    let mut paced = Paced::new(3);
    let founding = paced.handle(1).found((1..=3).map(node).collect());
    assert!(paced.until(&founding, 200).is_some(), "founded");
    let others = paced.nodes.split_off(&node(2));
    let proposed = paced.handle(1).propose(b"a".to_vec());
    for (gone, _) in others.into_values() {
        assert!(gone.stop().is_ok(), "stops");
    }
    (paced, proposed)
}

#[test]
fn a_leader_whose_quorum_is_gone_for_good_answers_that_it_does_not_know() {
    let (mut paced, proposed) = forsaken();
    // It steps down after 60 ms, and gives up 32 times as long after it
    // last led: a turn takes 5 ms.
    assert_eq!(paced.until(&proposed, 384), None, "a quorum may come back");
    let status = paced.handle(1).status().unwrap();
    assert_eq!(status.leader(), None, "it leads no more");
    assert_eq!(
        paced.until(&proposed, 32),
        Some(Outcome::Unknown),
        "the command may commit or not"
    );
}

/// Counts how often it was woken.
#[derive(Default)]
struct Woken(AtomicUsize);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        let _before = self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn an_awaited_ticket_wakes_its_task_once_answered() {
    let mut paced = Paced::new(1);
    let woken = Arc::new(Woken::default());
    let waker = Waker::from(Arc::clone(&woken));
    let mut cx = Context::from_waker(&waker);
    let mut founding = pin!(paced.handle(1).found(std::iter::once(node(1)).collect()));
    assert!(founding.as_mut().poll(&mut cx).is_pending(), "not yet");
    for _ in 0..100 {
        if woken.0.load(Ordering::SeqCst) > 0 {
            break;
        }
        paced.turn();
    }
    assert_eq!(woken.0.load(Ordering::SeqCst), 1, "woken once");
    assert_eq!(
        founding.as_mut().poll(&mut cx),
        Poll::Ready(Some(Outcome::Committed(Index::new(1)))),
        "with the answer"
    );
}

#[test]
fn a_paced_replica_that_crashes_loses_what_it_did_not_sync() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    let first = paced.handle(1).propose(b"kept".to_vec());
    assert!(
        matches!(paced.until(&first, 100), Some(Outcome::Applied(..))),
        "a command commits once synced"
    );
    let lost = paced.handle(1).propose(b"lost".to_vec());
    let (_, pace) = &paced.nodes[&node(1)];
    assert_eq!(format!("{pace:?}"), "Pace", "it names itself");
    pace.crash();
    assert_eq!(lost.try_take(), None, "nothing came of it");
    let (started, _) = paced.nodes.remove(&node(1)).unwrap();
    assert!(started.stop().is_ok(), "the crash is no failure");
    let journal = paced.dir.path().join("1");
    let (_, recovered) = Journal::open(journal, Options::default()).unwrap();
    let commands: Vec<&[u8]> = recovered
        .entries
        .iter()
        .filter_map(|entry| match entry.payload() {
            Payload::Command(command) => Some(&**command),
            Payload::Blank
            | Payload::Firm(_)
            | Payload::Change(_)
            | Payload::Fast(_)
            | Payload::Drop(_) => None,
        })
        .collect();
    assert_eq!(commands, vec![b"kept".as_slice()], "only what it synced");
}

#[test]
fn a_paced_replica_syncs_what_it_has_when_stopped() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    let (started, _) = paced.nodes.remove(&node(1)).unwrap();
    let handle = started.handle();
    let _unsynced = handle.propose(b"queued".to_vec());
    assert!(started.stop().is_ok());
    let journal = paced.dir.path().join("1");
    let (_, recovered) = Journal::open(journal, Options::default()).unwrap();
    assert!(
        recovered
            .entries
            .iter()
            .any(|entry| *entry.payload() == Payload::Command(b"queued".as_slice().into())),
        "the write it queued is on its disk"
    );
}

#[test]
fn a_crashed_replica_takes_no_more_work() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    let (_, pace) = &paced.nodes[&node(1)];
    pace.crash();
    let mut proposed = pin!(paced.handle(1).propose(b"late".to_vec()));
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(
        proposed.as_mut().poll(&mut cx),
        Poll::Ready(None),
        "a proposal ends at once"
    );
}

#[test]
fn a_status_tells_who_leads_and_how_far_each_member_holds_the_log() {
    let mut paced = Paced::new(3);
    let before = paced.handle(2).status().unwrap();
    assert_eq!(before.standing(), crate::core::Standing::Follower);
    assert_eq!(before.leader(), None, "nobody leads yet");
    assert!(before.everyone().is_empty(), "it is a member of nothing");
    assert_eq!(before.matched(node(1)), None, "a follower tracks nobody");
    assert_eq!(before.changed(), Index::ZERO, "no change named its members");
    let founding = paced.handle(1).found((1..=3).map(node).collect());
    assert!(
        paced.until(&founding, 200).is_some(),
        "the founding commits"
    );
    let proposed = paced.handle(1).propose(b"a".to_vec());
    let Some(Outcome::Applied(index, ())) = paced.until(&proposed, 200) else {
        panic!("the founder commits a command");
    };
    // The followers apply it once they hear of the commit.
    for _ in 0..5 {
        paced.turn();
    }
    let leader = paced.handle(1).status().unwrap();
    assert_eq!(leader.standing(), crate::core::Standing::Leader);
    assert_eq!(leader.leader(), Some(node(1)));
    assert!(leader.term().get() >= 1, "it took a term");
    assert_eq!(leader.commit(), index);
    assert_eq!(leader.last().index(), index);
    assert_eq!(leader.applied(), index);
    assert_eq!(leader.snapshotted(), Index::ZERO);
    assert_eq!(leader.shed(), index, "every disk holds what it applied");
    assert_eq!(leader.voters().len(), 3);
    assert_eq!(
        leader.everyone(),
        (1..=3).map(node).collect(),
        "everyone votes"
    );
    assert!(leader.settled(), "the founding committed");
    assert_eq!(leader.part(node(2)), Part::Voter);
    assert_eq!(leader.part(node(4)), Part::Stranger);
    assert_eq!(leader.changed(), Index::new(1), "the founding named them");
    assert_eq!(leader.matched(node(2)), Some(index), "n2's disk holds it");
    assert_eq!(leader.matched(node(3)), Some(index));
    assert_eq!(leader.matched(node(1)), None, "it does not track itself");
    let follower = paced.handle(2).status().unwrap();
    assert_eq!(follower.leader(), Some(node(1)), "n2 follows n1");
    assert_eq!(follower.applied(), index, "and applied the command");
    assert_eq!(follower.shed(), index, "which n1 told it every disk holds");
    assert_eq!(follower.matched(node(3)), None);
    let (stopped, _) = paced.nodes.remove(&node(3)).unwrap();
    let handle = stopped.handle();
    stopped.stop().unwrap();
    assert_eq!(handle.status(), None, "a stopped replica tells nothing");
}

#[test]
fn a_loose_paced_replica_that_crashes_keeps_what_it_wrote_and_comes_back_forgetful() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    paced
        .handle(1)
        .keep(Syncs::Every(Duration::from_secs(3600)));
    // Its pace syncs once at once, then not for an hour.
    paced.turn();
    let status = paced.handle(1).status().unwrap();
    assert_eq!(status.keeping(), crate::core::Keeping::Loose, "loose");
    let loose = paced.handle(1).propose(b"loose".to_vec());
    assert!(
        matches!(paced.until(&loose, 100), Some(Outcome::Applied(..))),
        "a command commits from memory"
    );
    for _ in 0..10 {
        paced.turn();
    }
    let (_, pace) = &paced.nodes[&node(1)];
    pace.crash();
    let (started, _) = paced.nodes.remove(&node(1)).unwrap();
    assert!(started.stop().is_ok(), "the crash is no failure");
    let journal = paced.dir.path().join("1");
    let opened = Journal::open(&journal, Options::default()).unwrap();
    assert!(
        opened.1.entries.iter().any(|entry| matches!(
            entry.payload(),
            Payload::Command(command) if **command == *b"loose"
        )),
        "the command was written at once, though not synced"
    );
    let (post, _posts) = mpsc::channel();
    let wire = Wire { me: node(1), post };
    let config = Config::new(node(1), Patience::new(30, 60), 10, 1);
    let start = Start::new(config, opened, wire, Record::default());
    let (again, _pace) = Node::paced(start, paced.clock.clone()).unwrap();
    let back = again.handle().status().unwrap();
    assert_eq!(
        back.recall(),
        crate::core::Recall::Forgetful,
        "it may have lost what it acknowledged"
    );
    assert!(again.stop().is_ok());
    let (_, recovered) = Journal::open(&journal, Options::default()).unwrap();
    assert_eq!(
        recovered.hard.incarnation().get(),
        2,
        "its new incarnation is on its disk before it starts"
    );
}

#[test]
fn proposals_go_to_the_core_without_waiting_for_the_clock() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    // From here on the clock stands still: only the disk syncs.
    for n in 0..20_u8 {
        let proposed = paced.handle(1).propose(vec![n]);
        take(&paced);
        assert!(
            matches!(proposed.try_take(), Some(Outcome::Applied(..))),
            "{n} commits once its disk holds it"
        );
    }
}

#[test]
fn a_loose_paced_replica_syncs_once_its_period_is_up() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    paced
        .handle(1)
        .keep(Syncs::Every(Duration::from_millis(20)));
    paced.turn();
    let loose = paced.handle(1).propose(b"loose".to_vec());
    assert!(paced.until(&loose, 100).is_some(), "committed");
    let status = |seen: &Paced| seen.handle(1).status().unwrap();
    assert!(
        status(&paced).durable() < status(&paced).last().index(),
        "not synced within its period"
    );
    for _ in 0..5 {
        paced.turn();
    }
    assert_eq!(
        status(&paced).durable(),
        status(&paced).last().index(),
        "synced once it is up"
    );
}

/// A shard of three founded by 1, which leads and applied a command: how
/// far it applied.
fn led(paced: &mut Paced) -> Index {
    let founding = paced.handle(1).found((1..=3).map(node).collect());
    assert!(paced.until(&founding, 200).is_some(), "founded");
    let proposed = paced.handle(1).propose(b"a".to_vec());
    match paced.until(&proposed, 200) {
        Some(Outcome::Applied(index, ())) => index,
        other => panic!("a proposal came to {other:?}"),
    }
}

/// Has 1 take the proposals it was handed, without a turn: no message
/// goes out, and nothing more commits.
fn take(paced: &Paced) {
    paced.nodes[&node(1)].1.sync();
}

#[test]
fn a_leader_answers_a_write_once_it_appended_it_and_a_read_waits_for_it() {
    let mut paced = Paced::new(3);
    let applied = led(&mut paced);
    let status = paced.handle(1).status().unwrap();
    assert!(
        status.led_from().is_some_and(|first| first <= applied),
        "its term began at or before what it applied"
    );
    let appended = paced.handle(1).append(b"early".to_vec(), applied);
    take(&paced);
    let Some(Outcome::Appended(place)) = appended.try_take() else {
        panic!("not answered as appended");
    };
    let index = place.index();
    assert!(
        paced.handle(1).status().unwrap().commit() < index,
        "answered before it committed"
    );
    let read = paced.handle(1).read();
    take(&paced);
    assert!(read.try_take().is_none(), "a read waits for it to commit");
    assert!(
        matches!(paced.until(&read, 200), Some(Outcome::Readable(at)) if at >= index),
        "then reads it"
    );
}

#[test]
fn a_write_checked_before_the_leaders_term_began_waits_until_it_applies() {
    let mut paced = Paced::new(3);
    let _applied = led(&mut paced);
    let first = paced.handle(1).status().unwrap().led_from().unwrap();
    let before = Index::new(first.get() - 1);
    let appended = paced.handle(1).append(b"late".to_vec(), before);
    take(&paced);
    assert!(appended.try_take().is_none(), "not answered as appended");
    assert!(
        matches!(paced.until(&appended, 200), Some(Outcome::Applied(..))),
        "answered once applied"
    );
    let from = paced.handle(1).append(b"from".to_vec(), first);
    take(&paced);
    assert!(
        matches!(from.try_take(), Some(Outcome::Appended(_))),
        "checked once its first entry applied, answered as appended"
    );
}

#[test]
fn a_write_after_a_fence_waits_until_it_applies_and_one_checked_after_it_does_not() {
    let mut paced = Paced::new(3);
    let applied = led(&mut paced);
    let fence = paced.handle(1).fence(b"lock".to_vec());
    let held = paced.handle(1).append(b"held".to_vec(), applied);
    take(&paced);
    assert!(held.try_take().is_none(), "not answered as appended");
    let Some(Outcome::Applied(fenced, ())) = paced.until(&fence, 200) else {
        panic!("the fence applies");
    };
    assert!(
        matches!(paced.until(&held, 200), Some(Outcome::Applied(..))),
        "answered once applied"
    );
    let after = paced.handle(1).append(b"after".to_vec(), fenced);
    take(&paced);
    assert!(
        matches!(after.try_take(), Some(Outcome::Appended(_))),
        "checked after the fence, answered as appended"
    );
}

#[test]
fn a_follower_refuses_a_write_to_append() {
    let mut paced = Paced::new(3);
    let applied = led(&mut paced);
    let refused = paced.handle(2).append(b"no".to_vec(), applied);
    assert!(
        matches!(paced.until(&refused, 10), Some(Outcome::Refused(_))),
        "only the leader appends"
    );
}

#[test]
fn a_paced_witness_answers_once_its_record_is_synced() {
    let mut paced = Paced::new(3);
    let _applied = led(&mut paced);
    let fast = Fast::new(FastId::new(1, 1), [b"k".to_vec()], vec![1]);
    let term = paced.handle(2).status().unwrap().term();
    let ticket = paced.handle(2).witness(fast.clone());
    assert!(
        matches!(
            ticket.try_take(),
            Some(crate::core::Witnessed::Recorded { term: of, .. }) if of == term
        ),
        "its disk synced the record before it answered"
    );
    let clash = Fast::new(FastId::new(1, 2), [b"k".to_vec()], vec![2]);
    assert_eq!(
        paced.handle(2).witness(clash).try_take(),
        Some(crate::core::Witnessed::Clashes(fast.id())),
        "a refusal it answers at once"
    );
}

#[test]
fn a_leader_answers_a_write_on_the_fast_path_once_its_disk_holds_it_and_its_record() {
    let mut paced = Paced::new(3);
    let applied = led(&mut paced);
    paced
        .handle(1)
        .keep(Syncs::Every(Duration::from_secs(3600)));
    // Its pace syncs once at once, then not for an hour.
    take(&paced);
    let fast = Fast::new(FastId::new(1, 1), [b"k".to_vec()], vec![1]);
    let accepted = paced.handle(1).accept(fast.clone(), applied);
    take(&paced);
    assert!(
        accepted.try_take().is_none(),
        "not answered before its disk holds it"
    );
    paced.handle(1).keep(Syncs::EachWrite);
    take(&paced);
    let term = paced.handle(1).status().unwrap().term();
    let Some(Outcome::Held(place, _)) = accepted.try_take() else {
        panic!("not answered once synced");
    };
    assert_eq!(place.term(), term, "in its term");
    let (started, _) = paced.nodes.remove(&node(1)).unwrap();
    assert!(started.stop().is_ok());
    let (_, recovered) = Journal::open(paced.dir.path().join("1"), Options::default()).unwrap();
    assert_eq!(
        recovered.testimony,
        [crate::log::Testimony::new(fast, term)],
        "its record is on its disk"
    );
}

#[test]
fn a_leader_answers_a_write_on_the_fast_path_once_applied_while_its_members_change() {
    let mut paced = Paced::new(3);
    let applied = led(&mut paced);
    let voters: BTreeSet<NodeId> = [1, 2, 3].map(node).into();
    let _change = paced
        .handle(1)
        .change(voters, std::iter::once(node(4)).collect());
    take(&paced);
    let fast = Fast::new(FastId::new(1, 1), [b"k".to_vec()], vec![1]);
    let accepted = paced.handle(1).accept(fast, applied);
    take(&paced);
    assert!(
        accepted.try_take().is_none(),
        "not answered while the change is under way"
    );
    assert!(
        matches!(paced.until(&accepted, 200), Some(Outcome::Applied(..))),
        "answered once applied"
    );
}

#[test]
fn a_write_on_the_fast_path_checked_before_the_leaders_term_began_waits_until_it_applies() {
    let mut paced = Paced::new(3);
    let _applied = led(&mut paced);
    let first = paced.handle(1).status().unwrap().led_from().unwrap();
    let before = Index::new(first.get() - 1);
    let fast = Fast::new(FastId::new(1, 1), [b"k".to_vec()], vec![1]);
    let accepted = paced.handle(1).accept(fast, before);
    take(&paced);
    assert!(accepted.try_take().is_none(), "not answered as appended");
    assert!(
        matches!(paced.until(&accepted, 200), Some(Outcome::Applied(..))),
        "answered once applied"
    );
}

/// A replica alone in its shard, in `dir`, that keeps what it applies.
fn trailing(dir: &Path, machine: Record, clock: Manual) -> (Node, Pace, Trail) {
    let config = Config::new(node(1), Patience::new(30, 60), 10, 1);
    let opened = Journal::open(dir.to_path_buf(), Options::default()).unwrap();
    let (post, _posts) = mpsc::channel();
    let wire = Wire { me: node(1), post };
    let trail = Trail::new(1000);
    let start = Start::new(config, opened, wire, machine).trailing(trail.clone());
    let (started, pace) = Node::paced(start, clock).unwrap();
    (started, pace, trail)
}

/// A link that counts what it has yet to send.
struct Queue(Arc<AtomicUsize>);

impl Link for Queue {
    fn send(&mut self, _to: NodeId, _mail: Mail) {
        let _before = self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn flush(&mut self) {
        self.0.store(0, Ordering::SeqCst);
    }
}

#[test]
fn whoever_lets_the_core_go_leaves_nothing_to_send_or_tell() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::new(node(1), Patience::new(30, 60), 10, 1);
    let opened = Journal::open(dir.path().to_path_buf(), Options::default()).unwrap();
    let queued = Arc::<AtomicUsize>::default();
    let clock = Manual::default();
    let link = Queue(Arc::clone(&queued));
    let start = Start::new(config, opened, link, Record::default());
    let (lone, pace) = Node::paced(start, clock.clone()).unwrap();
    let handle = lone.handle();
    let turn = || {
        clock.pass(5);
        let _next = pace.tick();
        pace.sync();
        assert_eq!(queued.load(Ordering::SeqCst), 0, "all sent");
    };
    let _founding = handle.found([node(1)].into());
    (0..40).for_each(|_| turn());
    let _change = handle.change([node(1)].into(), [node(2)].into());
    let named = handle.members().unwrap().everyone();
    assert_eq!(named, [1, 2].map(node).into(), "its log names n2");
    let _proposed = handle.propose(b"a".to_vec());
    assert_eq!(queued.load(Ordering::SeqCst), 0, "the proposer sent it");
    (0..40).for_each(|_| turn());
    lone.stop().unwrap();
}

/// Whoever works for a replica applies what others proposed: one that
/// serves a client, or other shards, outlives a machine that panics.
#[test]
fn a_machine_that_panics_breaks_no_thread_that_works_for_its_replica() {
    let hour = Duration::from_secs(3600);
    // The proposer applies what no disk is waited for, and who syncs the
    // disk the rest.
    for syncs in [Syncs::Every(hour), Syncs::EachWrite] {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::new(node(1), Patience::new(30, 60), 10, 1);
        let opened = Journal::open(dir.path().to_path_buf(), Options::default()).unwrap();
        let (post, _posts) = mpsc::channel();
        let wire = Wire { me: node(1), post };
        let clock = Manual::default();
        let start = Start::new(config, opened, wire, Fragile(Arc::default(), None));
        let (lone, pace) = Node::paced(start, clock.clone()).unwrap();
        let handle = lone.handle();
        let _founding = handle.found([node(1)].into());
        for _ in 0..40 {
            clock.pass(5);
            let _next = pace.tick();
            pace.sync();
        }
        handle.keep(syncs);
        let boom = handle.propose(b"boom".to_vec());
        if syncs == Syncs::EachWrite {
            assert_eq!(handle.broke(), None, "not applied yet");
            pace.sync();
        }
        let why = "a thread of the replica panicked";
        assert_eq!(handle.broke().as_deref(), Some(why), "{syncs:?}");
        assert_eq!(boom.wait(), None, "its ticket learns of it at once");
        assert_eq!(pace.tick(), None, "it runs no more");
        assert!(matches!(lone.stop(), Err(Stopped::Panicked)));
    }
}

/// The commands and other payloads `trail` keeps after `index`.
fn payloads(trail: &Trail, index: Index) -> Vec<Payload> {
    match trail.after(index, 1000) {
        Some(Trailed::Entries(entries)) => entries.iter().map(|e| e.payload().clone()).collect(),
        Some(Trailed::Gone(from)) => panic!("gone up to {from}"),
        None => Vec::new(),
    }
}

#[test]
fn a_trail_holds_what_a_replica_applied_and_applied_before_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let (clock, machine) = (Manual::default(), Record::default());
    let (first, pace, trail) = trailing(dir.path(), machine.clone(), clock.clone());
    let turned = |paced: &Pace, turns: usize| {
        for _ in 0..turns {
            clock.pass(5);
            let _next = paced.tick();
            paced.sync();
        }
    };
    let _founding = first.handle().found([node(1)].into());
    turned(&pace, 40);
    let _proposed = first.handle().propose(b"one".to_vec());
    turned(&pace, 4);
    let held = payloads(&trail, Index::ZERO);
    assert_eq!(
        held.last(),
        Some(&Payload::Command(b"one".as_slice().into()))
    );
    first.stop().unwrap();

    let (again, _pace, retold) = trailing(dir.path(), machine, clock);
    assert_eq!(payloads(&retold, Index::ZERO), held, "from its journal");
    again.stop().unwrap();
}

/// A leader's shelf, which something else paces with the rest of the replica:
/// how many images a follower that was away for some writes took, if the
/// leader may have a shelf in the directory `shelving` makes of its own.
fn images_after(shelving: impl Fn(&Path) -> PathBuf) -> u64 {
    let away = Record::default();
    let flow = Flow::USUAL.shelving(1_000, 2_000).keeping(5_000);
    let mut paced = Paced::starting(3, |id, mut start, dir| {
        if id == node(3) {
            start.machine = away.clone();
        }
        start.config = start.config.flowing(flow);
        let often = Compaction::every(2);
        start.compaction(often).shelving(shelving(dir))
    });
    let founding = paced.handle(1).found((1..=3).map(node).collect());
    assert!(paced.until(&founding, 200).is_some(), "founded");
    paced.away = Some(node(3));
    let mut last = Index::ZERO;
    for n in 0..40 {
        let proposed = paced.handle(1).propose(vec![n; 500]);
        match paced.until(&proposed, 200) {
            Some(Outcome::Applied(at, ())) => last = at,
            other => panic!("write {n} came to {other:?}"),
        }
    }
    paced.away = None;
    for _ in 0..400 {
        paced.turn();
    }
    let at = away.applied_within(Duration::ZERO, |_| true);
    assert_eq!(at.last().map(|(index, _)| *index), Some(last), "it has all");
    away.restores.load(Ordering::SeqCst)
}

#[test]
fn a_replica_that_was_away_gets_the_log_from_the_leaders_shelf() {
    assert_eq!(images_after(Path::to_owned), 0, "the shelf has it all");
    let nowhere = |dir: &Path| dir.join("nowhere");
    assert!(images_after(nowhere) > 0, "nothing takes the log");
}

/// A shard of three led by n1, which has just appended a write on the fast
/// path that its disk does not hold: the shard, and the write's ticket.
fn unheld() -> (Paced, crate::node::Ticket<Outcome>) {
    let mut paced = Paced::new(3);
    let founding = paced.handle(1).found((1..=3).map(node).collect());
    assert!(paced.until(&founding, 200).is_some(), "founded");
    for _ in 0..4 {
        paced.turn();
    }
    let applied = paced.handle(1).status().unwrap().applied();
    let fast = Fast::new(FastId::new(1, 1), [b"k".to_vec()], b"k".to_vec());
    let written = paced.handle(1).accept(fast, applied);
    assert_eq!(written.try_take(), None, "its disk does not hold it");
    (paced, written)
}

#[test]
fn a_write_on_the_fast_path_waits_until_it_applies_once_its_leader_cannot_name_witnesses() {
    let (mut paced, written) = unheld();
    let changed = paced
        .handle(1)
        .change([1, 2].map(node).into(), BTreeSet::new());
    let outcome = paced.until(&written, 200);
    assert!(
        matches!(outcome, Some(Outcome::Applied(..))),
        "its members change: {outcome:?}"
    );
    assert!(paced.until(&changed, 200).is_some(), "the change goes on");
}

#[test]
fn a_write_on_the_fast_path_is_done_once_the_others_hold_it() {
    let (mut paced, written) = unheld();
    for _ in 0..4 {
        paced.turn_but_for(&[node(1)]);
    }
    let outcome = written.try_take();
    assert!(
        matches!(outcome, Some(Outcome::Applied(..))),
        "whatever its leader's disk holds: {outcome:?}"
    );
}

/// Founds a shard of `voters` led by n1, and commits a command: the shard,
/// and where the command is.
fn commits_one(voters: u64) -> (Paced, Index) {
    let mut paced = Paced::new(voters);
    let founding = paced.handle(1).found((1..=voters).map(node).collect());
    assert!(paced.until(&founding, 200).is_some(), "founded");
    let index = commits(&mut paced, b"a");
    for _ in 0..200 {
        paced.turn();
    }
    (paced, index)
}

/// Commits `command` through n1: where it is.
fn commits(paced: &mut Paced, command: &[u8]) -> Index {
    let proposed = paced.handle(1).propose(command.to_vec());
    match paced.until(&proposed, 200) {
        Some(Outcome::Applied(index, ())) => index,
        other => panic!("it came to {other:?}"),
    }
}

/// Has the memory of `id` lose a bit of the first command it applied.
fn loses_a_bit(paced: &Paced, id: u64) {
    let applied = Arc::clone(&paced.machines[&node(id)].applied);
    applied.lock().unwrap()[0].1[0] ^= 1;
}

#[test]
fn a_replica_whose_state_is_not_that_of_the_majority_stops() {
    for (astray, others) in [(3, [1, 2]), (1, [2, 3])] {
        let (mut paced, _) = commits_one(3);
        for id in 1..=3 {
            assert_eq!(paced.handle(id).broke(), None, "n{id} is as the others");
        }
        loses_a_bit(&paced, astray);
        let index = commits(&mut paced, b"b");
        for _ in 0..200 {
            paced.turn();
        }
        let why = format!(
            "its state at {index} is not that of a majority of the voters, though their log is one"
        );
        assert_eq!(paced.handle(astray).broke(), Some(why), "n{astray}");
        let found = [astray, others[0], others[1]].map(|id| paced.handle(id).astray());
        assert_eq!(found, [true, false, false]);
        let leader = paced.handle(2).status().unwrap().leader().unwrap();
        assert!(others.map(node).contains(&leader), "the others go on");
        for id in others {
            let status = paced.handle(id).status().unwrap();
            assert!(status.unlike().is_empty(), "n{id} knows who was wrong");
        }
    }
}

#[test]
fn replicas_that_differ_go_on_where_none_is_a_majority() {
    let (mut paced, _) = commits_one(2);
    loses_a_bit(&paced, 2);
    let _index = commits(&mut paced, b"b");
    for _ in 0..200 {
        paced.turn();
    }
    let [leader, other] = [1, 2].map(|id| paced.handle(id).status().unwrap());
    assert_eq!(*leader.unlike(), BTreeSet::from([node(2)]));
    assert!(other.unlike().is_empty(), "the leader alone tells");
}

#[test]
fn replicas_that_all_went_the_same_way_go_on() {
    let (mut paced, _) = commits_one(3);
    loses_a_bit(&paced, 1);
    for id in 2..=3 {
        loses_a_bit(&paced, id);
    }
    let _index = commits(&mut paced, b"b");
    for _ in 0..200 {
        paced.turn();
    }
    for id in 1..=3 {
        assert_eq!(paced.handle(id).broke(), None, "n{id} did as the others");
    }
}
