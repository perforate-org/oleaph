//! A replica's inlet: two threads that take in what the replica's
//! committee sends it.
//!
//! The streams of every member hand their messages to the inlet's queue
//! and go on reading. One thread checks the signatures of what waits there;
//! the other has the replica take in all that was checked, at once, under
//! one hold of the replica's state. So the next messages are checked while
//! the replica writes down the last. The order they came in is kept. When
//! nothing else waits, the first has the replica take in what it checked by
//! itself: with little to do, a message wakes one thread.
//!
//! A blocking task per message instead woke a thread, and handed the
//! replica's lock from one to the next, for each of them; and one thread
//! for both kept a busy member behind its committee while its other cores
//! were idle.

use std::io;
use std::iter;
use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SendError, SyncSender, sync_channel};
use std::thread::{self, JoinHandle};

use oleaph_bft::dag::Message;
use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;
use tokio::sync::mpsc;

use super::BftReplica;
use super::backlog::{Backlog, Stay};
use super::share::Room;

/// How many messages wait for the replica before a stream waits too.
const QUEUE: usize = 4096;

/// How many messages are checked together: enough to share a burst out
/// over the cores, few enough that the first does not wait long for the
/// last.
const GATHER: usize = 8;

/// How many times [`GATHER`] messages the replica takes in under one hold of
/// its state, and may wait for it, checked: enough to gather a burst, few
/// enough that a caller waiting for the state is not kept long.
const AHEAD: usize = 8;

/// A message for the replica, as the transport authenticated its sender.
type Mail = (NodeId, Message);

/// A message on its way to the replica, with its stay in the backlog.
type Waiting = (Mail, Stay);

/// Messages that were checked together, as `T`, with their stays.
type Checked<T> = (T, Vec<Stay>);

/// How many [`Checked`] were passed on that the replica is yet to take in.
type Behind = Arc<AtomicUsize>;

/// The threads that take in what a replica's committee sends it, and the
/// queue that leads to them. Dropping it closes the queue, and waits for
/// the threads to take in what is left.
#[derive(Debug)]
pub(super) struct Inlet {
    queue: Option<mpsc::Sender<Waiting>>,
    backlog: Arc<Backlog>,
    threads: Vec<JoinHandle<()>>,
}

impl Inlet {
    /// Starts the inlet of `replica`, the replica of `shard`.
    ///
    /// # Errors
    ///
    /// When a thread does not start.
    pub(super) fn open(shard: ShardId, replica: Arc<BftReplica>) -> io::Result<Self> {
        let checks = Arc::clone(&replica);
        let hears = Arc::clone(&replica);
        let expects = Arc::clone(&replica);
        let backlog = Backlog::open(
            move || expects.expects(),
            move |standing| hears.hears(standing),
        );
        Self::taking(
            (shard, Arc::new(backlog)),
            move |gathered| checks.foresee(gathered),
            move |foreseen| replica.receive_all(foreseen),
        )
    }

    /// Starts an inlet that has `check` check what it gathers, and hands
    /// that on to `take`. What waits meanwhile is in `backlog`.
    fn taking<T: Send + 'static>(
        (shard, backlog): (ShardId, Arc<Backlog>),
        check: impl FnMut(Vec<Mail>) -> T + Send + 'static,
        take: impl Fn(Vec<T>) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (queue, waiting) = mpsc::channel(QUEUE);
        let (passes, checked) = sync_channel(AHEAD);
        let named = |name: &str| thread::Builder::new().name(format!("{name}-{}", shard.get()));
        let take = Arc::new(take);
        let behind = Behind::default();
        let way = Way {
            take: Arc::clone(&take),
            passes,
            behind: Arc::clone(&behind),
            backlog: Arc::clone(&backlog),
        };
        // Were the second not to start, the first would end with its queue.
        let leaves = Arc::clone(&backlog);
        let takes = named("bft").spawn(move || take_in(&*take, &checked, (&behind, &leaves)))?;
        let checks = named("bft-eye").spawn(move || look_over(check, waiting, &way))?;
        Ok(Self {
            queue: Some(queue),
            backlog,
            threads: vec![checks, takes],
        })
    }

    /// Queues `message` from `sender` for the replica, waiting while the
    /// queue is full: a stream that sends faster than the replica takes
    /// in slows to its pace. The message holds `room` until the replica
    /// took it in.
    pub(super) async fn send(&self, sender: NodeId, message: Message, room: Room) {
        if let Some(queue) = &self.queue {
            // One that has to wait for room did not come yet: the stream may
            // end before it does. A replica that panicked takes nothing more
            // in.
            if let Ok(place) = queue.reserve().await {
                place.send(((sender, message), self.backlog.enter(room)));
            }
        }
    }
}

