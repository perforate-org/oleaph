//! Three replicas on threads, and a fourth that joins, with a network of
//! channels.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use oleaph_consensus::NodeId;
use oleaph_wal::Options;

use super::answer::{Lookout, channel};
use super::disk::{self, Disk, Restart, Until};
use super::imager::{Busy, Imager};
use super::status::Status;
use super::{
    Compaction, Driver, Fence, Handle, Link, Machine, Mail, Node, Outcome, Reads, Start, Stopped,
    Ticket, Waiting, Wall,
};
use crate::core::{
    ChangeError, Config, Core, Event, FoundError, HandError, NotLeader, Patience, Time, Write,
    WriteId,
};
use crate::image::{Assembly, Ready};
use crate::journal::{Journal, Left};
use crate::log::{Entry, Fast, FastId, Payload};
use crate::members::{Edit, Members};
use crate::message::Message;
use crate::position::{Index, Term};

type Handles = Arc<Mutex<BTreeMap<NodeId, Handle>>>;

/// How long a test waits for what a live cluster does in milliseconds: an
/// order of magnitude more than it takes on a busy machine, so that a test
/// fails only if it never happens.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long a test waits to hear who leads, before it asks the next replica
/// all the same: one may never hear, as one left out of the voters does not,
/// nor one that waits for another leader than the one that leads again.
const HEARSAY: Duration = Duration::from_millis(500);

/// How many times a test asks again of a live cluster, each time once
/// the answer before came, before it gives up: what it asks of a busy
/// machine may meet an election, but not this many in a row.
const ATTEMPTS: usize = 100;

impl<T> Ticket<T> {
    /// The outcome, or `None` when the replica stopped or nothing came
    /// within a while: a test fails rather than hangs.
    fn settle(self) -> Option<T> {
        self.wait_for(PATIENCE)
    }
}

impl Handle {
    /// Whom to ask next, once this replica knew of no leader or lost what
    /// it was asked: the leader it learns of, else the next of the three.
    fn next_after(&self, me: NodeId) -> NodeId {
        self.led().wait_for(HEARSAY).unwrap_or_else(|| after(me))
    }
}

/// A message in flight: to, from, what.
type Post = (NodeId, NodeId, Mail);

/// Posts messages to the network's thread, which delivers them: a link
/// must not call into a replica itself, since it runs under the sender's
/// lock.
struct Wire {
    me: NodeId,
    post: mpsc::Sender<Post>,
}

impl Link for Wire {
    fn send(&mut self, to: NodeId, mail: Mail) {
        let _posted = self.post.send((to, self.me, mail));
    }

    fn flush(&mut self) {}
}

/// The network's thread: delivers every post to the replica it names, if
/// that one runs.
fn network(handles: Handles) -> mpsc::Sender<Post> {
    let (post, posts) = mpsc::channel::<Post>();
    let _network = std::thread::spawn(move || {
        for (to, from, mail) in posts {
            let handle = handles.lock().unwrap().get(&to).cloned();
            if let Some(handle) = handle {
                handle.deliver(from, mail);
            }
        }
    });
    post
}

type Applied = Arc<Mutex<Vec<(Index, Vec<u8>)>>>;

/// Notes each command it applies. Clones are the same machine, which
/// keeps its state across a replica's restarts, as on a disk.
#[derive(Clone, Default)]
struct Record {
    applied: Applied,
    /// Told each time it applied a command.
    grew: Arc<Condvar>,
    /// How far its state holds the log.
    at: Arc<AtomicU64>,
    /// How many images it took in place of its state.
    restores: Arc<AtomicU64>,
    /// How many images of its state it took.
    images: Arc<AtomicU64>,
    /// The commands its replica proposed, as it is told of them.
    proposed: Applied,
    /// The terms it was told of.
    entered: Arc<Mutex<Vec<Term>>>,
}

/// The number of the writes on the fast path a [`Record`] says its state
/// holds already, whatever it applied.
const HELD: u64 = u64::MAX;

/// How many commands a chunk of a [`Record`]'s image holds.
const PER_CHUNK: usize = 4;

impl Record {
    /// What it applied once `done` says it is done, or after a while
    /// when it never is.
    fn applied_once(&self, done: impl Fn(&[(Index, Vec<u8>)]) -> bool) -> Vec<(Index, Vec<u8>)> {
        self.applied_within(PATIENCE, done)
    }

    /// What it applied once `done` says it is done, or after `patience`.
    fn applied_within(
        &self,
        patience: Duration,
        done: impl Fn(&[(Index, Vec<u8>)]) -> bool,
    ) -> Vec<(Index, Vec<u8>)> {
        self.grew
            .wait_timeout_while(self.applied.lock().unwrap(), patience, |applied| {
                !done(applied)
            })
            .unwrap()
            .0
            .clone()
    }

    fn new(applied: Applied) -> Self {
        let at = applied
            .lock()
            .unwrap()
            .last()
            .map_or(0, |(index, _)| index.get());
        Self {
            applied,
            grew: Arc::default(),
            at: Arc::new(AtomicU64::new(at)),
            restores: Arc::default(),
            images: Arc::default(),
            proposed: Applied::default(),
            entered: Arc::default(),
        }
    }
}

impl Machine for Record {
    type Output = ();
    type Image = Vec<Vec<u8>>;
    type Stage = Vec<Vec<u8>>;
    type Imaging = Ready<Vec<Vec<u8>>>;

    fn enter(&mut self, term: Term) {
        self.entered.lock().unwrap().push(term);
    }

    fn apply(&mut self, index: Index, command: &[u8]) {
        self.applied.lock().unwrap().push((index, command.to_vec()));
        self.at.store(index.get(), Ordering::SeqCst);
        self.grew.notify_all();
    }

    fn apply_fast(&mut self, index: Index, fast: &Fast) {
        self.apply(index, fast.command());
    }

    fn proposed_here(&mut self) {
        let last = self.applied.lock().unwrap().last().cloned();
        self.proposed.lock().unwrap().extend(last);
    }

    fn withhold(&mut self, _index: Index, _id: FastId) {}

    fn holds(&self, id: FastId) -> bool {
        id.seq() == HELD
    }

    fn applied(&self) -> Index {
        Index::new(self.at.load(Ordering::SeqCst))
    }

    fn image(&mut self, at: Index) -> io::Result<Vec<Vec<u8>>> {
        self.at.store(at.get(), Ordering::SeqCst);
        let _before = self.images.fetch_add(1, Ordering::SeqCst);
        let applied = self
            .applied
            .lock()
            .map_err(|_| io::Error::other("poisoned"))?;
        applied
            .chunks(PER_CHUNK)
            .map(|chunk| {
                let mut bytes = Vec::new();
                for (index, command) in chunk {
                    bytes.extend_from_slice(&index.get().to_le_bytes());
                    oleaph_codec::put_bytes(&mut bytes, command)?;
                }
                Ok(bytes)
            })
            .collect::<io::Result<_>>()
    }

    fn hold(&mut self, at: Index) -> io::Result<Ready<Vec<Vec<u8>>>> {
        Ok(Ready::new(at, self.image(at)?))
    }

