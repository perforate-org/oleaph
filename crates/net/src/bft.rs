//! BFT replicas on QUIC.
//!
//! A replica's [`Wire`] is its [`Host`]: it frames each message with the
//! shard's id and queues it for the peer it is for, and a task per peer
//! sends the queue on that peer's persistent connection, one message at a
//! time, on the BFT channel. A message that finds its queue full, or its
//! peer unreachable, is lost: the protocol asks again for what it needs.
//! The peers are the charter's committee's at first; the replica tells
//! its wire of each member a later committee brings, as the change that
//! starts it names them.
//!
//! A replica tells its wire of each shard a split of its own made, and the
//! wire hands it on to the node as a [`Birth`], to start a replica of.
//!
//! The server hands what a committee's member sends to the shard's
//! replica's [`Inlet`], threads of its own: taking a message in writes
//! the replica's journal. A timer that expires runs on a blocking thread,
//! and so does the replica's beat: a task has it ask again, now and then,
//! for what did not come, for as long as it lives.
//!
//! A replica applies the heights it commits on a thread of its own, so that
//! its consensus goes on meanwhile, and learns what became of them on a
//! blocking thread.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::sync::{Arc, Weak};
use std::time::Duration;

use oleaph_bft::dag::{Applying, Handout, Host, Member, Message, Parting, Round, Standing};
use oleaph_bft::{Pace, Parted, Posted};
use oleaph_client::{Admitted, Call, Reply};
use oleaph_consensus::{Error, NodeId, Peer};
use oleaph_crypto::{Chain, SigningKey, VerifyingKey};
use oleaph_raft::Transport as _;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_turns::Whose;
use parking_lot::{Mutex, RwLock};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, block_in_place};

use self::inlet::Inlet;
use self::share::Room;
pub(crate) use self::share::Share;
pub use self::vouching::{Believed, Notice, Verdict, Vouching};
use crate::connection::{Quic, QuicLink};
use crate::roster::Members;
use crate::wall::Wall;

mod backlog;
pub(crate) mod guests;
mod inlet;
pub(crate) mod letterbox;
mod share;
mod vouching;

/// A BFT replica whose host is QUIC.
pub type BftReplica = oleaph_bft::dag::Replica<Wire>;

/// How many messages wait for one peer before more are dropped.
const QUEUE: usize = 1024;

/// How many parts of a state wait to be read for one peer before more are
/// dropped: more than one that lags asks for at once.
const HANDED: usize = 64;

/// How long one message may take to reach a peer and be taken in.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// A shard a split of another made, as a replica of the other hands it
/// on: for the node to start a replica of, and to keep, so that it starts
/// it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Birth {
    from: ShardId,
    parted: Parted,
}

impl Birth {
    /// `parted`, which a split of shard `from` made.
    #[must_use]
    pub const fn new(from: ShardId, parted: Parted) -> Self {
        Self { from, parted }
    }

    /// The shard the split was of.
    #[must_use]
    pub const fn from(&self) -> ShardId {
        self.from
    }

    /// The new shard, as the split made it.
    #[must_use]
    pub const fn parted(&self) -> &Parted {
        &self.parted
    }
}

/// Who hands out what is said on the BFT shards a node keeps: what their apps
/// publish, and what their transactions tell.
pub trait Posts: Send + Sync + fmt::Debug {
    /// Hands out `posted`, which was said in `space` on the
    /// shard `notice` names. A replica calls it as it applies a height,
    /// in the order of the messages: it does not wait.
    fn post(&self, notice: Notice, space: SpaceId, posted: &Posted);
}

/// Who takes the shards that splits of a node's replicas make.
pub trait Births: Send + Sync + fmt::Debug {
    /// Takes `birth`, for the node to start a replica of and to keep. A replica
    /// calls it as it applies the height that made the split: it does not wait.
    ///
    /// Whoever takes it [tells](Parted::tell) once it is on disk, which the
    /// replica may wait for.
    fn take(&self, birth: Birth);
}

impl Births for mpsc::UnboundedSender<Birth> {
    /// A node that stopped listening starts no replica of it now, and learns of
    /// it again as the journal replays.
    fn take(&self, birth: Birth) {
        let _sent = self.send(birth);
    }
}

/// Whom the replicas a node runs tell what their heights did.
#[derive(Debug, Clone)]
pub struct Tidings {
    /// Where they hand on the shards their splits made.
    births: Arc<dyn Births>,
    /// Who hands out what is said on them, if anyone.
    posts: Option<Arc<dyn Posts>>,
}