impl Drop for Inlet {
    fn drop(&mut self) {
        drop(self.queue.take());
        let threads = mem::take(&mut self.threads);
        // Neither thread waits for itself, nor for the other, which may wait
        // for it.
        let here = thread::current().id();
        if threads.iter().all(|thread| thread.thread().id() != here) {
            for thread in threads {
                // A thread that panicked has nothing left to take in.
                let _joined = thread.join();
            }
        }
    }
}

/// The way of what was checked to the replica.
struct Way<T, F> {
    take: Arc<F>,
    passes: SyncSender<Checked<T>>,
    behind: Behind,
    backlog: Arc<Backlog>,
}

impl<T, F: Fn(Vec<T>)> Way<T, F> {
    /// Has the replica take in `checked` before it returns, if it took in
    /// all that was passed on.
    fn walk(&self, (one, stays): Checked<T>) -> Result<(), SendError<Checked<T>>> {
        if self.behind.load(Ordering::Acquire) > 0 {
            return self.pass((one, stays));
        }
        (self.take)(vec![one]);
        self.backlog.leave(stays);
        Ok(())
    }

    /// Passes `checked` on to the other thread, once it has room.
    fn pass(&self, checked: Checked<T>) -> Result<(), SendError<Checked<T>>> {
        let _before = self.behind.fetch_add(1, Ordering::AcqRel);
        self.passes.send(checked)
    }
}

/// Has `check` check what `waiting` brings until the queue closes, and
/// sends it on its `way` in that order.
fn look_over<T>(
    mut check: impl FnMut(Vec<Mail>) -> T,
    mut waiting: mpsc::Receiver<Waiting>,
    way: &Way<T, impl Fn(Vec<T>)>,
) {
    loop {
        oleaph_idle::tidy();
        let mut gathered = Vec::with_capacity(GATHER);
        if waiting.blocking_recv_many(&mut gathered, GATHER) == 0 {
            return;
        }
        let (mail, stays): (Vec<Mail>, Vec<Stay>) = gathered.into_iter().unzip();
        let checked = (check(mail), stays);
        let gone = if waiting.is_empty() {
            way.walk(checked)
        } else {
            way.pass(checked)
        };
        if gone.is_err() {
            // The replica panicked, and takes nothing more in.
            return;
        }
    }
}

