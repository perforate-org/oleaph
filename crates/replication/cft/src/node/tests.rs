//! Three replicas on threads, and a fourth that joins, with a network of
//! channels.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use oleaph_consensus::NodeId;
use oleaph_wal::Options;

use super::{Disk, Driver, Handle, Link, Machine, Node, Outcome, Restart, Ticket};
use crate::core::{ChangeError, Config, Core, NotLeader, Patience, Write, WriteId};
use crate::journal::Journal;
use crate::log::{Entry, Payload};
use crate::message::Message;
use crate::position::{Index, Term};

type Handles = Arc<Mutex<BTreeMap<NodeId, Handle>>>;

/// How long a test waits for what a live cluster does in milliseconds: an
/// order of magnitude more than it takes on a busy machine, so that a test
/// fails only if it never happens.
const PATIENCE: Duration = Duration::from_secs(20);

/// When a wait that started now gives up.
fn patience_ends() -> Instant {
    Instant::now().checked_add(PATIENCE).unwrap()
}

impl Ticket {
    /// The outcome, or `None` when the replica stopped or nothing came
    /// within a while: a test fails rather than hangs.
    fn settle(self) -> Option<Outcome> {
        self.0.recv_timeout(PATIENCE).ok()
    }

    /// The outcome, or `None` when the replica stopped or nothing came by
    /// `deadline`.
    fn settle_by(self, deadline: Instant) -> Option<Outcome> {
        let left = deadline.saturating_duration_since(Instant::now());
        self.0.recv_timeout(left).ok()
    }
}

/// A message in flight: to, from, what.
type Post = (NodeId, NodeId, Message);

/// Posts messages to the network's thread, which delivers them: a link
/// must not call into a replica itself, since it runs under the sender's
/// lock.
struct Wire {
    me: NodeId,
    post: mpsc::Sender<Post>,
}

impl Link for Wire {
    fn send(&mut self, to: NodeId, message: &Message) {
        let _posted = self.post.send((to, self.me, message.clone()));
    }

    fn flush(&mut self) {}
}

/// The network's thread: delivers every post to the replica it names, if
/// that one runs.
fn network(handles: Handles) -> mpsc::Sender<Post> {
    let (post, posts) = mpsc::channel::<Post>();
    let _network = std::thread::spawn(move || {
        for (to, from, message) in posts {
            let handle = handles.lock().unwrap().get(&to).cloned();
            if let Some(handle) = handle {
                handle.deliver(from, message);
            }
        }
    });
    post
}

type Applied = Arc<Mutex<Vec<(Index, Vec<u8>)>>>;

struct Record(Applied);

impl Machine for Record {
    fn apply(&mut self, index: Index, command: &[u8]) {
        self.0.lock().unwrap().push((index, command.to_vec()));
    }
}

fn node(id: u64) -> NodeId {
    NodeId::new(id)
}

/// The next of the three, round the ring.
fn after(id: NodeId) -> NodeId {
    node(match id.get() {
        1 => 2,
        2 => 3,
        _ => 1,
    })
}

struct Cluster {
    dir: tempfile::TempDir,
    handles: Handles,
    post: mpsc::Sender<Post>,
    nodes: BTreeMap<NodeId, Node>,
    applied: BTreeMap<NodeId, Applied>,
    led: Mutex<Option<NodeId>>,
}

impl Cluster {
    fn new() -> Self {
        let handles = Handles::default();
        let mut cluster = Self {
            dir: tempfile::tempdir().unwrap(),
            post: network(Arc::clone(&handles)),
            handles,
            nodes: BTreeMap::new(),
            applied: BTreeMap::new(),
            led: Mutex::new(None),
        };
        for id in 1..=3 {
            cluster.start(node(id));
        }
        cluster
    }

    fn start(&mut self, me: NodeId) {
        let config = Config::new(
            me,
            (1..=3).map(node).collect(),
            Patience::new(30, 60),
            5,
            me.get(),
        );
        let dir = self.dir.path();
        let (journal, recovered) =
            Journal::open(dir.join(me.get().to_string()), Options::default()).unwrap();
        let applied = Applied::default();
        let wire = Wire {
            me,
            post: self.post.clone(),
        };
        let started = Node::start(
            config,
            journal,
            recovered,
            wire,
            Record(Arc::clone(&applied)),
        );
        let _old = self.handles.lock().unwrap().insert(me, started.handle());
        let _former_node = self.nodes.insert(me, started);
        let _former_record = self.applied.insert(me, applied);
    }