impl Tidings {
    /// The shards their splits make go to `births`, and what is said on them
    /// to no one.
    #[must_use]
    pub fn new(births: Arc<dyn Births>) -> Self {
        Self {
            births,
            posts: None,
        }
    }

    /// The same, with what is said on them handed to `posts`.
    #[must_use]
    pub fn posting(mut self, posts: Arc<dyn Posts>) -> Self {
        self.posts = Some(posts);
        self
    }
}

/// Starts BFT replicas that reach their peers through one [`Quic`].
#[derive(Debug)]
pub struct Wiring {
    quic: Quic,
    shard: ShardId,
    caller: SigningKey,
    tidings: Tidings,
    runtime: Handle,
}

impl Wiring {
    /// Wires the replica of `shard` to `quic`, on the Tokio runtime this
    /// is called on, signing what it proposes with `caller`, and telling
    /// `tidings` what its heights did.
    ///
    /// # Errors
    ///
    /// When it is not called on a Tokio runtime.
    pub fn new(
        quic: Quic,
        shard: ShardId,
        caller: SigningKey,
        tidings: Tidings,
    ) -> io::Result<Self> {
        let runtime = Handle::try_current().map_err(io::Error::other)?;
        Ok(Self {
            quic,
            shard,
            caller,
            tidings,
            runtime,
        })
    }

    /// Starts `member`, which its journal and the state it kept made,
    /// reaching the committee's members at `peers`. It waits for the
    /// leaders of a round as `pace` says, and asks again for what did
    /// not come that often.
    #[must_use]
    pub fn start(
        self,
        member: Member,
        peers: BTreeMap<NodeId, Peer>,
        pace: Pace,
    ) -> Arc<BftReplica> {
        let runtime = self.runtime.clone();
        let replica = Arc::new_cyclic(|replica| {
            let wire = Wire {
                node: member.node(),
                shard: self.shard,
                quic: self.quic,
                queues: Mutex::new(BTreeMap::new()),
                timer: Mutex::new(None),
                replica: Weak::clone(replica),
                caller: self.caller,
                tidings: self.tidings,
                runtime: self.runtime,
            };
            for (node, peer) in &peers {
                wire.meet(*node, peer);
            }
            oleaph_bft::dag::Replica::start(member, peers, pace, wire)
        });
        drop(runtime.spawn(beat(Arc::downgrade(&replica), pace.rank())));
        replica
    }
}

/// Has `replica` ask again for what did not come, `every` so often,
/// until it is dropped.
async fn beat(replica: Weak<BftReplica>, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        let Some(replica) = replica.upgrade() else {
            return;
        };
        // A replica that panicked asks for nothing more.
        if tokio::task::spawn_blocking(move || replica.beat())
            .await
            .is_err()
        {
            return;
        }
    }
}

/// A frame on its way to a peer, with the room it takes in what may wait
/// for that peer until it is sent.
type Outbound = (Vec<u8>, Room);

/// Where the frames for one peer wait.
#[derive(Debug)]
struct Outlet {
    queue: mpsc::Sender<Outbound>,
    share: Share,
    /// The parts of a state for it that are yet to be read.
    handed: mpsc::Sender<Handout>,
}

impl Outlet {
    /// Queues `frame`, unless the peer is behind or gone and too much
    /// waits for it already.
    fn send(&self, frame: Vec<u8>) {
        if let Some(room) = self.share.room_now(frame.len()) {
            let _queued = self.queue.try_send((frame, room));
        }
    }
}

/// Reads each part of a state of `shard` that `handed` holds for one peer, one
/// at a time and away from the consensus, and puts it in `queue` once `most`
/// has room for it.
async fn read(
    shard: ShardId,
    mut handed: mpsc::Receiver<Handout>,
    (queue, most): (mpsc::Sender<Outbound>, Share),
) {
    while let Some(handout) = handed.recv().await {
        let whose = Whose::of((shard, "states for members that lag"));
        let made = move || {
            let message = handout.make()?;
            frame(shard, &message).ok()
        };
        let Ok(made) = oleaph_aside::aside(whose, made).await else {
            return;
        };
        let Some(frame) = made else {
            continue;
        };
        if let Some(room) = most.room(frame.len()).await {
            let _queued = queue.send((frame, room)).await;
        }
    }
}

