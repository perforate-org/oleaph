//! How an `oleaph-cft` replica's mail reaches the other replicas of its
//! shard: through a [`Transport`], from tasks of the async runtime.
//!
//! A replica hands mail to its [`Post`] while it holds its core, so the
//! post only queues it. Each peer has an outbox and a courier, a task that
//! takes everything queued for the peer and sends it as one
//! [`Request::Mail`], then waits for the answer before it sends again.
//! Mail to one peer thus goes out in order, and a burst goes out as one
//! message. Raft takes mail that is lost or late in its stride, so an
//! outbox that grows past [`QUEUED`] drops its oldest mail, and a courier
//! drops what it could not deliver.

use std::collections::{BTreeMap, VecDeque};
use std::future::poll_fn;
use std::marker::PhantomData;
use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::Duration;

use oleaph_cft::{Link, Mail};
use oleaph_shard::ShardId;
use openraft_rt::AsyncRuntime;
use parking_lot::Mutex;

use crate::config::Config;
use crate::network::rpc::{Message, Request};
use crate::network::{Connection as _, Transport};
use crate::types::{NodeId, Peer};

use super::machine::ShardMachine;

/// The most mail an outbox holds: past it, the oldest goes.
const QUEUED: usize = 4096;

/// Where the members of a node's shards are reached, as far as it knows
/// from the mail they send and the peers their shards' logs name. Clones
/// share it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Directory(Arc<Mutex<BTreeMap<NodeId, Peer>>>);

impl Directory {
    /// Takes note that `id` is reached at `peer`.
    pub(crate) fn learn(&self, id: NodeId, peer: &Peer) {
        let mut known = self.0.lock();
        if known.get(&id) != Some(peer) {
            let _former = known.insert(id, peer.clone());
        }
    }

    /// Where `id` is reached, if it knows.
    pub(crate) fn find(&self, id: NodeId) -> Option<Peer> {
        self.0.lock().get(&id).cloned()
    }

    /// Where `id` is reached: as it knows, or else as `machine`'s shard
    /// names it, which it then takes note of.
    fn reach(&self, id: NodeId, machine: &ShardMachine) -> Option<Peer> {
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
    peer: Peer,
}

impl Sender {
    pub(crate) const fn new(shard: ShardId, id: NodeId, peer: Peer) -> Self {
        Self { shard, id, peer }
    }
}

/// A replica's [`Link`]: an outbox and a courier for each peer it sent
/// to. Dropping it, as its node does when it stops, closes the outboxes,
/// and each courier ends once it delivered what it had taken.
#[derive(Debug)]
pub(crate) struct Post<C, T> {
    sender: Sender,
    transport: T,
    directory: Directory,
    machine: ShardMachine,
    deadline: Duration,
    outboxes: BTreeMap<NodeId, Arc<Outbox>>,
    config: PhantomData<fn() -> C>,
}

impl<C: Config, T: Transport> Post<C, T> {
    /// The post of `sender`, which finds its peers in `directory` or as
    /// its shard's `machine` names them, and reaches them through
    /// `transport`, waiting at most `deadline` for each to answer.
    pub(crate) fn new(
        sender: Sender,
        (transport, directory): (T, Directory),
        machine: ShardMachine,
        deadline: Duration,
    ) -> Self {
        Self {
            sender,
            transport,
            directory,
            machine,
            deadline,
            outboxes: BTreeMap::new(),
            config: PhantomData,
        }
    }

    /// The outbox for `to`, and its courier, started on first use.
    fn outbox(&mut self, to: NodeId) -> &Outbox {
        self.outboxes.entry(to).or_insert_with(|| {
            let outbox = Arc::new(Outbox::default());
            let courier = Courier::<C, T> {
                sender: self.sender.clone(),
                to,
                transport: self.transport.clone(),
                directory: self.directory.clone(),
                machine: self.machine.clone(),
                deadline: self.deadline,
                outbox: Arc::clone(&outbox),
                connected: None,
                config: PhantomData,
            };
            drop(<C::Runtime as AsyncRuntime>::spawn(courier.run()));
            outbox
        })
    }
}

impl<C: Config, T: Transport> Link for Post<C, T> {
    fn send(&mut self, to: NodeId, mail: &Mail) {
        self.outbox(to).push(mail.clone());
    }

    fn flush(&mut self) {}
}

impl<C, T> Drop for Post<C, T> {
    fn drop(&mut self) {
        for outbox in self.outboxes.values() {
            outbox.close();
        }
    }
}

/// Mail waiting for one peer.
#[derive(Debug, Default)]
struct Outbox(Mutex<Queue>);

#[derive(Debug, Default)]
struct Queue {
    mail: VecDeque<Mail>,
    /// The courier, while it waits for mail.
    courier: Option<Waker>,
    open: Open,
}

/// Whether an outbox takes mail.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Open {
    #[default]
    Open,
    Closed,
}

impl Outbox {
    fn push(&self, mail: Mail) {
        let mut queue = self.0.lock();
        if queue.mail.len() >= QUEUED {
            drop(queue.mail.pop_front());
        }
        queue.mail.push_back(mail);
        if let Some(courier) = queue.courier.take() {
            courier.wake();
        }
    }

    fn close(&self) {
        let mut queue = self.0.lock();
        queue.open = Open::Closed;
        if let Some(courier) = queue.courier.take() {
            courier.wake();
        }
    }

    /// Everything queued, once there is any, or `None` once the outbox
    /// is closed.
    async fn take(&self) -> Option<Vec<Mail>> {
        poll_fn(|cx| {
            let mut queue = self.0.lock();
            if queue.open == Open::Closed {
                return Poll::Ready(None);
            }
            if queue.mail.is_empty() {
                queue.courier = Some(cx.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready(Some(queue.mail.drain(..).collect()))
        })
        .await
    }
}

/// Carries one outbox's mail to its peer.
struct Courier<C, T: Transport>
where
    C: Config,
{
    sender: Sender,
    to: NodeId,
    transport: T,
    directory: Directory,
    machine: ShardMachine,
    deadline: Duration,
    outbox: Arc<Outbox>,
    /// The connection to the peer, and where it reaches it.
    connected: Option<(Peer, T::Connection)>,
    /// The runtime the courier runs on.
    config: PhantomData<fn() -> C>,
}

impl<C: Config, T: Transport> Courier<C, T> {
    async fn run(mut self) {
        while let Some(mails) = self.outbox.take().await {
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
            let request = Request::Mail {
                from: self.sender.id,
                peer: self.sender.peer.clone(),
                mails,
            };
            let message = Message::new(self.sender.shard, request);
            // Mail lost on the way is as if the network lost it.
            let _answer = connection.call(message, self.deadline).await;
        }
    }
}

#[cfg(test)]
mod tests;