    fn stage(&mut self) -> io::Result<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }

    fn restore(&mut self, stage: Vec<Vec<u8>>, at: Index) -> io::Result<()> {
        let mut applied = Vec::new();
        for chunk in &stage {
            let mut reader = oleaph_codec::Reader::new(chunk);
            while reader.remaining() > 0 {
                let index = Index::new(reader.read().map_err(io::Error::other)?);
                let command = reader.bytes().map_err(io::Error::other)?.to_vec();
                applied.push((index, command));
            }
        }
        *self
            .applied
            .lock()
            .map_err(|_| io::Error::other("poisoned"))? = applied;
        self.at.store(at.get(), Ordering::SeqCst);
        let _before = self.restores.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn node(id: u64) -> NodeId {
    NodeId::new(id)
}

/// A core of `config` whose disk holds the entry that founds a shard of
/// `voters`, as each voter's does once the first leader sent it.
fn founded(config: Config, voters: &[u64]) -> Core {
    let members = Members::new(voters.iter().copied().map(node).collect(), BTreeSet::new());
    Core::recover(
        config,
        crate::core::Hard::default(),
        crate::log::Base::default(),
        vec![Entry::new(Term::ZERO, Payload::Change(members))],
    )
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
    machines: BTreeMap<NodeId, Record>,
    compaction: Compaction,
    led: Mutex<Option<NodeId>>,
}

impl Cluster {
    fn new() -> Self {
        Self::compacting(Compaction::never())
    }

    /// Three replicas that take snapshots as `compaction` says.
    fn compacting(compaction: Compaction) -> Self {
        let handles = Handles::default();
        let mut cluster = Self {
            dir: tempfile::tempdir().unwrap(),
            post: network(Arc::clone(&handles)),
            handles,
            nodes: BTreeMap::new(),
            machines: BTreeMap::new(),
            compaction,
            led: Mutex::new(None),
        };
        for id in 1..=3 {
            cluster.start(node(id));
        }
        // n1 founds the shard; the others take it from it.
        let founding = cluster.nodes[&node(1)]
            .handle()
            .found((1..=3).map(node).collect());
        // On a busy machine, no election may end for so long that n1 says it
        // does not know. The entry is in its log: the next leader commits it.
        match founding.settle() {
            Some(Outcome::Committed(index)) => assert_eq!(index, Index::new(1)),
            Some(Outcome::Unknown) => {
                let (_leader, held) = cluster.read();
                assert!(held >= Index::new(1), "the founding entry commits");
            }
            other => panic!("the founding came to {other:?}"),
        }
        assert_eq!(
            cluster.nodes[&node(2)]
                .handle()
                .found((1..=3).map(node).collect())
                .settle(),
            Some(Outcome::NotFounded(FoundError::Founded)),
            "and the shard is founded once"
        );
        cluster
    }

    fn start(&mut self, me: NodeId) {
        let config = Config::new(me, Patience::new(30, 60), 5, me.get());
        let dir = self.dir.path();
        let opened = Journal::open(dir.join(me.get().to_string()), Options::default()).unwrap();
        let wire = Wire {
            me,
            post: self.post.clone(),
        };
        // A replica that comes back finds its machine as it left it.
        let machine = self.machines.entry(me).or_default().clone();
        let started =
            Node::start(Start::new(config, opened, wire, machine).compaction(self.compaction))
                .unwrap();
        let _old = self.handles.lock().unwrap().insert(me, started.handle());
        let _former_node = self.nodes.insert(me, started);
    }

    fn stop(&mut self, me: NodeId) {
        let _gone = self.handles.lock().unwrap().remove(&me);
        self.nodes.remove(&me).unwrap().stop().unwrap();
    }

    /// Who led the last commit.
    fn leader(&self) -> NodeId {
        self.led.lock().unwrap().unwrap()
    }

    /// The handle of `id`, while it runs.
    fn handle(&self, id: NodeId) -> Option<Handle> {
        self.handles.lock().unwrap().get(&id).cloned()
    }

    /// The leader the running replicas learn of once `gone` stopped.
    fn leader_besides(&self, gone: NodeId) -> NodeId {
        let running = self.handles.lock().unwrap().values().next().cloned();
        running
            .and_then(|handle| handle.led_besides(gone).wait_for(HEARSAY))
            .unwrap_or_else(|| after(gone))
    }

    /// Whom to ask once the replica `asked` refused, for it does not lead.
    fn instead_of(&self, asked: NodeId, handle: &Handle, refused: NotLeader) -> NodeId {
        match refused {
            NotLeader::Follows(leader) => leader,
            // The voter it hands to may still follow it: wait until that
            // voter knows another leader, itself once it took the lead, so
            // the two do not send the question back and forth.
            NotLeader::Handing(heir) => self
                .handle(heir)
                .and_then(|heirs| heirs.led_besides(asked).wait_for(HEARSAY))
                .unwrap_or(heir),
            NotLeader::Unknown => handle.next_after(asked),
        }
    }

    /// The last entry with `command` that a replica's machine applied.
    fn done(&self, command: &[u8]) -> Option<Index> {
        let last = |record: &Record| {
            let applied = record.applied.lock().unwrap().clone();
            let same = applied.into_iter().rfind(|(_, done)| done == command);
            same.map(|(index, _)| index)
        };
        self.machines.values().filter_map(last).max()
    }

    /// Proposes `command` until a leader commits it, once.
    fn commit(&self, command: &[u8]) -> Index {
        let before = self.done(command);
        let mut to = node(1);
        for _ in 0..ATTEMPTS {
            let running = self.handle(to);
            let Some(handle) = running else {
                to = self.leader_besides(to);
                continue;
            };
            let committed = match handle.propose(command.to_vec()).settle() {
                Some(Outcome::Applied(index, ())) => Some(index),
                Some(Outcome::Refused(refused)) => {
                    to = self.instead_of(to, &handle, refused);
                    None
                }
                Some(Outcome::Lost) => {
                    to = handle.next_after(to);
                    None
                }
                // It may be committed all the same. A leader that answers a
                // read has applied it by then, or it never will be.
                Some(Outcome::Unknown) | None => {
                    to = self.read().0;
                    self.done(command).filter(|at| Some(*at) > before)
                }
                Some(outcome) => panic!("a proposal came to {outcome:?}"),
            };
            if let Some(index) = committed {
                *self.led.lock().unwrap() = Some(to);
                return index;
            }
        }
        panic!("no leader committed {command:?}");
    }

    /// Asks to read until a leader answers: the replica that did, and
    /// the index its machine holds.
    fn read(&self) -> (NodeId, Index) {
        let mut to = node(1);
        for _ in 0..ATTEMPTS {
            let running = self.handle(to);
            let Some(handle) = running else {
                to = self.leader_besides(to);
                continue;
            };
            to = match handle.read().settle() {
                Some(Outcome::Readable(index)) => return (to, index),
                Some(Outcome::Refused(refused)) => self.instead_of(to, &handle, refused),
                None => handle.next_after(to),
                Some(outcome) => panic!("a read came to {outcome:?}"),
            };
        }
        panic!("no leader answered a read");
    }

    /// Whether `id` applies `command` within a while.
    fn applies(&self, id: NodeId, command: &[u8]) -> bool {
        let holds = |applied: &[(Index, Vec<u8>)]| applied.iter().any(|(_, done)| done == command);
        holds(&self.machines[&id].applied_once(holds))
    }

    /// Whether `id` applies all of `commands` within a while, starting it
    /// anew whenever it stopped to drop its log, as its host does.
    fn catches_up(&mut self, id: NodeId, commands: &[&[u8]]) -> bool {
        let began = Instant::now();
        let holds = |applied: &[(Index, Vec<u8>)]| {
            let held = |command: &&[u8]| applied.iter().any(|(_, done)| done == command);
            commands.iter().all(held)
        };
        loop {
            if self.handle(id).is_some_and(|handle| handle.dropped()) {
                self.start_anew(id);
            }
            if holds(&self.machines[&id].applied_within(HEARSAY, holds)) {
                return true;
            }
            if began.elapsed() > PATIENCE {
                return false;
            }
        }
    }

    /// Starts `me`, which stopped to drop its log, with an empty machine.
    fn start_anew(&mut self, me: NodeId) {
        let _gone = self.handles.lock().unwrap().remove(&me);
        let stopped = self.nodes.remove(&me).unwrap().stop();
        assert!(matches!(stopped, Err(Stopped::Dropped)), "{stopped:?}");
        let _state = self.machines.remove(&me);
        self.start(me);
    }

    /// Waits until `id` applied `count` commands.
    fn applied(&self, id: NodeId, count: usize) -> Vec<Vec<u8>> {
        self.machines[&id]
            .applied_once(|applied| applied.len() >= count)
            .into_iter()
            .map(|(_, command)| command)
            .collect()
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
fn each_command_is_told_as_its_own_to_the_replica_that_proposed_it_alone() {
    let cluster = Cluster::new();
    let commands: Vec<Vec<u8>> = (0..20_u8).map(|n| vec![n; 4]).collect();
    for command in &commands {
        let _index = cluster.commit(command);
    }
    for id in (1..=3).map(node) {
        let _all = cluster.applied(id, commands.len());
    }
    let mut proposed: Vec<(Index, Vec<u8>)> = cluster
        .machines
        .values()
        .flat_map(|machine| machine.proposed.lock().unwrap().clone())
        .collect();
    proposed.sort();
    let told: Vec<Vec<u8>> = proposed.into_iter().map(|(_, command)| command).collect();
    assert_eq!(told, commands, "each once, among the three");
}

#[test]
fn a_leader_answers_a_read_once_its_machine_holds_every_earlier_write() {
    let cluster = Cluster::new();
    for round in 0..20_u8 {
        let committed = cluster.commit(&[round]);
        let (reader, index) = cluster.read();
        assert!(index >= committed, "{index} holds the write at {committed}");
        let applied = cluster.machines[&reader].applied.lock().unwrap().clone();
        assert!(
            applied.iter().any(|(_, command)| *command == [round]),
            "{reader}'s machine holds it: {applied:?}"
        );
    }
    let handles: Vec<Handle> = cluster.handles.lock().unwrap().values().cloned().collect();
    let refused = handles
        .iter()
        .filter(|handle| {
            matches!(
                handle.read().settle(),
                Some(Outcome::Refused(NotLeader::Follows(_)))
            )
        })
        .count();
    assert!(
        refused >= 1,
        "a follower answers no read, but names its leader"
    );
}

#[test]
fn proposals_that_arrive_together_commit_together() {
    let cluster = Cluster::new();
    let _first = cluster.commit(b"warm");
    // A busy machine may elect another leader meanwhile, losing the
    // batch: send it again to the new one.
    let mut committed = Vec::new();
    for _ in 0..ATTEMPTS {
        let leader = cluster.leader();
        let handle = cluster.handles.lock().unwrap()[&leader].clone();
        // Every proposal is in before the first answer is awaited.
        let mut tickets = Vec::new();
        for n in 0..200_u8 {
            tickets.push(handle.propose(vec![n]));
        }
        committed = tickets.into_iter().map(Ticket::settle).collect();
        let whole = committed
            .iter()
            .all(|outcome| matches!(outcome, Some(Outcome::Applied(..))));
        if whole {
            break;
        }
        // Find the new leader.
        let _again = cluster.commit(b"again");
    }
    assert!(
        committed
            .iter()
            .all(|outcome| matches!(outcome, Some(Outcome::Applied(..)))),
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

#[test]
fn a_leader_hands_its_lead_to_the_voter_it_names() {
    let cluster = Cluster::new();
    // A busy machine may elect another leader meanwhile: hand it over again.
    let handed = (0..10).any(|_| {
        let _first = cluster.commit(b"first");
        let old = cluster.leader();
        let to = after(old);
        let handle = cluster.handles.lock().unwrap()[&old].clone();
        let taken = handle.hand_over(to).settle() == Some(Ok(()));
        let _second = cluster.commit(b"second");
        let after = handle.hand_over(old).settle();
        let left = matches!(after, Some(Err(HandError::NotLeader(_))));
        taken && cluster.leader() == to && left
    });
    assert!(
        handed,
        "the voter it named leads, and the old one no longer"
    );
}

/// A replica that is its shard's only voter, so that it needs no network.
fn lone<M: Machine<Output = ()>>(heartbeat: u64, machine: M) -> (Node, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (lone_in(dir.path(), heartbeat, machine), dir)
}

/// A lone replica whose journal is in `dir`.
fn lone_in<M: Machine<Output = ()>>(dir: &std::path::Path, heartbeat: u64, machine: M) -> Node {
    lone_opened(dir, Options::default(), heartbeat, machine)
}

/// A lone replica whose journal is in `dir`, opened with `options`.
fn lone_opened<M: Machine<Output = ()>>(
    dir: &std::path::Path,
    options: Options,
    heartbeat: u64,
    machine: M,
) -> Node {
    let config = Config::new(node(1), Patience::new(1, 2), heartbeat, 1);
    let opened = Journal::open(dir, options).unwrap();
    let wire = Wire {
        me: node(1),
        post: mpsc::channel().0,
    };
    let started = Node::start(Start::new(config, opened, wire, machine)).unwrap();
    // A replica that comes back holds the shard it founded already.
    let _founding = started.handle().found(std::iter::once(node(1)).collect());
    started
}

/// Proposes `command` to a lone replica until it commits, which takes
/// the first tick that elects it.
fn first_commit(handle: &Handle, command: &[u8]) {
    for _ in 0..ATTEMPTS {
        if let Some(Outcome::Applied(..)) = handle.propose(command.to_vec()).settle() {
            return;
        }
        assert_eq!(handle.led().settle(), Some(node(1)), "it leads itself");
    }
    panic!("the lone replica never led");
}

#[test]
fn a_stopped_replica_takes_no_more_work() {
    let stopped: fn(Node) = |node| node.stop().unwrap();
    for stop in [stopped, drop] {
        let (lone, _dir) = lone(10, Record::default());
        let handle = lone.handle();
        first_commit(&handle, b"first");
        stop(lone);
        assert_eq!(handle.propose(b"late".to_vec()).wait(), None, "refused");
    }
    // Not even a replica that would refuse it as no leader answers.
    let (lone, _dir) = lone(2000, Record::default());
    let handle = lone.handle();
    lone.stop().unwrap();
    assert_eq!(handle.propose(b"late".to_vec()).wait(), None, "refused");
}

#[test]
fn handles_name_themselves() {
    let (lone, _dir) = lone(10, Record::default());
    assert_eq!(
        format!("{:?}", lone.handle()),
        "Handle",
        "without their insides"
    );
}

/// Panics on the command `boom`, once it noted that it did.
struct Fragile(Arc<AtomicBool>, Option<mpsc::Sender<()>>);

impl Machine for Fragile {
    type Output = ();
    type Image = Vec<Vec<u8>>;
    type Stage = Vec<Vec<u8>>;
    type Imaging = Ready<Vec<Vec<u8>>>;

    fn apply(&mut self, _index: Index, command: &[u8]) {
        if command == b"boom" {
            self.0.store(true, Ordering::SeqCst);
            if let Some(told) = &self.1 {
                let _heard = told.send(());
            }
            panic!("the machine breaks");
        }
    }

    fn apply_fast(&mut self, index: Index, fast: &Fast) {
        self.apply(index, fast.command());
    }

    fn withhold(&mut self, _index: Index, _id: FastId) {}

    fn holds(&self, _id: FastId) -> bool {
        false
    }

    fn applied(&self) -> Index {
        Index::ZERO
    }

    fn image(&mut self, _at: Index) -> io::Result<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }

    fn hold(&mut self, at: Index) -> io::Result<Ready<Vec<Vec<u8>>>> {
        Ok(Ready::new(at, self.image(at)?))
    }

    fn stage(&mut self) -> io::Result<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }

    fn restore(&mut self, _stage: Vec<Vec<u8>>, _at: Index) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_machine_that_panics_stops_the_replica() {
    let (lone, _dir) = lone(10, Fragile(Arc::default(), None));
    let handle = lone.handle();
    first_commit(&handle, b"first");
    let ticket = handle.propose(b"boom".to_vec());
    assert_eq!(
        ticket.settle(),
        None,
        "its ticket learns that the replica stopped"
    );
    assert!(
        matches!(lone.stop(), Err(Stopped::Panicked)),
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
    let (broken, breaks) = mpsc::channel();
    for id in (1..=3).map(node) {
        let config = Config::new(id, Patience::new(30, 60), 5, id.get());
        let opened =
            Journal::open(dir.path().join(id.get().to_string()), Options::default()).unwrap();
        let wire = Wire {
            me: id,
            post: post.clone(),
        };
        let broke = Arc::<AtomicBool>::default();
        let started = Node::start(Start::new(
            config,
            opened,
            wire,
            Fragile(Arc::clone(&broke), Some(broken.clone())),
        ))
        .unwrap();
        let _no_flag = flags.insert(id, broke);
        let _none = handles.lock().unwrap().insert(id, started.handle());
        let _no_node = nodes.insert(id, started);
    }
    let founder = nodes[&node(1)].handle();
    let _founding = founder.found((1..=3).map(node).collect()).settle();
    let leader = (0..ATTEMPTS)
        .find_map(|_| {
            let leader = founder.led().settle()?;
            matches!(
                nodes[&leader].handle().propose(b"first".to_vec()).settle(),
                Some(Outcome::Applied(..))
            )
            .then_some(leader)
        })
        .unwrap();
    let _boom = nodes[&leader].handle().propose(b"boom".to_vec()).settle();
    breaks.recv_timeout(PATIENCE).expect("a machine applied it");
    for (id, started) in nodes {
        // A stopped replica applies nothing more, so its flag is final.
        let panicked = matches!(started.stop(), Err(Stopped::Panicked));
        assert_eq!(
            panicked,
            flags[&id].load(Ordering::SeqCst),
            "{id} says it broke exactly when its machine did"
        );
    }
}

#[test]
fn a_lone_replica_applies_its_journal_again_when_it_restarts() {
    let (first, dir) = lone(10, Record::default());
    first_commit(&first.handle(), b"a");
    assert!(
        matches!(
            first.handle().propose(b"b".to_vec()).settle(),
            Some(Outcome::Applied(..))
        ),
        "b commits"
    );
    first.stop().unwrap();
    let applied = Applied::default();
    let machine = Record::new(Arc::clone(&applied));
    let proposed = Arc::clone(&machine.proposed);
    let again = lone_in(dir.path(), 10, machine);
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
    let proposed: Vec<Vec<u8>> = proposed
        .lock()
        .unwrap()
        .iter()
        .map(|(_, command)| command.clone())
        .collect();
    assert_eq!(proposed, [b"c".to_vec()], "what it took back is not anew");
}

/// A driver of `core` with no disk and a link to nowhere.
fn bare(core: Core) -> Driver<Wire, Record> {
    Driver {
        core,
        link: Wire {
            me: node(1),
            post: mpsc::channel().0,
        },
        machine: Record::default(),
        disk: Disk::Thread(None),
        applied: Index::ZERO,
        entered: None,
        waiting: BTreeMap::new(),
        holding: BTreeMap::new(),
        reads: Reads::default(),
        heeding: Vec::new(),
        watching: Vec::new(),
        fence: Fence::default(),
        clock: Box::new(Wall::new()),
        held: None,
        logged: 0,
        imager: Imager::AtOnce,
        assembly: Assembly::default(),
        compaction: Compaction::never(),
        trail: None,
    }
}

/// A lone driver with no disk, for what it tells waiting proposals.
fn bare_driver() -> Driver<Wire, Record> {
    bare(founded(
        Config::new(node(1), Patience::new(1, 2), 1, 1),
        &[1],
    ))
}

#[test]
fn whoever_saw_a_replica_stand_otherwise_hears_how_it_stands() {
    let mut driver = bare_driver();
    let now = Status::of(&driver.core, driver.applied);
    let earlier = Status::of(&driver.core, Index::new(9));
    let [stale, current] = [earlier, now.clone()].map(|seen| {
        let (answer, ticket) = channel(&asleep());
        driver.watching.push((seen, answer));
        ticket
    });
    driver.tell_change();
    assert_eq!(stale.try_take(), Some(now));
    assert!(current.try_take().is_none(), "nothing changed since");
    assert_eq!(driver.watching.len(), 1, "it waits on");
}

#[test]
fn a_read_waits_until_the_leader_is_sure() {
    let mut core = founded(Config::new(node(1), Patience::new(1, 2), 1, 1), &[1]);
    let mut reads = Reads::<()>::default();
    let (early, early_ticket) = channel(&asleep());
    reads.ask(&core, (None, early));
    assert_eq!(
        early_ticket.try_take(),
        Some(Outcome::Refused(NotLeader::Unknown)),
        "no leader yet"
    );
    let _elected = core.handle(Event::Tick(Time::from_millis(10)));
    let (answer, ticket) = channel(&asleep());
    reads.ask(&core, (None, answer));
    reads.retry(&core);
    assert!(
        ticket.try_take().is_none(),
        "its blank entry is not committed"
    );
    let _committed = core.handle(Event::Synced(WriteId::first()));
    reads.retry(&core);
    assert_eq!(
        ticket.try_take(),
        Some(Outcome::Readable(Index::new(2))),
        "once it is"
    );
}

#[test]
fn a_read_through_waits_for_what_was_proposed_before_it() {
    let mut core = founded(Config::new(node(1), Patience::new(1, 2), 1, 1), &[1]);
    let _elected = core.handle(Event::Tick(Time::from_millis(10)));
    let _committed = core.handle(Event::Synced(WriteId::first()));
    let mut reads = Reads::<()>::default();
    let (_, step) = core.propose([b"a".to_vec()]).unwrap();
    let written = step.into_parts().3.first().map(Write::id).unwrap();
    let last = core.last().index();
    let mut ask = |through| {
        let (answer, ticket) = channel(&asleep());
        reads.ask(&core, (through, answer));
        ticket
    };
    let through = ask(Some((core.term(), last)));
    let read = ask(None);
    let earlier = ask(Some((Term::ZERO, last)));
    let before = Some(Outcome::Readable(Index::new(2)));
    assert_eq!(read.try_take(), before, "as of what committed");
    assert_eq!(earlier.try_take(), before, "it is gone, or committed");
    assert!(through.try_take().is_none(), "the command did not commit");
    let _too = core.handle(Event::Synced(written));
    reads.retry(&core);
    assert_eq!(through.try_take(), Some(Outcome::Readable(last)));
}

#[test]
fn a_leader_answers_a_read_through_once_it_applied_what_waited_for_its_core() {
    let applied = Applied::default();
    let (lone, _dir) = lone(10, Record::new(Arc::clone(&applied)));
    let handle = lone.handle();
    first_commit(&handle, b"a");
    for round in 0_u8..50 {
        drop(handle.propose(vec![round]));
        let read = handle.read_through().settle();
        assert!(matches!(read, Some(Outcome::Readable(_))), "{read:?}");
        let last = applied.lock().unwrap().last().unwrap().1.clone();
        assert_eq!(last, [round], "proposed before the read");
    }
    lone.stop().unwrap();
}

#[test]
fn a_machine_learns_of_each_term_once_before_its_entries() {
    let dir = tempfile::tempdir().unwrap();
    let mut told = Vec::new();
    for _ in 0..2 {
        let machine = Record::default();
        let entered = Arc::clone(&machine.entered);
        let lone = lone_in(dir.path(), 10, machine);
        first_commit(&lone.handle(), b"a");
        first_commit(&lone.handle(), b"b");
        lone.stop().unwrap();
        told.push(entered.lock().unwrap().clone());
    }
    let terms = |last| (0..=last).map(Term::new).collect::<Vec<_>>();
    assert_eq!(told, [terms(1), terms(2)], "again from its journal");
}

#[test]
fn a_proposal_commits_only_at_its_own_index_in_its_own_term() {
    let mut driver = bare_driver();
    let (earlier, earlier_ticket) = channel(&asleep());
    let (other, other_ticket) = channel(&asleep());
    let (own, own_ticket) = channel(&asleep());
    let term = Term::new;
    let _first = driver.waiting.insert(Index::new(1), (term(1), earlier));
    let _second = driver.waiting.insert(Index::new(2), (term(1), other));
    driver.decide(Index::new(2), term(2), None);
    assert_eq!(
        earlier_ticket.try_take(),
        Some(Outcome::Lost),
        "an earlier index in the same term"
    );
    assert_eq!(
        other_ticket.try_take(),
        Some(Outcome::Lost),
        "the index, in another term"
    );
    let _third = driver.waiting.insert(Index::new(3), (term(2), own));
    driver.decide(Index::new(3), term(2), Some(()));
    assert_eq!(
        own_ticket.try_take(),
        Some(Outcome::Applied(Index::new(3), ())),
        "its own"
    );
}

#[test]
fn proposals_a_write_takes_out_of_the_log_are_lost() {
    let mut driver = bare_driver();
    let term = Term::new;
    let mut tickets = Vec::new();
    for at in 1..=4 {
        let (answer, ticket) = channel(&asleep());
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
    let told: Vec<_> = tickets.iter().map(Ticket::try_take).collect();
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
    let mut attempts = 0..ATTEMPTS;
    let (leader, handle) = loop {
        let _before = cluster.commit(b"before");
        let leader = cluster.leader();
        let handle = cluster.handles.lock().unwrap()[&leader].clone();
        let voters = (1..=4).map(node).filter(|id| *id != leader).collect();
        match handle.change(voters, BTreeSet::new()).settle() {
            Some(Outcome::Committed(_)) => break (leader, handle),
            Some(
                Outcome::Lost
                | Outcome::Unknown
                | Outcome::Refused(_)
                | Outcome::Declined(ChangeError::Unsettled),
            ) => assert!(attempts.next().is_some(), "the joint entry commits"),
            other => panic!("the joint entry commits, not {other:?}"),
        }
    };
    // The leader may still lead while the new voters' entry commits.
    let _after = cluster.commit(b"after");
    let mut stepping = 0..ATTEMPTS;
    while matches!(
        handle.propose(b"left".to_vec()).settle(),
        Some(Outcome::Applied(..))
    ) {
        assert!(stepping.next().is_some(), "the former leader stepped down");
    }
    let _later = cluster.commit(b"later");
    assert_ne!(cluster.leader(), leader, "another voter leads");
    // The newcomer among them, unless it led by the time a change went in,
    // after an earlier try took it in. One that an earlier try left out, and
    // this one brought back, drops its log first.
    for id in (1..=4).map(node).filter(|id| *id != leader) {
        assert!(
            cluster.catches_up(id, &[b"before", b"later"]),
            "{id:?} has the whole log"
        );
    }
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
    let config = Config::new(node(1), Patience::new(1, 2), 5, 1);
    let mut driver = bare(founded(config, &[2]));
    let (answer, ticket) = channel(&asleep());
    let _earlier = driver.waiting.insert(Index::new(1), (Term::new(1), answer));
    driver.orphan();
    assert_eq!(
        ticket.settle(),
        Some(Outcome::Unknown),
        "its outcome is unknown"
    );
    assert!(driver.waiting.is_empty(), "and it waits no more");
}

#[test]
fn a_change_ends_unknown_once_who_proposed_it_follows_and_is_to_leave() {
    let both = Members::new([1, 2].map(node).into(), BTreeSet::new());
    let to = |stays: u64| both.towards([node(stays)].into(), BTreeSet::new());
    for (stays, told) in [(2, Some(Outcome::Unknown)), (1, None)] {
        // n1 led a change to n2 or to itself alone, and starts again as a
        // follower. n2 may lead by now, and have left the change.
        let changes = [both.clone(), to(stays)];
        let entries = changes.map(|members| Entry::new(Term::ZERO, Payload::Change(members)));
        let mut driver = bare(Core::recover(
            Config::new(node(1), Patience::new(1000, 2000), 5, 1),
            crate::core::Hard::default(),
            crate::log::Base::default(),
            entries.to_vec(),
        ));
        let (answer, ticket) = channel(&asleep());
        let _earlier = driver.waiting.insert(Index::new(2), (Term::ZERO, answer));
        driver.step(Event::Tick(Time::from_millis(1))).unwrap();
        assert_eq!(ticket.try_take(), told, "n{stays} stays");
    }
}

#[test]
fn a_driver_applies_through_the_commit_and_no_further() {
    let mut driver = bare_driver();
    driver.apply(Index::new(1));
    assert_eq!(driver.applied, Index::new(1));
}

#[test]
fn a_proposal_to_a_core_a_thread_panicked_holding_stops_the_replica() {
    // The thread panicked on the network's thread, say: nothing stopped
    // the replica yet, and the next one to find the core broken does.
    let config = Config::new(node(1), Patience::new(1, 2), 5, 1);
    let driver = bare(founded(config, &[1]));
    let shared = Arc::new(super::Shared {
        members: super::status::Published::new(driver.core.members().clone()),
        driver: Mutex::new(driver),
        proposals: Mutex::new(Vec::new()),
        synced: Mutex::new(None),
        lookout: asleep(),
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
            let (answer, _ticket) = channel(&asleep());
            super::Inbox::propose(
                &*shared,
                crate::core::Request::Command(b"a".as_slice().into()),
                super::Awaits::Applied(answer),
            );
            let _told = done.send(super::Inbox::failure(&*shared));
        })
    };
    assert!(
        matches!(finished.recv_timeout(PATIENCE), Ok(Some(Stopped::Panicked))),
        "the proposal returns, and the replica says why it stopped"
    );
    assert!(proposer.join().is_ok(), "the proposer did not break");
}

#[test]
fn a_replica_drops_a_snapshot_it_has_no_state_for() {
    let (lone, _dir) = lone(10, Record::default());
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
        }
        .into(),
    );
    assert!(
        matches!(
            handle.propose(b"b".to_vec()).settle(),
            Some(Outcome::Applied(index, ())) if index == Index::new(4)
        ),
        "it still leads its term, its log as it was"
    );
}

#[test]
fn a_restart_is_durable_before_the_write_returns() {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    let (done, finished) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let restart = Restart::new(
            crate::core::Hard::default(),
            (crate::log::Base::default(), Vec::new()),
            Vec::new(),
            Until::Durable,
        );
        let written = disk.write(None, Some(restart), (Vec::new(), Vec::new()));
        let _told = done.send(written.is_ok());
    });
    let job = queue.recv_timeout(PATIENCE).unwrap();
    assert!(
        finished.recv_timeout(Duration::from_millis(50)).is_err(),
        "the write waits for the restart"
    );
    let durable = job.durable().unwrap();
    durable.send(()).unwrap();
    assert_eq!(
        finished.recv_timeout(PATIENCE),
        Ok(true),
        "and returns once it is durable"
    );
    writer.join().unwrap();
}

/// The commands `id` applied, once it applied `count`.
fn caught_up(cluster: &Cluster, id: NodeId, count: usize) -> Vec<Vec<u8>> {
    let applied = cluster.applied(id, count);
    assert_eq!(applied.len(), count, "{id} applied every command once");
    applied
}

#[test]
fn a_replica_behind_the_leaders_snapshot_catches_up_from_its_image() {
    let mut cluster = Cluster::compacting(Compaction::every(4));
    let mut commands = vec![b"first".to_vec()];
    let _first = cluster.commit(&commands[0]);
    let back = after(cluster.leader());
    assert!(cluster.applies(back, b"first"));
    cluster.stop(back);
    for n in 0..30_u8 {
        let command = vec![b'c', n];
        let _at = cluster.commit(&command);
        commands.push(command);
    }
    cluster.start(back);
    let _last = cluster.commit(b"last");
    commands.push(b"last".to_vec());
    assert_eq!(
        caught_up(&cluster, back, commands.len()),
        commands,
        "its machine took the leader's image, then what followed it"
    );
    assert!(
        cluster.machines[&back].restores.load(Ordering::SeqCst) > 0,
        "it was sent the image"
    );
}

#[test]
fn a_replica_restarts_from_its_machine_and_the_entries_after_its_snapshot() {
    let mut cluster = Cluster::compacting(Compaction::every(3));
    let commands: Vec<Vec<u8>> = (0..10_u8).map(|n| vec![b'c', n]).collect();
    for command in &commands {
        let _at = cluster.commit(command);
    }
    let again = after(cluster.leader());
    assert_eq!(caught_up(&cluster, again, commands.len()), commands);
    cluster.stop(again);
    cluster.start(again);
    let _more = cluster.commit(b"more");
    let mut all = commands;
    all.push(b"more".to_vec());
    assert_eq!(
        caught_up(&cluster, again, all.len()),
        all,
        "it applies none of its snapshot's commands again"
    );
}

#[test]
fn a_replica_whose_machine_lost_its_snapshot_does_not_start() {
    let mut cluster = Cluster::compacting(Compaction::every(2));
    let lost = node(3);
    // A replica compacts only what its own disk holds: one whose disk
    // lags behind the commits may take no snapshot for a while.
    let mut attempts = 0..ATTEMPTS;
    let mut n = 0_u8;
    // Its imager takes the image, then the core the snapshot.
    let snapshotted = |of: &Cluster| {
        let handle = of.handles.lock().unwrap()[&lost].clone();
        handle.status().unwrap().snapshotted() > Index::ZERO
    };
    while !snapshotted(&cluster) {
        assert!(attempts.next().is_some(), "n3 never took a snapshot");
        let _at = cluster.commit(&[n]);
        n = n.wrapping_add(1);
    }
    cluster.stop(lost);
    let config = Config::new(lost, Patience::new(30, 60), 5, lost.get());
    let opened = Journal::open(
        cluster.dir.path().join(lost.get().to_string()),
        Options::default(),
    )
    .unwrap();
    let wire = Wire {
        me: lost,
        post: mpsc::channel().0,
    };
    assert!(
        matches!(
            Node::start(Start::new(config, opened, wire, Record::default())),
            Err(Stopped::Behind { machine, snapshot })
                if machine == Index::ZERO && snapshot > Index::ZERO
        ),
        "its journal dropped the entries its machine lacks"
    );
}

#[test]
fn mail_goes_over_the_wire_and_back() {
    let base = crate::log::Base::default();
    for mail in [
        Mail::from(Message::Snapshot {
            term: Term::new(2),
            base: base.clone(),
        }),
        Mail::Image(crate::image::Transfer::Want {
            term: Term::new(2),
            at: base.last(),
            lacks: vec![3],
        }),
    ] {
        let mut out = Vec::new();
        mail.encode(&mut out).unwrap();
        assert_eq!(Mail::decode(&out), Ok(mail));
    }
    assert!(Mail::decode(&[]).is_err(), "nothing");
}

#[test]
fn a_sleeping_disk_wakes_for_a_job_somebody_waits_for_and_not_for_the_rest() {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    queue.here();
    let restart = Restart::new(
        crate::core::Hard::default(),
        (crate::log::Base::default(), Vec::new()),
        Vec::new(),
        Until::Queued,
    );
    assert!(
        disk.write(None, Some(restart), (Vec::new(), Vec::new()))
            .is_ok()
    );
    assert_eq!(queue.wakes(), 0, "a job nobody waits for wakes no one");
    assert!(disk.pace(super::Syncs::EachWrite).is_ok());
    assert_eq!(queue.wakes(), 1, "a change of pace wakes it");
    let first = queue.sleeping(PATIENCE).map(|job| job.restarts());
    assert_eq!(first, Ok(true), "it takes the jobs in order");
    assert!(queue.queued().is_some(), "the change is queued after it");
    drop(disk);
}

#[test]
fn a_sleeping_disk_wakes_once_its_period_is_up() {
    let (jobs, queue) = disk::way();
    queue.here();
    assert_eq!(
        queue
            .sleeping(Duration::from_millis(30))
            .map(|job| job.restarts()),
        Err(mpsc::RecvTimeoutError::Timeout),
        "with nothing queued, it syncs what it owes"
    );
    drop(jobs);
}

#[test]
fn a_sleeping_disk_woken_for_no_reason_sleeps_on() {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    let (slept, woke) = mpsc::channel();
    let _sleeper = std::thread::spawn(move || {
        queue.here();
        std::thread::current().unpark();
        let _told = slept.send(queue.sleeping(PATIENCE).map(|job| job.restarts()));
    });
    assert_eq!(
        woke.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "its period is not up"
    );
    assert!(disk.pace(super::Syncs::EachWrite).is_ok());
    assert_eq!(woke.recv_timeout(PATIENCE), Ok(Ok(false)), "for a job");
    drop(disk);
}

/// Whether the job `wake` queues on a disk wakes its thread, which then
/// takes it without sleeping on.
fn wakes(wake: impl FnOnce(&mut Disk)) -> bool {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    queue.here();
    wake(&mut disk);
    let woken = queue.wakes() == 1 && queue.sleeping(PATIENCE).is_ok();
    drop(disk);
    woken
}

#[test]
fn a_sleeping_disk_wakes_for_a_witness_record() {
    let fast = Fast::new(FastId::new(1, 1), [b"k".to_vec()], b"set".to_vec());
    let woken = wakes(|disk| {
        let (answer, _ticket) = channel(&asleep());
        assert!(
            disk.witness(
                crate::log::Testimony::new(fast, Term::new(1)),
                crate::core::Witnessed::Recorded(Term::new(1)),
                answer,
            )
            .is_ok()
        );
    });
    assert!(woken, "its writer waits for the record");
}

#[test]
fn a_sleeping_disk_wakes_for_a_change_of_protection() {
    let woken = wakes(|disk| {
        assert!(
            disk.protect(oleaph_wal::Protection::Signature(
                oleaph_wal::Signer::PostQuantum
            ))
            .is_ok()
        );
    });
    assert!(woken, "the records after it are protected anew");
}

#[test]
fn a_sleeping_disk_wakes_once_the_replica_lets_it_go() {
    let (jobs, queue) = disk::way();
    let (ready, named) = mpsc::channel();
    let (slept, woke) = mpsc::channel();
    let _sleeper = std::thread::spawn(move || {
        queue.here();
        ready.send(()).unwrap();
        let period = PATIENCE.saturating_mul(10);
        let woken = queue.sleeping(period).map(|job| job.restarts());
        let _told = slept.send((woken, queue.wakes()));
    });
    named.recv_timeout(PATIENCE).unwrap();
    drop(Disk::Thread(Some(jobs)));
    assert_eq!(
        woke.recv_timeout(PATIENCE),
        Ok((Err(mpsc::RecvTimeoutError::Disconnected), 1)),
        "woken once to learn the way is gone, not sleeping it out"
    );
}

#[test]
fn a_disk_let_go_with_jobs_queued_takes_them_and_sleeps_no_more() {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    queue.here();
    let restart = Restart::new(
        crate::core::Hard::default(),
        (crate::log::Base::default(), Vec::new()),
        Vec::new(),
        Until::Queued,
    );
    assert!(
        disk.write(None, Some(restart), (Vec::new(), Vec::new()))
            .is_ok()
    );
    assert!(disk.close().is_ok());
    let (slept, woke) = mpsc::channel();
    let _sleeper = std::thread::spawn(move || {
        let first = queue.sleeping(PATIENCE).map(|job| job.restarts());
        let then = queue.sleeping(PATIENCE).map(|job| job.restarts());
        let _told = slept.send((first, then));
    });
    assert_eq!(
        woke.recv_timeout(PATIENCE),
        Ok((Ok(true), Err(mpsc::RecvTimeoutError::Disconnected))),
        "it takes what was queued, then learns the way is gone"
    );
}

#[test]
fn a_restart_of_its_own_snapshot_waits_only_until_it_is_queued() {
    // The disk's thread takes one itself, once a sync lets it commit.
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    let restart = Restart::new(
        crate::core::Hard::default(),
        (crate::log::Base::default(), Vec::new()),
        Vec::new(),
        Until::Queued,
    );
    assert!(
        disk.write(None, Some(restart), (Vec::new(), Vec::new()))
            .is_ok()
    );
    let job = queue.queued().unwrap();
    assert!(job.restarts(), "the restart is queued");
    assert!(job.durable().is_none(), "and nobody waits for it");
}

/// A disk whose every job is durable at once.
fn instant_disk() -> Disk {
    let (jobs, queue) = disk::way();
    let _disk = std::thread::spawn(move || {
        while let Some(job) = queue.next() {
            if let Some(durable) = job.durable() {
                let _told = durable.send(());
            }
        }
    });
    Disk::Thread(Some(jobs))
}

/// A driver of a replica of the voters n1 and n2, in `term`, whose link
/// posts to the receiver.
fn wired(term: u64) -> (Driver<Wire, Record>, mpsc::Receiver<Post>) {
    let config = Config::new(node(1), Patience::new(1_000, 2_000), 500, 1);
    let hard = crate::core::Hard::new(Term::new(term), None);
    let members = Members::new([node(1), node(2)].into_iter().collect(), BTreeSet::new());
    let mut driver = bare(Core::recover(
        config,
        hard,
        crate::log::Base::default(),
        vec![Entry::new(Term::ZERO, Payload::Change(members))],
    ));
    let (post, posts) = mpsc::channel();
    driver.link = Wire { me: node(1), post };
    driver.disk = instant_disk();
    (driver, posts)
}

/// What the driver sent, as image transfers.
fn transfers(posts: &mpsc::Receiver<Post>) -> Vec<crate::image::Transfer> {
    posts
        .try_iter()
        .filter_map(|(_, _, mail)| match mail {
            Mail::Image(transfer) => Some(transfer),
            Mail::Core(_) => None,
        })
        .collect()
}

/// The leader's image of two chunks, at index 5 of term 4.
fn leaders_image() -> crate::image::Held<Vec<Vec<u8>>> {
    // n1 stays a voter: its proposals' outcome is unknown because the
    // image took the place of its state, not because it was left out.
    let voters = Members::new([node(1), node(2)].into_iter().collect(), BTreeSet::new());
    let base = crate::log::Base::new(
        crate::position::Position::new(Index::new(5), Term::new(4)),
        Some((Index::new(1), voters)),
    );
    let mut leader = Record::default();
    for n in 1..=5 {
        leader.apply(Index::new(n), &[u8::try_from(n).unwrap()]);
    }
    crate::image::Held::name(base, leader.image(Index::new(5)).unwrap()).unwrap()
}

#[test]
fn a_replica_takes_an_image_of_its_term_or_later_and_tells_its_proposals() {
    use crate::image::Transfer;
    let (mut driver, posts) = wired(3);
    let (answer, ticket) = channel(&asleep());
    let _waits = driver.waiting.insert(Index::new(1), (Term::new(3), answer));
    let leader = leaders_image();
    let Transfer::Offer { base, manifest, .. } = leader.offer(Term::new(4)) else {
        panic!("an offer")
    };
    let offer = |term| Transfer::Offer {
        term: Term::new(term),
        base: base.clone(),
        manifest: manifest.clone(),
    };
    driver.transfer(node(2), offer(2)).unwrap();
    assert!(transfers(&posts).is_empty(), "an older term's offer");
    driver.transfer(node(2), offer(4)).unwrap();
    let asked = transfers(&posts);
    assert!(
        matches!(asked.as_slice(), [Transfer::Want { lacks, .. }] if *lacks == vec![0, 1]),
        "a later term's offer: {asked:?}"
    );
    let chunks = leader.chunks(Term::new(4), &[0, 1]).unwrap();
    for chunk in chunks.clone() {
        let Transfer::Chunk {
            at, index, bytes, ..
        } = chunk
        else {
            panic!("a chunk")
        };
        let stale = Transfer::Chunk {
            term: Term::new(2),
            at,
            index,
            bytes,
        };
        driver.transfer(node(2), stale).unwrap();
    }
    assert_eq!(
        driver.machine.restores.load(Ordering::SeqCst),
        0,
        "an older term's chunks"
    );
    for chunk in chunks {
        driver.transfer(node(2), chunk).unwrap();
    }
    assert_eq!(driver.machine.restores.load(Ordering::SeqCst), 1);
    assert_eq!(driver.applied, Index::new(5));
    assert_eq!(driver.machine.applied.lock().unwrap().len(), 5);
    assert_eq!(
        ticket.try_take(),
        Some(Outcome::Unknown),
        "a proposal it made learns nothing more"
    );
}

#[test]
fn an_image_the_machine_went_past_while_its_chunks_came_is_not_restored() {
    use crate::image::Transfer;
    let (mut driver, posts) = wired(3);
    let leader = leaders_image();
    driver
        .transfer(node(2), leader.offer(Term::new(4)))
        .unwrap();
    assert!(
        matches!(transfers(&posts).as_slice(), [Transfer::Want { .. }]),
        "it asks for the chunks"
    );
    // Entries the leader sent meanwhile took the machine past the image.
    driver.applied = Index::new(6);
    for chunk in leader.chunks(Term::new(4), &[0, 1]).unwrap() {
        driver.transfer(node(2), chunk).unwrap();
    }
    assert_eq!(
        driver.machine.restores.load(Ordering::SeqCst),
        0,
        "the older image does not take the newer state's place"
    );
    assert_eq!(driver.applied, Index::new(6));
}

#[test]
fn a_replica_sends_chunks_only_of_its_image_in_its_term() {
    use crate::image::Transfer;
    let (mut driver, posts) = wired(4);
    driver.held = Some(leaders_image());
    let at = crate::position::Position::new(Index::new(5), Term::new(4));
    let elsewhere = crate::position::Position::new(Index::new(6), Term::new(4));
    let want = |term, image| Transfer::Want {
        term: Term::new(term),
        at: image,
        lacks: vec![1],
    };
    driver.transfer(node(2), want(3, at)).unwrap();
    driver.transfer(node(2), want(4, elsewhere)).unwrap();
    assert!(transfers(&posts).is_empty(), "another term, another image");
    driver.transfer(node(2), want(4, at)).unwrap();
    assert!(matches!(
        transfers(&posts).as_slice(),
        [Transfer::Chunk { index: 1, .. }]
    ));
}

#[test]
fn a_replica_offers_the_image_its_machine_holds_at_its_snapshot() {
    let (mut driver, posts) = wired(4);
    driver
        .offer(node(2), Term::new(4), &crate::log::Base::default())
        .unwrap();
    assert!(
        matches!(
            transfers(&posts).as_slice(),
            [crate::image::Transfer::Offer { .. }]
        ),
        "it takes the image there"
    );
    assert!(driver.held.is_some(), "and keeps it");
}

#[test]
fn proposals_of_a_member_stay_waiting() {
    let (mut driver, _posts) = wired(1);
    let (answer, ticket) = channel(&asleep());
    let _waits = driver.waiting.insert(Index::new(1), (Term::new(1), answer));
    driver.orphan();
    assert!(ticket.try_take().is_none(), "a member learns of commits");
    assert_eq!(driver.waiting.len(), 1);
}

mod fast;
mod leaving;
mod paced;

#[test]
fn a_loose_lone_replica_commits_from_memory_and_syncs_what_it_owes_when_stopped() {
    let (started, dir) = lone(10, Record::default());
    first_commit(&started.handle(), b"a");
    started
        .handle()
        .keep(super::Syncs::Every(Duration::from_secs(3600)));
    assert_eq!(
        started.handle().status().unwrap().keeping(),
        crate::core::Keeping::Loose,
        "it loosens as it is told"
    );
    assert!(
        matches!(
            started.handle().propose(b"b".to_vec()).settle(),
            Some(Outcome::Applied(..))
        ),
        "b commits before an hour is up"
    );
    started.stop().unwrap();
    let (_, recovered) = Journal::open(dir.path(), Options::default()).unwrap();
    assert!(
        recovered.entries.iter().any(|entry| matches!(
            entry.payload(),
            Payload::Command(command) if **command == *b"b"
        )),
        "stopping synced it"
    );
    assert_eq!(
        recovered.hard.keeping(),
        crate::core::Keeping::Loose,
        "and it stays loose"
    );
}

#[test]
fn a_loose_replica_commits_from_memory_and_its_disk_syncs_once_its_period_is_up() {
    let (started, _dir) = lone(10, Record::default());
    first_commit(&started.handle(), b"a");
    let handle = started.handle();
    handle.keep(super::Syncs::Every(Duration::from_secs(3600)));
    for command in [b"b", b"c"] {
        assert!(
            matches!(
                handle.propose(command.to_vec()).settle(),
                Some(Outcome::Applied(..))
            ),
            "it commits from memory"
        );
    }
    let status = handle.status().unwrap();
    assert!(
        status.durable() < status.last().index(),
        "an hour is not up: {status:?}"
    );
    started.stop().unwrap();
}

/// What a disk's thread tells: each write the journal holds.
struct Heard(Mutex<mpsc::Sender<WriteId>>);

impl disk::Told for Heard {
    fn synced(&self, id: WriteId) {
        let _heard = self.0.lock().unwrap().send(id);
    }

    fn stop(&self) {}
}

#[test]
fn a_loose_disk_syncs_a_write_nobody_waits_for_once_its_period_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let (journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    let (heard, synced) = mpsc::channel();
    let _thread = std::thread::spawn(move || disk::sync(journal, queue, &Heard(Mutex::new(heard))));
    assert!(
        disk.pace(super::Syncs::Every(Duration::from_millis(20)))
            .is_ok()
    );
    let entry = Entry::new(Term::new(1), Payload::Command(b"loose".as_slice().into()));
    let write = Write::new(WriteId::first(), Index::ZERO, vec![entry]);
    assert!(disk.write(None, None, (Vec::new(), vec![write])).is_ok());
    assert_eq!(
        synced.recv_timeout(PATIENCE),
        Ok(WriteId::first()),
        "its period up, it syncs what nobody woke it for"
    );
    drop(disk);
}

#[test]
fn a_loose_disk_owes_writes_nobody_waits_for_until_it_is_let_go() {
    let dir = tempfile::tempdir().unwrap();
    let (journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    let (heard, synced) = mpsc::channel();
    let _thread = std::thread::spawn(move || disk::sync(journal, queue, &Heard(Mutex::new(heard))));
    let hour = super::Syncs::Every(Duration::from_secs(3600));
    for before in [0, 1].map(Index::new) {
        let entry = Entry::new(Term::new(1), Payload::Command(b"loose".as_slice().into()));
        let write = Write::new(WriteId::first(), before, vec![entry]);
        assert!(disk.pace(hour).is_ok());
        assert!(disk.write(None, None, (Vec::new(), vec![write])).is_ok());
        // Wakes the disk's thread to take the write, and waits for no sync.
        assert!(disk.pace(hour).is_ok());
        assert_eq!(
            synced.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout),
            "an hour is not up"
        );
    }
    drop(disk);
    assert_eq!(synced.recv_timeout(PATIENCE), Ok(WriteId::first()));
    assert!(synced.recv_timeout(PATIENCE).is_err(), "both at once");
}

#[test]
fn a_keyed_replica_signs_its_journal_once_asked() {
    let dir = tempfile::tempdir().unwrap();
    let ring = oleaph_wal::Keyring::of(&oleaph_crypto::NodeSecret::from_seed([7; 32]));
    let mut options = Options::default();
    options.integrity = oleaph_wal::Integrity::Keyed(ring);
    let started = lone_opened(dir.path(), options.clone(), 10, Record::default());
    first_commit(&started.handle(), b"a");
    started.handle().protect(oleaph_wal::Protection::Signature(
        oleaph_wal::Signer::PostQuantum,
    ));
    assert!(
        matches!(
            started.handle().propose(b"b".to_vec()).settle(),
            Some(Outcome::Applied(..))
        ),
        "b commits"
    );
    started.stop().unwrap();
    assert!(
        matches!(
            Journal::open(dir.path(), Options::default()),
            Err(crate::JournalError::Wal(oleaph_wal::Error::Corrupt { .. }))
        ),
        "a signed segment needs the key"
    );
    let (_, recovered) = Journal::open(dir.path(), options).unwrap();
    let commands: Vec<_> = recovered
        .entries
        .iter()
        .filter_map(|entry| {
            if let Payload::Command(command) = entry.payload() {
                Some(command.to_vec())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(commands, [b"a".to_vec(), b"b".to_vec()], "both, checked");
}

#[test]
fn a_fence_holds_up_only_what_was_checked_before_it_in_its_term() {
    let fence = Fence::At(Term::new(2), Index::new(10));
    assert!(
        fence.after(Term::new(2), Index::new(9)),
        "checked before it"
    );
    assert!(!fence.after(Term::new(2), Index::new(10)), "checked at it");
    assert!(
        !fence.after(Term::new(3), Index::new(7)),
        "one of an earlier term may be gone from the log"
    );
    assert!(!Fence::None.after(Term::new(2), Index::ZERO), "none");
}

#[test]
fn compaction_waits_for_its_entries_and_then_for_its_state() {
    let base = Index::new(10);
    let at = |entries: u64| Index::new(10 + entries);
    let every = Compaction::every(4);
    assert!(!every.due(base, at(3), (u64::MAX, 0)), "too few entries");
    assert!(every.due(base, at(4), (0, u64::MAX)), "enough entries");
    let state = Compaction::with_state(4, 100);
    assert!(!state.due(base, at(3), (u64::MAX, 0)), "too few entries");
    assert!(
        !state.due(base, at(4), (49, 50)),
        "fewer bytes than the image"
    );
    assert!(
        state.due(base, at(4), (50, 50)),
        "as many bytes as the image"
    );
    assert!(state.due(base, at(4), (100, 1000)), "the most bytes");
    assert!(!state.due(base, at(4), (99, 1000)), "below the most bytes");
    let within = state.within(200);
    assert!(!within.due(base, at(3), (199, 0)), "short of the limit");
    assert!(within.due(base, at(3), (200, 1000)), "at the limit");
    assert!(!Compaction::never().due(base, at(u64::MAX - 10), (u64::MAX, 0)));
}

#[test]
fn a_replica_takes_images_as_its_commands_catch_up_with_its_state() {
    // Each command takes 2 bytes, and 14 in the image.
    let images = |compaction| {
        let cluster = Cluster::compacting(compaction);
        for n in 0..60_u8 {
            let _at = cluster.commit(&[b'c', n]);
        }
        cluster.machines[&cluster.leader()]
            .images
            .load(Ordering::SeqCst)
    };
    let growing = images(Compaction::with_state(1, u64::MAX));
    assert!(
        (1..=5).contains(&growing),
        "{growing} images as its state grew"
    );
    let capped = images(Compaction::with_state(1, 4));
    // Every 2 commands, but for those it skips while it takes one.
    assert!(capped >= 10, "{capped} images every 4 bytes of commands");
}

#[test]
fn a_replica_takes_no_image_the_core_could_not_put_in_place() {
    let mut driver = bare_driver();
    assert!(
        driver.core.compactable(driver.applied).is_err(),
        "nothing applied"
    );
    driver.compact().unwrap();
    assert_eq!(driver.machine.images.load(Ordering::SeqCst), 0);
}

#[test]
fn an_imager_takes_one_image_at_a_time() {
    let (hand, _handed) = mpsc::channel::<Ready<Vec<Vec<u8>>>>();
    assert!(Imager::<Ready<Vec<Vec<u8>>>>::AtOnce.idle());
    assert!(Imager::Thread(Some(hand.clone()), Busy::Idle).idle());
    assert!(!Imager::Thread(Some(hand), Busy::Taking).idle());
}

/// A lookout for tasks that sleep until their answers wake them.
fn asleep() -> Lookout {
    Lookout::new(Waiting::Asleep)
}
