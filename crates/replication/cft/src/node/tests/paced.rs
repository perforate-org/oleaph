//! Replicas on no threads of their own: a test paces them, with a clock,
//! disks and a network that move only when it says.

use std::collections::BTreeMap;
use std::future::Future as _;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::task::{Context, Poll, Wake, Waker};

use oleaph_consensus::NodeId;
use oleaph_wal::Options;

use super::{Post, Record, Wire, node};
use crate::core::{Config, Patience, Time};
use crate::journal::Journal;
use crate::members::Part;
use crate::node::{Clock, Handle, Node, Outcome, Pace, Start};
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
struct Paced {
    clock: Manual,
    nodes: BTreeMap<NodeId, (Node, Pace)>,
    posts: mpsc::Receiver<Post>,
    /// Every message delivered, in order.
    delivered: Vec<String>,
    dir: tempfile::TempDir,
}

impl Paced {
    fn new(voters: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Manual::default();
        let (post, posts) = mpsc::channel();
        let mut nodes = BTreeMap::new();
        for id in (1..=voters).map(node) {
            let config = Config::new(id, Patience::new(30, 60), 10, id.get());
            let journal = dir.path().join(id.get().to_string());
            let opened = Journal::open(journal, Options::default()).unwrap();
            let wire = Wire {
                me: id,
                post: post.clone(),
            };
            let start = Start::new(config, opened, wire, Record::default());
            let _none = nodes.insert(id, Node::paced(start, clock.clone()).unwrap());
        }
        Self {
            clock,
            nodes,
            posts,
            delivered: Vec::new(),
            dir,
        }
    }

    fn handle(&self, id: u64) -> Handle {
        self.nodes[&node(id)].0.handle()
    }

    /// One turn: the clock moves a pulse, every replica looks at it and
    /// syncs its disk, and every message sent so far arrives.
    fn turn(&mut self) {
        self.clock.pass(5);
        for (_, pace) in self.nodes.values() {
            pace.tick();
            pace.sync();
        }
        let posts: Vec<Post> = self.posts.try_iter().collect();
        for (to, from, mail) in posts {
            self.delivered.push(format!("{from}->{to} {mail:?}"));
            if let Some((started, _)) = self.nodes.get(&to) {
                started.handle().deliver(from, mail);
            }
        }
    }

    /// Turns until `ticket` answers, at most `turns` times.
    fn until<T>(&mut self, ticket: &crate::node::Ticket<T>, turns: usize) -> Option<T> {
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
            crate::log::Payload::Command(command) => Some(command.as_slice()),
            crate::log::Payload::Blank | crate::log::Payload::Change(_) => None,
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
            .any(|entry| *entry.payload() == crate::log::Payload::Command(b"queued".to_vec())),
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
    assert_eq!(follower.matched(node(3)), None);
    let (stopped, _) = paced.nodes.remove(&node(3)).unwrap();
    let handle = stopped.handle();
    stopped.stop().unwrap();
    assert_eq!(handle.status(), None, "a stopped replica tells nothing");
}

#[test]
fn a_loose_paced_replica_commits_before_it_syncs_and_comes_back_forgetful() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    paced
        .handle(1)
        .keep(crate::node::Syncs::Every(std::time::Duration::from_secs(
            3600,
        )));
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
        opened.1.entries.iter().all(|entry| !matches!(
            entry.payload(),
            crate::log::Payload::Command(command) if command == b"loose"
        )),
        "the command was never synced"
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
        1,
        "its new incarnation is on its disk before it starts"
    );
}

#[test]
fn a_loose_paced_replica_syncs_once_its_period_is_up() {
    let mut paced = Paced::new(1);
    let founding = paced.handle(1).found(std::iter::once(node(1)).collect());
    assert!(paced.until(&founding, 100).is_some(), "founded");
    paced
        .handle(1)
        .keep(crate::node::Syncs::Every(std::time::Duration::from_millis(
            20,
        )));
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
