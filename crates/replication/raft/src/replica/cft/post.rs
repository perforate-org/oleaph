//! How an `oleaph-cft` replica's mail reaches the other replicas of its
//! shard: through a [`Transport`], from tasks of the async runtime.
//!
//! A replica hands mail to its [`Post`] while it holds its core, so the
//! post only queues it, from whatever thread holds the core. Each peer has
//! an outbox and a courier, a task that
//! takes everything queued for the peer and sends it as one
//! [`Request::Mail`], or as several if it is more than a [`LOAD`], one
//! after the other: each has the whole deadline to go out.
//! Mail to one peer thus goes out in order, and a burst goes out as one
//! message. Raft takes mail that is lost or late in its stride, so an
//! outbox that grows past [`QUEUED`] drops its oldest mail, and a courier
//! drops what it could not deliver. A thread outside the runtime cannot
//! start a task, so the post hands each new courier to a task of its own
//! that starts it.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use oleaph_cft::{Link, Mail};
use oleaph_shard::ShardId;
use openraft_rt::AsyncRuntime as _;
use parking_lot::Mutex;

use crate::config::Config;
use crate::network::rpc::{Card, Message, Request};
use crate::network::{Connection as _, Transport};
use crate::types::{NodeId, Peer};

use super::machine::ShardMachine;

/// The most mail an outbox holds: past it, the oldest goes.
const QUEUED: usize = 4096;

/// The most a courier sends at once, in bytes, unless one piece of mail
/// alone takes more. What does not go out within the deadline breaks the
/// connection, and all of it is lost.
const LOAD: usize = 1 << 20;

/// Where the members of a node's shards are reached, as far as it knows
/// from the mail they send and the peers their shards' logs name. Clones
/// share it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Directory(Arc<Mutex<BTreeMap<NodeId, Known>>>);

/// How a node is reached, and the card that names it so.
#[derive(Debug)]
struct Known {
    card: Card,
    peer: Peer,
}

impl Directory {
    /// Takes note that `id` is reached at `peer`.
    pub(crate) fn learn(&self, id: NodeId, peer: &Peer) {
        let mut known = self.0.lock();
        if known.get(&id).map(|known| &known.peer) != Some(peer) {
            let _former = known.insert(
                id,
                Known {
                    card: Card::of(peer),
                    peer: peer.clone(),
                },
            );
        }
    }

    /// Takes note that `id` is reached as `card` names, if it names a
    /// peer. It reads the card only when it is not the one it knows.
    pub(crate) fn introduce(&self, id: NodeId, card: &Card) {
        let mut known = self.0.lock();
        if known.get(&id).map(|known| &known.card) == Some(card) {
            return;
        }
        if let Some(peer) = card.read() {
            let _former = known.insert(
                id,
                Known {
                    card: card.clone(),
                    peer,
                },
            );
        }
    }

    /// Where `id` is reached, if it knows.
    pub(crate) fn find(&self, id: NodeId) -> Option<Peer> {
        self.0.lock().get(&id).map(|known| known.peer.clone())
    }

    /// Where `id` is reached: as it knows, or else as `machine`'s shard
    /// names it, which it then takes note of.
    pub(crate) fn reach(&self, id: NodeId, machine: &ShardMachine) -> Option<Peer> {
        self.find(id).or_else(|| {
            let peer = machine.peers().remove(&id)?;
            self.learn(id, &peer);
            Some(peer)
        })
    }
}

/// Who sends: the replica of `shard` on node `id`, reached at `peer`.
#[derive(Debug, Clone)]
pub(crate) struct Sender {
    shard: ShardId,
    id: NodeId,
    card: Card,
}

impl Sender {
    pub(crate) fn new(shard: ShardId, id: NodeId, peer: &Peer) -> Self {
        Self {
            shard,
            id,
            card: Card::of(peer),
        }
    }
}

/// A replica's [`Link`]: an outbox and a courier for each peer it sent
/// to. Dropping it, as its node does when it stops, closes the outboxes,
/// and each courier ends once it delivered what it had taken.
#[derive(Debug)]
pub(crate) struct Post<T: Transport> {
    sender: Sender,
    transport: T,
    directory: Directory,
    machine: ShardMachine,
    deadline: Duration,
    outboxes: BTreeMap<NodeId, Arc<Outbox>>,
    /// The couriers it hired, until its task starts them.
    hiring: Arc<Pile<Courier<T>>>,
}

impl<T: Transport> Post<T> {
    /// The post of `sender`, which finds its peers in `directory` or as
    /// its shard's `machine` names them, and reaches them through
    /// `transport`, waiting at most `deadline` for each to answer. Its
    /// couriers run on `C`'s runtime: call it there.
    pub(crate) fn new<C: Config>(
        sender: Sender,
        (transport, directory): (T, Directory),
        machine: ShardMachine,
        deadline: Duration,
    ) -> Self {
        let hiring = Arc::new(Pile::default());
        drop(C::Runtime::spawn(hire::<C, T>(Arc::clone(&hiring))));
        Self {
            sender,
            transport,
            directory,
            machine,
            deadline,
            outboxes: BTreeMap::new(),
            hiring,
        }
    }

    /// The outbox for `to`, and its courier, started on first use.
    fn outbox(&mut self, to: NodeId) -> &Outbox {
        self.outboxes.entry(to).or_insert_with(|| {
            let outbox = Arc::new(Outbox::default());
            let courier = Courier {
                sender: self.sender.clone(),
                to,
                transport: self.transport.clone(),
                directory: self.directory.clone(),
                machine: self.machine.clone(),
                deadline: self.deadline,
                outbox: Arc::clone(&outbox),
                connected: None,
            };
            self.hiring.push(courier, Most::Unbounded);
            outbox
        })
    }
}