    fn stop(&mut self, me: NodeId) {
        let _gone = self.handles.lock().unwrap().remove(&me);
        self.nodes.remove(&me).unwrap().stop().unwrap();
    }

    /// Who led the last commit.
    fn leader(&self) -> NodeId {
        self.led.lock().unwrap().unwrap()
    }

    /// Proposes `command` until a leader commits it.
    fn commit(&self, command: &[u8]) -> Index {
        let deadline = patience_ends();
        let mut to = node(1);
        while Instant::now() < deadline {
            let Some(handle) = self.handles.lock().unwrap().get(&to).cloned() else {
                to = after(to);
                continue;
            };
            match handle.propose(command.to_vec()).settle() {
                Some(Outcome::Committed(index)) => {
                    *self.led.lock().unwrap() = Some(to);
                    return index;
                }
                Some(Outcome::Refused(NotLeader::Follows(leader))) => to = leader,
                Some(Outcome::Refused(NotLeader::Unknown) | Outcome::Lost | Outcome::Unknown)
                | None => {
                    std::thread::sleep(Duration::from_millis(5));
                    to = after(to);
                }
                Some(Outcome::Declined(error)) => panic!("a proposal declined: {error}"),
            }
        }
        panic!("no leader committed {command:?}");
    }

    /// Whether `id` applies `command` within a while.
    fn applies(&self, id: NodeId, command: &[u8]) -> bool {
        let deadline = patience_ends();
        while Instant::now() < deadline {
            let applied = self.applied[&id].lock().unwrap().clone();
            if applied.iter().any(|(_, done)| done == command) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Waits until `id` applied `count` commands.
    fn applied(&self, id: NodeId, count: usize) -> Vec<Vec<u8>> {
        let deadline = patience_ends();
        loop {
            let applied = self.applied[&id].lock().unwrap().clone();
            if applied.len() >= count || Instant::now() > deadline {
                return applied.into_iter().map(|(_, command)| command).collect();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn three_replicas_commit_and_apply_the_same_commands() {
    let cluster = Cluster::new();
    let commands: Vec<Vec<u8>> = (0..50_u8).map(|n| vec![n; 4]).collect();
    let mut last = Index::ZERO;
    for command in &commands {
        let index = cluster.commit(command);
        assert!(index > last, "each commits after the one before");
        last = index;
    }
    for id in 1..=3 {
        assert_eq!(
            cluster.applied(node(id), commands.len()),
            commands,
            "n{id} applied every command once, in order"
        );
    }
}

#[test]
fn proposals_that_arrive_together_commit_together() {
    let cluster = Cluster::new();
    let _first = cluster.commit(b"warm");
    // A busy machine may elect another leader meanwhile, losing the
    // batch: send it again to the new one.
    let deadline = patience_ends();
    let committed = loop {
        let leader = cluster.leader();
        let handle = cluster.handles.lock().unwrap()[&leader].clone();
        // Every proposal is in before the first answer is awaited.
        let mut tickets = Vec::new();
        for n in 0..200_u8 {
            tickets.push(handle.propose(vec![n]));
        }
        let outcomes: Vec<_> = tickets
            .into_iter()
            .map(|ticket| ticket.settle_by(deadline))
            .collect();
        let whole = outcomes
            .iter()
            .all(|outcome| matches!(outcome, Some(Outcome::Committed(_))));
        if whole || Instant::now() >= deadline {
            break outcomes;
        }
    };
    assert!(
        committed
            .iter()
            .all(|outcome| matches!(outcome, Some(Outcome::Committed(_)))),
        "{committed:?}"
    );
}

#[test]
fn a_replica_that_comes_back_catches_up_from_its_journal_and_the_leader() {
    let mut cluster = Cluster::new();
    let _before = cluster.commit(b"before");
    let back = (1..=3)
        .map(node)
        .find(|id| cluster.applied(*id, 1).len() == 1)
        .unwrap();
    cluster.stop(back);
    let _while = cluster.commit(b"while away");
    cluster.start(back);
    let _after = cluster.commit(b"after");
    assert_eq!(
        cluster.applied(back, 3),
        vec![
            b"before".to_vec(),
            b"while away".to_vec(),
            b"after".to_vec()
        ],
        "it applies its journal again, then what it missed"
    );
}

#[test]
fn another_replica_leads_once_the_leader_stops() {
    let mut cluster = Cluster::new();
    let _first = cluster.commit(b"first");
    let old = cluster.leader();
    // Writes keep the disks busy while the others elect a leader, which
    // syncs its vote.
    let handle = cluster.handles.lock().unwrap()[&old].clone();
    let busy: Vec<_> = (0..50_u8).map(|n| handle.propose(vec![n])).collect();
    cluster.stop(old);
    for ticket in busy {
        // Each either committed or was cut off with the old leader.
        let _outcome = ticket.settle();
    }
    let _second = cluster.commit(b"second");
    assert_ne!(cluster.leader(), old, "a new leader committed");
    let survivor = after(old);
    assert!(
        cluster.applies(survivor, b"second"),
        "and the others apply what it committed"
    );
}

/// A replica that is its shard's only voter, so that it needs no network.
fn lone<M: Machine>(heartbeat: u64, machine: M) -> (Node, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (lone_in(dir.path(), heartbeat, machine), dir)
}

/// A lone replica whose journal is in `dir`.
fn lone_in<M: Machine>(dir: &std::path::Path, heartbeat: u64, machine: M) -> Node {
    let config = Config::new(
        node(1),
        std::iter::once(node(1)).collect(),
        Patience::new(1, 2),
        heartbeat,
        1,
    );
    let (journal, recovered) = Journal::open(dir, Options::default()).unwrap();
    let wire = Wire {
        me: node(1),
        post: mpsc::channel().0,
    };
    Node::start(config, journal, recovered, wire, machine)
}

/// Proposes `command` to a lone replica until it commits, which takes
/// the first tick that elects it.
fn first_commit(handle: &Handle, command: &[u8]) {
    let deadline = patience_ends();
    while Instant::now() < deadline {
        if let Some(Outcome::Committed(_)) = handle.propose(command.to_vec()).settle() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the lone replica never led");
}

#[test]
fn proposals_go_to_the_core_without_waiting_for_the_clock() {
    // The clock ticks every second: only the first commit waits for it.
    // Commits that waited for it would take twenty seconds; a slow shared
    // disk (CI runs tests side by side) may still take tens of
    // milliseconds a sync, hence the margin.
    let (lone, _dir) = lone(2000, Record(Applied::default()));
    let handle = lone.handle();
    first_commit(&handle, b"first");
    let started = Instant::now();
    for n in 0..20_u8 {
        assert!(
            matches!(handle.propose(vec![n]).wait(), Some(Outcome::Committed(_))),
            "{n} commits"
        );
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "twenty commits took {:?}",
        started.elapsed()
    );
}

#[test]
fn a_stopped_replica_takes_no_more_work() {
    let stopped: fn(Node) = |node| node.stop().unwrap();
    for stop in [stopped, drop] {
        let (lone, _dir) = lone(10, Record(Applied::default()));
        let handle = lone.handle();
        first_commit(&handle, b"first");
        stop(lone);
        assert_eq!(handle.propose(b"late".to_vec()).wait(), None, "refused");
    }
    // Not even a replica that would refuse it as no leader answers.
    let (lone, _dir) = lone(2000, Record(Applied::default()));
    let handle = lone.handle();
    lone.stop().unwrap();
    assert_eq!(handle.propose(b"late".to_vec()).wait(), None, "refused");
}

#[test]
fn handles_name_themselves() {
    let (lone, _dir) = lone(10, Record(Applied::default()));
    assert_eq!(
        format!("{:?}", lone.handle()),
        "Handle",
        "without their insides"
    );
}

/// Panics on the command `boom`, once it noted that it did.
struct Fragile(Arc<AtomicBool>);

impl Machine for Fragile {
    fn apply(&mut self, _index: Index, command: &[u8]) {
        if command == b"boom" {
            self.0.store(true, Ordering::SeqCst);
            panic!("the machine breaks");
        }
    }
}

#[test]
fn a_machine_that_panics_stops_the_replica() {
    let (lone, _dir) = lone(10, Fragile(Arc::default()));
    let handle = lone.handle();
    first_commit(&handle, b"first");
    let ticket = handle.propose(b"boom".to_vec());
    assert_eq!(
        ticket.0.recv_timeout(PATIENCE),
        Err(mpsc::RecvTimeoutError::Disconnected),
        "its ticket learns that the replica stopped"
    );
    assert!(
        matches!(lone.stop(), Err(super::Stopped::Panicked)),
        "and stopping it says why"
    );
}

#[test]
fn a_replica_whose_machine_panicked_under_another_thread_says_so_when_stopped() {
    // A replica that learns of a commit from a message applies it on the
    // network's thread, which panics with it: only the replica itself can
    // tell that it broke.
    let handles = Handles::default();
    let post = network(Arc::clone(&handles));
    let dir = tempfile::tempdir().unwrap();
    let mut nodes = BTreeMap::new();
    let mut flags = BTreeMap::new();
    for id in (1..=3).map(node) {
        let config = Config::new(
            id,
            (1..=3).map(node).collect(),
            Patience::new(30, 60),
            5,
            id.get(),
        );
        let (journal, recovered) =
            Journal::open(dir.path().join(id.get().to_string()), Options::default()).unwrap();
        let wire = Wire {
            me: id,
            post: post.clone(),
        };
        let broke = Arc::<AtomicBool>::default();
        let started = Node::start(
            config,
            journal,
            recovered,
            wire,
            Fragile(Arc::clone(&broke)),
        );
        let _no_flag = flags.insert(id, broke);
        let _none = handles.lock().unwrap().insert(id, started.handle());
        let _no_node = nodes.insert(id, started);
    }
    let deadline = patience_ends();
    let mut leader = None;
    while leader.is_none() && Instant::now() < deadline {
        leader = nodes.iter().find_map(|(id, started)| {
            matches!(
                started.handle().propose(b"first".to_vec()).settle(),
                Some(Outcome::Committed(_))
            )
            .then_some(*id)
        });
    }
    let leader = leader.unwrap();
    let _boom = nodes[&leader].handle().propose(b"boom".to_vec()).settle();
    let applying = patience_ends();
    while !flags.values().any(|broke| broke.load(Ordering::SeqCst)) {
        assert!(Instant::now() < applying, "a machine applied it");
        std::thread::sleep(Duration::from_millis(5));
    }
    for (id, started) in nodes {
        // A stopped replica applies nothing more, so its flag is final.
        let panicked = matches!(started.stop(), Err(super::Stopped::Panicked));
        assert_eq!(
            panicked,
            flags[&id].load(Ordering::SeqCst),
            "{id} says it broke exactly when its machine did"
        );
    }
}

#[test]
fn a_lone_replica_applies_its_journal_again_when_it_restarts() {
    let (first, dir) = lone(10, Record(Applied::default()));
    first_commit(&first.handle(), b"a");
    assert!(
        matches!(
            first.handle().propose(b"b".to_vec()).settle(),
            Some(Outcome::Committed(_))
        ),
        "b commits"
    );
    first.stop().unwrap();
    let applied = Applied::default();
    let again = lone_in(dir.path(), 10, Record(Arc::clone(&applied)));
    first_commit(&again.handle(), b"c");
    let commands: Vec<Vec<u8>> = applied
        .lock()
        .unwrap()
        .iter()
        .map(|(_, c)| c.clone())
        .collect();
    assert_eq!(
        commands,
        vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()],
        "what its journal held, then the new command"
    );
}

/// A lone driver with no disk, for what it tells waiting proposals.
fn bare_driver() -> Driver<Wire, Record> {
    Driver {
        core: Core::new(Config::new(
            node(1),
            std::iter::once(node(1)).collect(),
            Patience::new(1, 2),
            1,
            1,
        )),
        link: Wire {
            me: node(1),
            post: mpsc::channel().0,
        },
        machine: Record(Applied::default()),
        disk: Disk { jobs: None },
        applied: Index::ZERO,
        waiting: BTreeMap::new(),
        started: Instant::now(),
    }
}

#[test]
fn a_proposal_commits_only_at_its_own_index_in_its_own_term() {
    let mut driver = bare_driver();
    let (earlier, earlier_ticket) = mpsc::channel();
    let (other, other_ticket) = mpsc::channel();
    let (own, own_ticket) = mpsc::channel();
    let term = Term::new;
    let _first = driver.waiting.insert(Index::new(1), (term(1), earlier));
    let _second = driver.waiting.insert(Index::new(2), (term(1), other));
    driver.decide(Index::new(2), term(2));
    assert_eq!(
        earlier_ticket.recv(),
        Ok(Outcome::Lost),
        "an earlier index in the same term"
    );
    assert_eq!(
        other_ticket.recv(),
        Ok(Outcome::Lost),
        "the index, in another term"
    );
    let _third = driver.waiting.insert(Index::new(3), (term(2), own));
    driver.decide(Index::new(3), term(2));
    assert_eq!(
        own_ticket.recv(),
        Ok(Outcome::Committed(Index::new(3))),
        "its own"
    );
}

#[test]
fn proposals_a_write_takes_out_of_the_log_are_lost() {
    let mut driver = bare_driver();
    let term = Term::new;
    let mut tickets = Vec::new();
    for at in 1..=4 {
        let (answer, ticket) = mpsc::channel();
        let _none = driver.waiting.insert(Index::new(at), (term(1), answer));
        tickets.push(ticket);
    }
    let blank = |of| Entry::new(term(of), Payload::Blank);
    // A new leader's entries: its own at 2, another term's at 3, none at 4.
    driver.overwritten(&Write::new(
        WriteId::first(),
        Index::new(1),
        vec![blank(1), blank(2)],
    ));
    let told: Vec<_> = tickets
        .iter()
        .map(|ticket| ticket.try_recv().ok())
        .collect();
    assert_eq!(
        told,
        vec![None, None, Some(Outcome::Lost), Some(Outcome::Lost)],
        "kept below the write and where it puts the proposal's term back"
    );
    assert_eq!(
        driver.waiting.keys().copied().collect::<Vec<_>>(),
        vec![Index::new(1), Index::new(2)]
    );
}

#[test]
fn a_change_of_voters_takes_a_newcomer_in_and_the_leader_out() {
    let mut cluster = Cluster::new();
    cluster.start(node(4));
    // A busy machine may elect another leader meanwhile: ask the new one.
    let deadline = patience_ends();
    let (leader, handle) = loop {
        let _before = cluster.commit(b"before");
        let leader = cluster.leader();
        let handle = cluster.handles.lock().unwrap()[&leader].clone();
        let voters = (1..=4).map(node).filter(|id| *id != leader).collect();
        match handle.change(voters, BTreeSet::new()).settle() {
            Some(Outcome::Committed(_)) => break (leader, handle),
            Some(
                Outcome::Lost | Outcome::Refused(_) | Outcome::Declined(ChangeError::Unsettled),
            ) => assert!(Instant::now() < deadline, "the joint entry commits"),
            other => panic!("the joint entry commits, not {other:?}"),
        }
    };
    // The leader may still lead while the new voters' entry commits.
    let _after = cluster.commit(b"after");
    let stepping = patience_ends();
    while matches!(
        handle.propose(b"left".to_vec()).settle(),
        Some(Outcome::Committed(_))
    ) {
        assert!(Instant::now() < stepping, "the former leader stepped down");
    }
    let _later = cluster.commit(b"later");
    assert_ne!(cluster.leader(), leader, "another voter leads");
    assert!(
        cluster.applies(node(4), b"before") && cluster.applies(node(4), b"later"),
        "the newcomer has the whole log"
    );
}

#[test]
fn a_follower_refuses_a_change_and_any_replica_an_empty_one() {
    let cluster = Cluster::new();
    let _first = cluster.commit(b"first");
    let handles = cluster.handles.lock().unwrap().clone();
    // Of three replicas, two follow, whoever leads by the time they hear.
    let refused = handles.values().any(|handle| {
        matches!(
            handle
                .change((1..=3).map(node).collect(), BTreeSet::new())
                .settle(),
            Some(Outcome::Refused(_))
        )
    });
    assert!(refused, "a follower leads no change");
    for handle in handles.values() {
        assert_eq!(
            handle.change(BTreeSet::new(), BTreeSet::new()).settle(),
            Some(Outcome::Declined(ChangeError::NoVoters)),
            "a change leaves a voter, whoever is asked"
        );
    }
}

#[test]
fn proposals_of_a_replica_left_out_end_unknown() {
    // n1 is none of the voters: it never led, and no leader sends to it.
    let config = Config::new(
        node(1),
        std::iter::once(node(2)).collect(),
        Patience::new(1, 2),
        5,
        1,
    );
    let mut driver = Driver {
        core: Core::new(config),
        link: Wire {
            me: node(1),
            post: mpsc::channel().0,
        },
        machine: Record(Applied::default()),
        disk: Disk { jobs: None },
        applied: Index::ZERO,
        waiting: BTreeMap::new(),
        started: Instant::now(),
    };
    let (answer, ticket) = mpsc::channel();
    let _earlier = driver.waiting.insert(Index::new(1), (Term::new(1), answer));
    driver.orphan();
    assert_eq!(
        Ticket(ticket).settle(),
        Some(Outcome::Unknown),
        "its outcome is unknown"
    );
    assert!(driver.waiting.is_empty(), "and it waits no more");
}

#[test]
fn a_proposal_to_a_core_a_thread_panicked_holding_stops_the_replica() {
    // The thread panicked on the network's thread, say: nothing stopped
    // the replica yet, and the next one to find the core broken does.
    let config = Config::new(
        node(1),
        std::iter::once(node(1)).collect(),
        Patience::new(1, 2),
        5,
        1,
    );
    let shared = Arc::new(super::Shared {
        driver: Mutex::new(Driver {
            core: Core::new(config),
            link: Wire {
                me: node(1),
                post: mpsc::channel().0,
            },
            machine: Record(Applied::default()),
            disk: Disk { jobs: None },
            applied: Index::ZERO,
            waiting: BTreeMap::new(),
            started: Instant::now(),
        }),
        proposals: Mutex::new(Vec::new()),
        synced: Mutex::new(None),
        stopped: AtomicBool::new(false),
        failure: Mutex::new(None),
    });
    let broken = {
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || {
            let _held = shared.driver.lock();
            panic!("a thread breaks holding the core");
        })
    };
    assert!(broken.join().is_err(), "the thread broke");
    let (done, finished) = mpsc::channel();
    let proposer = {
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || {
            let (answer, _ticket) = mpsc::channel();
            super::Inbox::propose(&*shared, b"a".to_vec(), answer);
            let _told = done.send(super::Inbox::failure(&*shared));
        })
    };
    assert!(
        matches!(
            finished.recv_timeout(PATIENCE),
            Ok(Some(super::Stopped::Panicked))
        ),
        "the proposal returns, and the replica says why it stopped"
    );
    assert!(proposer.join().is_ok(), "the proposer did not break");
}

#[test]
fn a_replica_drops_a_snapshot_it_has_no_state_for() {
    let (lone, _dir) = lone(10, Record(Applied::default()));
    let handle = lone.handle();
    first_commit(&handle, b"a");
    // A snapshot past its log would take its place, without the state
    // the machine needs.
    let base = crate::log::Base::new(
        crate::position::Position::new(Index::new(9), Term::new(9)),
        None,
    );
    handle.deliver(
        node(2),
        Message::Snapshot {
            term: Term::new(9),
            base,
        },
    );
    assert!(
        matches!(
            handle.propose(b"b".to_vec()).settle(),
            Some(Outcome::Committed(index)) if index == Index::new(3)
        ),
        "it still leads its term, its log as it was"
    );
}

#[test]
fn a_restart_is_durable_before_the_write_returns() {
    let (jobs, queue) = mpsc::channel();
    let disk = Disk { jobs: Some(jobs) };
    let (done, finished) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let restart = Restart {
            hard: crate::core::Hard::default(),
            base: crate::log::Base::default(),
            entries: Vec::new(),
        };
        let written = disk.write(None, Some(restart), Vec::new());
        let _told = done.send(written.is_ok());
    });
    let job = queue.recv_timeout(PATIENCE).unwrap();
    assert!(
        finished.recv_timeout(Duration::from_millis(50)).is_err(),
        "the write waits for the restart"
    );
    let durable = job.durable.as_ref().unwrap();
    durable.send(()).unwrap();
    assert_eq!(
        finished.recv_timeout(PATIENCE),
        Ok(true),
        "and returns once it is durable"
    );
    writer.join().unwrap();
}