/// Hands `take` what was `checked` until no more comes, what came while it was
/// busy all at once, and counts it off what the replica is `behind` and off the
/// `backlog`.
fn take_in<T>(
    take: impl Fn(Vec<T>),
    checked: &Receiver<Checked<T>>,
    (behind, backlog): (&Behind, &Backlog),
) {
    while let Ok(first) = oleaph_idle::next(checked) {
        let more = checked.try_iter();
        let (all, stays): (Vec<T>, Vec<Vec<Stay>>) =
            iter::once(first).chain(more).take(AHEAD).unzip();
        take(all);
        let count = stays.len();
        // Before the other thread may find the replica took in all.
        backlog.leave(stays.into_iter().flatten());
        let _before = behind.fetch_sub(count, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as std_mpsc;
    use std::thread::ThreadId;
    use std::time::Duration;

    use oleaph_bft::Epoch;
    use oleaph_bft::dag::Standing;
    use parking_lot::Mutex;

    use super::super::share::Share;
    use super::*;

    /// A shard, and that nothing waits for its replica yet.
    fn alone() -> (ShardId, Arc<Backlog>) {
        (ShardId::new(1), Arc::new(Backlog::open(|| (), drop)))
    }

    /// Sends `mail` to `inlet`, with room of `share`.
    async fn post(inlet: &Inlet, share: &Share, (sender, message): Mail) {
        inlet
            .send(sender, message, share.room(1).await.unwrap())
            .await;
    }

    #[tokio::test]
    async fn an_inlet_takes_in_all_it_was_sent_before_it_closes() {
        let (taken, took) = std_mpsc::channel();
        let check = |gathered: Vec<Mail>| {
            assert!(!gathered.is_empty(), "nothing gathered");
            assert!(gathered.len() <= GATHER, "more than it checks at once");
            gathered
        };
        let inlet = Inlet::taking(alone(), check, move |checked: Vec<Vec<Mail>>| {
            assert!(!checked.is_empty(), "nothing checked");
            assert!(checked.len() <= AHEAD, "more than it takes at once");
            taken.send(checked.concat()).unwrap();
        })
        .unwrap();
        let sent: Vec<Mail> = (0..200)
            .map(|node| (NodeId::new(node), Message::Sits(Epoch::FIRST)))
            .collect();
        let share = Share::default();
        for mail in sent.clone() {
            post(&inlet, &share, mail).await;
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

    #[tokio::test]
    async fn an_inlet_checks_the_next_while_the_replica_takes_in_the_last() {
        let (saw, seen) = std_mpsc::channel();
        let (go, goes) = std_mpsc::channel::<()>();
        let goes = Mutex::new(goes);
        let (taken, took) = std_mpsc::channel();
        // Checking the first waits until the second came too: it is passed on.
        let (all, come) = std_mpsc::channel::<()>();
        let check = move |gathered: Vec<Mail>| {
            saw.send(gathered.len()).unwrap();
            let _came = come.recv();
            gathered
        };
        // It takes in none until told to go on.
        let inlet = Inlet::taking(alone(), check, move |checked: Vec<Vec<Mail>>| {
            let _told = goes.lock().recv();
            taken.send(checked.concat()).unwrap();
        })
        .unwrap();
        let wait = Duration::from_secs(10);
        let share = Share::default();
        let mail = |node| (NodeId::new(node), Message::Sits(Epoch::FIRST));
        post(&inlet, &share, mail(1)).await;
        assert_eq!(seen.recv_timeout(wait), Ok(1), "the first");
        post(&inlet, &share, mail(2)).await;
        all.send(()).unwrap();
        assert_eq!(seen.recv_timeout(wait), Ok(1), "while the first waits");
        // The last waits behind it: none overtakes.
        drop((all, go));
        drop(inlet);
        let order: Vec<Mail> = took.try_iter().flatten().collect();
        assert_eq!(order, vec![mail(1), mail(2)]);
    }

    #[test]
    fn what_was_checked_waits_behind_what_was_passed_on() {
        let (passes, waiting) = sync_channel(AHEAD);
        let (taken, took) = std_mpsc::channel();
        let (_, backlog) = alone();
        let way = Way {
            take: Arc::new(move |checked: Vec<u8>| taken.send(checked).unwrap()),
            passes,
            behind: Behind::default(),
            backlog,
        };
        way.walk((1, Vec::new())).unwrap();
        assert_eq!(took.try_recv(), Ok(vec![1]), "nothing is before it");
        way.pass((2, Vec::new())).unwrap();
        way.walk((3, Vec::new())).unwrap();
        assert!(took.try_recv().is_err(), "it overtook the one before");
        let order: Vec<u8> = waiting.try_iter().map(|(one, _)| one).collect();
        assert_eq!(order, vec![2, 3]);
    }

    #[tokio::test]
    async fn a_lone_message_wakes_no_other_thread() {
        let (taken, took) = std_mpsc::channel();
        let (tell, told) = std_mpsc::channel();
        let backlog = Backlog::open(|| (), move |standing| tell.send(standing).unwrap());
        let inlet = Inlet::taking(
            (ShardId::new(1), Arc::new(backlog)),
            |_: Vec<Mail>| thread::current().id(),
            move |checked: Vec<ThreadId>| {
                taken.send((checked, thread::current().id())).unwrap();
            },
        )
        .unwrap();
        let share = Share::default();
        for node in 0..3 {
            let mail = (NodeId::new(node), Message::Sits(Epoch::FIRST));
            post(&inlet, &share, mail).await;
            let (checked, taking) = took.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(checked, vec![taking]);
            let standing = told.recv_timeout(Duration::from_secs(10));
            assert_eq!(standing, Ok(Standing::Abreast), "nothing else waits");
        }
    }
}