impl<T: Transport> Link for Post<T> {
    fn send(&mut self, to: NodeId, mail: Mail) {
        self.outbox(to).push(mail);
    }

    fn flush(&mut self) {}
}

impl<T: Transport> Drop for Post<T> {
    fn drop(&mut self) {
        for outbox in self.outboxes.values() {
            outbox.close();
        }
        self.hiring.close();
    }
}

/// Starts the couriers `hiring` takes, until it closes.
async fn hire<C: Config, T: Transport>(hiring: Arc<Pile<Courier<T>>>) {
    while let Some(couriers) = hiring.take().await {
        for courier in couriers {
            drop(C::Runtime::spawn(courier.run()));
        }
    }
}

/// Mail waiting for one peer.
#[derive(Debug, Default)]
struct Outbox(Pile<Mail>);

impl Outbox {
    fn push(&self, mail: Mail) {
        self.0.push(mail, Most::Of(QUEUED));
    }

    fn close(&self) {
        self.0.close();
    }

    /// Everything queued, once there is any, or `None` once the outbox
    /// is closed.
    ///
    /// Once there is mail, it lets the tasks ready to run go first: the
    /// mail they queue meanwhile goes out in the same message, so a burst
    /// of writes costs each peer one packet rather than one a write.
    async fn take(&self) -> Option<Vec<Mail>> {
        self.0.ready().await?;
        Turn::Due.await;
        self.0.take().await
    }
}

/// A future that is ready the second time it is polled: awaiting it lets
/// the other tasks that are ready run first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Due,
    Passed,
}

impl Future for Turn {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        match *self {
            Self::Due => {
                *self = Self::Passed;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Self::Passed => Poll::Ready(()),
        }
    }
}

/// Things waiting for a task that takes them all at once.
struct Pile<I>(Mutex<Heap<I>>);

impl<I> fmt::Debug for Pile<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let heap = self.0.lock();
        f.debug_struct("Pile")
            .field("items", &heap.items.len())
            .field("open", &heap.open)
            .finish()
    }
}

impl<I> Default for Pile<I> {
    fn default() -> Self {
        Self(Mutex::new(Heap {
            items: VecDeque::new(),
            taker: None,
            open: Open::Open,
        }))
    }
}

struct Heap<I> {
    items: VecDeque<I>,
    /// The task, while it waits for something.
    taker: Option<Waker>,
    open: Open,
}

/// Whether a pile takes more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    Open,
    Closed,
}

/// How much a pile holds: past it, the oldest goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Most {
    Of(usize),
    Unbounded,
}

impl<I> Pile<I> {
    fn push(&self, item: I, most: Most) {
        let mut heap = self.0.lock();
        if let Most::Of(most) = most
            && heap.items.len() >= most
        {
            drop(heap.items.pop_front());
        }
        heap.items.push_back(item);
        if let Some(taker) = heap.taker.take() {
            taker.wake();
        }
    }

    fn close(&self) {
        let mut heap = self.0.lock();
        heap.open = Open::Closed;
        if let Some(taker) = heap.taker.take() {
            taker.wake();
        }
    }

    /// Once there is anything piled, or `None` once it is closed.
    async fn ready(&self) -> Option<()> {
        poll_fn(|cx| {
            let mut heap = self.0.lock();
            let ready = match (heap.open, heap.items.is_empty()) {
                (Open::Closed, _) => Poll::Ready(None),
                (Open::Open, false) => Poll::Ready(Some(())),
                (Open::Open, true) => {
                    heap.taker = Some(cx.waker().clone());
                    Poll::Pending
                }
            };
            drop(heap);
            ready
        })
        .await
    }

    /// Everything piled, once there is any, or `None` once it is closed.
    async fn take(&self) -> Option<Vec<I>> {
        poll_fn(|cx| {
            let mut heap = self.0.lock();
            if heap.open == Open::Closed {
                return Poll::Ready(None);
            }
            if heap.items.is_empty() {
                heap.taker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready(Some(heap.items.drain(..).collect()))
        })
        .await
    }
}

/// `mails` in their order, as many together as take no more than a
/// [`LOAD`].
fn loads(mails: Vec<Mail>) -> impl Iterator<Item = Vec<Mail>> {
    let mut left = mails.into_iter().peekable();
    std::iter::from_fn(move || {
        let first = left.next()?;
        let mut bytes = first.weight();
        let mut load = vec![first];
        while let Some(mail) = left.next_if(|mail| bytes.saturating_add(mail.weight()) <= LOAD) {
            bytes = bytes.saturating_add(mail.weight());
            load.push(mail);
        }
        Some(load)
    })
}

/// Carries one outbox's mail to its peer.
struct Courier<T: Transport> {
    sender: Sender,
    to: NodeId,
    transport: T,
    directory: Directory,
    machine: ShardMachine,
    deadline: Duration,
    outbox: Arc<Outbox>,
    /// The connection to the peer, and where it reaches it.
    connected: Option<(Peer, T::Connection)>,
}

impl<T: Transport> Courier<T> {
    async fn run(mut self) {
        while let Some(taken) = self.outbox.take().await {
            // A peer nobody named yet gets nothing; its leader sends again.
            let Some(peer) = self.directory.reach(self.to, &self.machine) else {
                continue;
            };
            let connection = match &mut self.connected {
                Some((reached, connection)) if *reached == peer => connection,
                connected => {
                    let connection = self.transport.connect(self.to, &peer);
                    &mut connected.insert((peer, connection)).1
                }
            };
            for mails in loads(taken) {
                let request = Request::Mail {
                    from: self.sender.id,
                    peer: self.sender.card.clone(),
                    mails,
                };
                let message = Message::new(self.sender.shard, request);
                // Mail lost on the way is as if the network lost it.
                connection.post(message, self.deadline).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