/// Sends what `waiting` holds to one peer, in order, until the queue
/// closes with its replica.
async fn carry(mut link: QuicLink, mut waiting: mpsc::Receiver<Outbound>) {
    while let Some((frame, _room)) = waiting.recv().await {
        // Posted, not asked: waiting for each answer would hold every
        // later message a round trip and the peer's handling behind it.
        // A message lost is asked for again.
        let _sent = link.post_bft(&frame, SEND_TIMEOUT).await;
    }
}

/// The QUIC [`Host`] of one BFT replica.
#[derive(Debug)]
pub struct Wire {
    /// The node it runs on, which sends itself nothing.
    node: NodeId,
    shard: ShardId,
    quic: Quic,
    /// The queue to each other member of every committee it knows.
    queues: Mutex<BTreeMap<NodeId, Outlet>>,
    /// The timer armed last.
    timer: Mutex<Option<AbortHandle>>,
    /// The replica the timer expires, once it runs.
    replica: Weak<BftReplica>,
    /// The key it signs the ingress it proposes with.
    caller: SigningKey,
    tidings: Tidings,
    runtime: Handle,
}

impl Host for Wire {
    fn send(&self, to: NodeId, message: &Message) {
        let Ok(frame) = frame(self.shard, message) else {
            return;
        };
        if let Some(outlet) = self.queues.lock().get(&to) {
            outlet.send(frame);
        }
    }

    /// Has it read away from the consensus, unless too much for that peer waits.
    fn hand(&self, handout: Handout) {
        if let Some(outlet) = self.queues.lock().get(&handout.to()) {
            let _queued = outlet.handed.try_send(handout);
        }
    }

    /// Opens a queue to `node` at `peer`, in place of any it had: the
    /// queue it replaces closes, and its task ends.
    fn meet(&self, node: NodeId, peer: &Peer) {
        if node == self.node {
            return;
        }
        let (queue, waiting) = mpsc::channel(QUEUE);
        let link = self.quic.connect(node, peer);
        drop(self.runtime.spawn(carry(link, waiting)));
        let share = Share::default();
        let (handed, parts) = mpsc::channel(HANDED);
        let on = (queue.clone(), share.clone());
        drop(self.runtime.spawn(read(self.shard, parts, on)));
        let outlet = Outlet {
            queue,
            share,
            handed,
        };
        drop(self.queues.lock().insert(node, outlet));
    }

    async fn aside<T: Send + 'static>(
        &self,
        whose: Whose,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Error> {
        oleaph_aside::aside(whose, work)
            .await
            .map_err(|stopped| Error::Failed(stopped.into()))
    }

    /// Has the runtime's other work go on, on another thread if this is one
    /// of those that carry it.
    fn stall(wait: &mut dyn FnMut()) {
        let carries = Handle::try_current()
            .is_ok_and(|runtime| runtime.runtime_flavor() == RuntimeFlavor::MultiThread);
        if carries {
            block_in_place(wait);
        } else {
            wait();
        }
    }

    fn wake(&self, round: Round, after: Duration) {
        let replica = Weak::clone(&self.replica);
        let timer = self.runtime.spawn(async move {
            tokio::time::sleep(after).await;
            if let Some(replica) = replica.upgrade() {
                // A replica that panicked expires nothing more.
                let _expired = tokio::task::spawn_blocking(move || replica.expire(round)).await;
            }
        });
        let earlier = self.timer.lock().replace(timer.abort_handle());
        if let Some(earlier) = earlier {
            earlier.abort();
        }
    }

    fn caller(&self) -> &SigningKey {
        &self.caller
    }

    /// Apart from its consensus. Heights that ran before the replica was
    /// there to be told, as it started, it learns of at its next step, at
    /// the latest its next beat.
    fn applying(&self) -> Applying {
        let (replica, runtime) = (Weak::clone(&self.replica), self.runtime.clone());
        Applying::Apart(Box::new(move || {
            let replica = Weak::clone(&replica);
            // One that panicked learns of nothing more.
            drop(runtime.spawn_blocking(move || collect(&replica)));
        }))
    }

    fn parting(&self) -> Parting {
        let (shard, births) = (self.shard, Arc::clone(&self.tidings.births));
        Parting::new(move |parted| {
            births.take(Birth::new(shard, parted.clone()));
        })
    }

    fn post(&self, space: SpaceId, posted: &Posted) {
        if let Some(posts) = &self.tidings.posts {
            let (height, place) = posted.order();
            let notice = Notice::new(self.shard, (height.get(), place));
            let notice = notice.within(posted.area().cloned());
            posts.post(notice, space, posted);
        }
    }
}

