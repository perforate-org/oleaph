//! A replica's inlet: one thread that takes in what the replica's
//! committee sends it.
//!
//! The streams of every member hand their messages to the inlet's queue
//! and go on reading; the thread takes in all that waits there at once,
//! under one hold of the replica's state. A blocking task per message
//! instead woke a thread, and handed the replica's lock from one to the
//! next, for each of them.

use std::io;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use oleaph_bft::dag::Message;
use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;
use tokio::sync::mpsc;

use super::BftReplica;
use super::share::Room;

/// How many messages wait for the replica before a stream waits too.
const QUEUE: usize = 4096;

/// How many messages the replica takes in under one hold of its state:
/// enough to gather a burst, few enough that a caller waiting for the
/// state is not kept long.
const GATHER: usize = 64;

/// A message for the replica, as the transport authenticated its sender.
type Mail = (NodeId, Message);

/// A message on its way to the replica, with the room it takes in its
/// sender's share until the replica takes it in.
type Waiting = (Mail, Room);

/// The thread that takes in what a replica's committee sends it, and the
/// queue that leads to it. Dropping it closes the queue, and waits for
/// the thread to take in what is left.
#[derive(Debug)]
pub(super) struct Inlet {
    queue: Option<mpsc::Sender<Waiting>>,
    thread: Option<JoinHandle<()>>,
}

impl Inlet {
    /// Starts the inlet of `replica`, the replica of `shard`.
    ///
    /// # Errors
    ///
    /// When the thread does not start.
    pub(super) fn open(shard: ShardId, replica: Arc<BftReplica>) -> io::Result<Self> {
        Self::taking(shard, move |gathered| replica.receive_all(gathered))
    }

    /// Starts an inlet that hands what it gathers to `take`.
    fn taking(shard: ShardId, take: impl FnMut(Vec<Mail>) + Send + 'static) -> io::Result<Self> {
        let (queue, waiting) = mpsc::channel(QUEUE);
        let thread = thread::Builder::new()
            .name(format!("bft-{}", shard.get()))
            .spawn(move || take_in(take, waiting))?;
        Ok(Self {
            queue: Some(queue),
            thread: Some(thread),
        })
    }

    /// Queues `message` from `sender` for the replica, waiting while the
    /// queue is full: a stream that sends faster than the replica takes
    /// in slows to its pace. The message holds `room` until the replica
    /// took it in.
    pub(super) async fn send(&self, sender: NodeId, message: Message, room: Room) {
        if let Some(queue) = &self.queue {
            // A replica that panicked takes nothing more in.
            let _queued = queue.send(((sender, message), room)).await;
        }
    }
}

impl Drop for Inlet {
    fn drop(&mut self) {
        drop(self.queue.take());
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            // A thread that panicked has nothing left to take in.
            let _joined = thread.join();
        }
    }
}

/// Hands `take` what `waiting` brings until the queue closes: what came
/// while it was busy all at once.
fn take_in(mut take: impl FnMut(Vec<Mail>), mut waiting: mpsc::Receiver<Waiting>) {
    loop {
        let mut gathered = Vec::with_capacity(GATHER);
        if waiting.blocking_recv_many(&mut gathered, GATHER) == 0 {
            return;
        }
        let (mail, rooms): (Vec<Mail>, Vec<Room>) = gathered.into_iter().unzip();
        take(mail);
        drop(rooms);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as std_mpsc;

    use oleaph_bft::Epoch;

    use super::super::share::Share;
    use super::*;

    #[tokio::test]
    async fn an_inlet_takes_in_all_it_was_sent_before_it_closes() {
        let (taken, took) = std_mpsc::channel();
        let inlet = Inlet::taking(ShardId::new(1), move |gathered: Vec<Mail>| {
            assert!(!gathered.is_empty(), "nothing gathered");
            assert!(gathered.len() <= GATHER, "more than it gathers at once");
            taken.send(gathered).unwrap();
        })
        .unwrap();
        let sent: Vec<Mail> = (0..200)
            .map(|node| (NodeId::new(node), Message::Sits(Epoch::FIRST)))
            .collect();
        let share = Share::default();
        for (sender, message) in sent.clone() {
            inlet
                .send(sender, message, share.room(1).await.unwrap())
                .await;
        }
        // Closing waits for the thread to take in the rest.
        drop(inlet);
        assert_eq!(
            took.try_iter().flatten().collect::<Vec<_>>(),
            sent,
            "in order"
        );
        assert!(
            share.room_now(Share::BYTES).is_some(),
            "all room given back"
        );
    }
}