/// Has `replica` learn what became of the heights it applied apart, unless
/// it was dropped.
fn collect(replica: &Weak<BftReplica>) {
    if let Some(replica) = replica.upgrade() {
        replica.collect();
    }
}

/// `message` for the replica of `shard`: the shard's id, then the message.
fn frame(shard: ShardId, message: &Message) -> io::Result<Vec<u8>> {
    let mut frame = shard.get().to_le_bytes().to_vec();
    message.encode(&mut frame)?;
    Ok(frame)
}

/// The shard a frame is for, and its message.
fn unframe(frame: &[u8]) -> Option<(ShardId, Message)> {
    let (shard, message) = frame.split_first_chunk::<8>()?;
    let message = Message::decode(message).ok()?;
    Some((ShardId::new(u64::from_le_bytes(*shard)), message))
}

/// The BFT replicas a node serves, by shard: shared by every clone, and
/// growing as the node starts replicas of the shards splits make.
#[derive(Debug, Clone, Default)]
pub struct Replicas {
    replicas: Arc<RwLock<BTreeMap<ShardId, Served>>>,
    /// What each member may have waiting for them, whichever it is for.
    shares: Arc<Mutex<BTreeMap<NodeId, Share>>>,
}

/// A replica a node serves, and the inlet that takes in what its
/// committee sends it.
#[derive(Debug, Clone)]
struct Served {
    replica: Arc<BftReplica>,
    inlet: Arc<Inlet>,
}

impl Replicas {
    /// Serves `replica` as the replica of `shard`, unless it serves one
    /// already: returns whether it took it.
    ///
    /// # Errors
    ///
    /// When the thread that takes in its messages does not start.
    pub fn insert(&self, shard: ShardId, replica: Arc<BftReplica>) -> io::Result<Taken> {
        let mut replicas = self.replicas.write();
        if replicas.contains_key(&shard) {
            return Ok(Taken::Held);
        }
        let inlet = Arc::new(Inlet::open(shard, Arc::clone(&replica))?);
        drop(replicas.insert(shard, Served { replica, inlet }));
        drop(replicas);
        Ok(Taken::New)
    }

    /// Serves the replica of `shard` no more, if it served one: that is gone
    /// once nothing else has to do with it. To be called within a Tokio
    /// runtime.
    #[must_use]
    pub fn remove(&self, shard: ShardId) -> Option<Weak<BftReplica>> {
        let served = self.replicas.write().remove(&shard)?;
        let replica = Arc::downgrade(&served.replica);
        // The inlet takes in what waits there first.
        drop(tokio::task::spawn_blocking(move || drop(served)));
        Some(replica)
    }

    /// The replica of `shard`, if it serves one.
    #[must_use]
    pub fn get(&self, shard: ShardId) -> Option<Arc<BftReplica>> {
        self.replicas
            .read()
            .get(&shard)
            .map(|served| Arc::clone(&served.replica))
    }

    /// The replica of `shard`, if it serves one that is not behind. One that is
    /// would hold a write until it catches up, and does not know yet what became
    /// of one: the node answers as one without a replica would, and the client
    /// asks another.
    pub(crate) fn current(&self, shard: ShardId) -> Option<Arc<BftReplica>> {
        let replica = self.get(shard);
        replica.filter(|replica| replica.standing() != Standing::Behind)
    }

    /// Every replica it serves now, by shard.
    #[must_use]
    pub fn all(&self) -> BTreeMap<ShardId, Arc<BftReplica>> {
        self.replicas
            .read()
            .iter()
            .map(|(shard, served)| (*shard, Arc::clone(&served.replica)))
            .collect()
    }

    /// Room for a frame of `bytes` from `sender`, a member of a committee,
    /// once the replicas took in enough of what it sent before; none for
    /// one longer than any member sends.
    pub(crate) async fn room(&self, sender: NodeId, bytes: usize) -> Option<Room> {
        let share = self.shares.lock().entry(sender).or_default().clone();
        share.room(bytes).await
    }

    /// Hands the message `frame` holds to its shard's replica, when
    /// `sender` is a member of that shard's committee. Frames that are not
    /// are dropped, as a lost message would be. The message holds `room`
    /// until the replica took it in.
    pub(crate) async fn deliver(&self, sender: NodeId, frame: &[u8], room: Room) {
        let Some((shard, message)) = unframe(frame) else {
            return;
        };
        // A member of any committee it knows, which may be behind or
        // ahead of this one's.
        let Some(inlet) = self
            .replicas
            .read()
            .get(&shard)
            .filter(|served| served.replica.knows(sender))
            .map(|served| Arc::clone(&served.inlet))
        else {
            return;
        };
        inlet.send(sender, message, room).await;
    }

    /// Answers `call` from the replica of `shard`, if this node holds one.
    pub(crate) async fn answer(&self, shard: ShardId, call: Call) -> Result<Reply, Call> {
        if self.get(shard).is_none() {
            return Err(call);
        }
        let Some(replica) = self.current(shard) else {
            return Ok(Reply::NoReplica);
        };
        Ok(oleaph_client::answer_bft(&replica, call, &Wall).await)
    }

    /// `call`, if the replica of `shard` answers it for a guest that holds
    /// the last key of `chain`, and that replica.
    ///
    /// # Errors
    ///
    /// What the guest is told instead.
    pub(crate) fn admit(
        &self,
        shard: ShardId,
        chain: Option<&Chain>,
        call: Call,
    ) -> Result<(Arc<BftReplica>, Admitted), Reply> {
        let replica = self.current(shard).ok_or(Reply::NoReplica)?;
        let admitted = oleaph_client::admit_guest(&replica, chain, call)?;
        Ok((replica, admitted))
    }
}

/// Whether [`Replicas::insert`] took a replica.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Taken {
    /// It serves it from now on.
    New,
    /// It served one of the shard already, and goes on serving that.
    Held,
}

impl Members for Replicas {
    /// Whoever has it in a committee that a replica knows.
    fn holder(&self, key: &VerifyingKey) -> Option<NodeId> {
        let replicas = self.replicas.read();
        let holder = replicas.values().find_map(|it| it.replica.holder(key));
        drop(replicas);
        holder
    }
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Epoch;
    use oleaph_bft::dag::Message;
    use oleaph_shard::ShardId;

    use super::{Host as _, NodeId, Outlet, QUEUE, Replicas, Share, Wire, frame, mpsc, unframe};

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_long_wait_for_the_member_leaves_the_node_s_other_work_going() {
        let (tell, told) = std::sync::mpsc::channel();
        let next = async move { tell.send(()).unwrap() };
        let waits = tokio::spawn(async move {
            // It waits for what the only thread that carries tasks does next.
            drop(tokio::spawn(next));
            let wait = std::time::Duration::from_secs(10);
            let mut heard = None;
            Wire::stall(&mut || heard = told.recv_timeout(wait).ok());
            heard
        });
        assert_eq!(waits.await.unwrap(), Some(()));
    }

    #[tokio::test]
    async fn a_runtime_of_one_thread_waits_for_the_member_itself() {
        let mut waited = false;
        Wire::stall(&mut || waited = true);
        assert!(waited);
    }

    #[tokio::test]
    async fn a_member_that_fills_its_share_leaves_the_others_theirs() {
        let replicas = Replicas::default();
        let whole = replicas.room(NodeId::new(1), Share::BYTES).await;
        assert!(whole.is_some(), "its whole share");
        // Every shard's replica shares what a member may have waiting.
        let share = replicas.shares.lock().get(&NodeId::new(1)).cloned();
        assert!(share.unwrap().room_now(1).is_none(), "nothing left");
        let other = replicas.room(NodeId::new(2), Share::BYTES).await;
        assert!(other.is_some(), "another's own share");
        drop((whole, other));
    }

    #[tokio::test]
    async fn frames_past_a_peers_share_are_dropped_until_some_are_sent() {
        let (queue, mut waiting) = mpsc::channel(QUEUE);
        let share = Share::default();
        let (handed, _parts) = mpsc::channel(1);
        let outlet = Outlet {
            queue,
            share,
            handed,
        };
        outlet.send(vec![1; Share::BYTES - 1]);
        outlet.send(vec![2; 2]);
        outlet.send(vec![3; 1]);
        let mut sent = || waiting.try_recv().ok().map(|(frame, _)| frame[0]);
        assert_eq!([sent(), sent(), sent()], [Some(1), Some(3), None]);
        outlet.send(vec![4; Share::BYTES]);
        assert_eq!(sent(), Some(4), "room again");
    }

    #[test]
    fn a_frame_names_its_shard() {
        let message = Message::Sits(Epoch::new(7));
        let framed = frame(ShardId::new(9), &message).unwrap();
        assert_eq!(
            unframe(&framed),
            Some((ShardId::new(9), message)),
            "round trip"
        );
        assert_eq!(unframe(&framed[..7]), None, "no shard");
        assert_eq!(unframe(&framed[..8]), None, "no message");
    }
}
