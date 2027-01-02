//! One outcome from the replica to whoever waits for it: a thread that
//! blocks, or a task that awaits.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::ops::Bound;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crate::core::{ChangeError, FoundError, NotLeader, Witnesses, Write};
use crate::journal::JournalError;
use crate::position::{Index, Position, Term};

/// Why a replica stopped.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Stopped {
    /// Its journal failed: it cannot promise anything it has not synced.
    #[error("the journal failed: {0}")]
    Journal(#[from] JournalError),
    /// The disk's thread ended before the replica did.
    #[error("the disk's thread ended")]
    DiskLost,
    /// A thread panicked, maybe while it held the core.
    #[error("a thread of the replica panicked")]
    Panicked,
    /// The machine failed to apply an entry, or to take, stage or restore
    /// an image.
    #[error("the machine failed: {0}")]
    Machine(#[source] io::Error),
    /// Its state is not what a majority of the voters made of the same log:
    /// its release does something otherwise than theirs, or its machine or
    /// disk fails.
    #[error("its state at {0} is not that of a majority of the voters, though their log is one")]
    Astray(Index),
    /// The machine holds less than the journal's snapshot, which dropped
    /// the entries between.
    #[error("the machine holds the log up to {machine}, short of the snapshot at {snapshot}")]
    Behind {
        /// Where the machine's state ends.
        machine: Index,
        /// Where the journal's snapshot ends.
        snapshot: Index,
    },
    /// The members left it out, as their leader said, and it dropped its
    /// log: its journal holds only what it must not forget. The driver of
    /// its machine removes the machine's state, and opens the replica
    /// again once mail comes for it.
    #[error("the members left the replica out")]
    Dropped,
}

/// What became of a proposed command or change of members, where a
/// command's machine gives `O` for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome<O = ()> {
    /// The command committed at this index, and the machine applied it,
    /// which gave this.
    Applied(Index, O),
    /// The founding entry or the change committed at this index.
    Committed(Index),
    /// Another leader's entry committed where it was: it will never
    /// commit.
    Lost,
    /// This replica does not lead its term.
    Refused(NotLeader),
    /// The leader made no change of members.
    Declined(ChangeError),
    /// This replica founded no shard.
    NotFounded(FoundError),
    /// This replica stopped leading before it learned what became of it,
    /// and may never learn it: it was left out of the members, or knew of
    /// no leader for long. It may commit or not.
    Unknown,
    /// The leader appended the command at this place in its log, in its
    /// term, in memory: see [`Handle::append`](super::Handle::append).
    Appended(Position),
    /// The leader's disk holds the write on the fast path at this place in
    /// its log, in its term, and the write is done once enough of these
    /// recorded it: see [`Handle::accept`](super::Handle::accept).
    Held(Position, Witnesses),
    /// A read may go to the machine: when it was asked, this replica led
    /// and no other leader could have committed anything, and its machine
    /// has applied the log up to this index, which holds every write
    /// committed before.
    Readable(Index),
}

/// A pair of ends: the replica answers through the first, the caller
/// waits on the second, as `lookout` says.
pub(super) fn channel<T>(lookout: &Lookout) -> (Answer<T>, Ticket<T>) {
    let slot = Arc::new(Slot {
        state: Mutex::new(State::Waiting(Waiter::Nobody)),
        filled: Condvar::new(),
    });
    (
        Answer(Some(Arc::clone(&slot))),
        Ticket(slot, lookout.watch()),
    )
}

/// How a task that awaits a replica's answer waits for it while no other
/// task awaits one of the same replica.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Waiting {
    /// It sleeps until the answer wakes it. For a machine whose cores
    /// other work shares.
    #[default]
    Asleep,
    /// It stays awake for up to this long first, polled again and again
    /// on its runtime's thread, which then never sleeps. For a machine
    /// whose cores the node has to itself: a lone client's write saves
    /// the thread's wake-up, about 15 µs, for a core kept busy meanwhile.
    Awake(Duration),
}

/// A replica's tickets' common [`Waiting`], and how many tasks await.
#[derive(Debug, Clone)]
pub(super) struct Lookout(Option<Watching>);

/// What a lookout for [`Waiting::Awake`] shares with its tickets.
#[derive(Debug, Clone)]
struct Watching {
    awake: Duration,
    /// The tickets not dropped yet.
    tickets: Arc<AtomicUsize>,
}

impl Lookout {
    pub(super) fn new(waiting: Waiting) -> Self {
        Self(match waiting {
            Waiting::Asleep => None,
            Waiting::Awake(awake) => Some(Watching {
                awake,
                tickets: Arc::new(AtomicUsize::new(0)),
            }),
        })
    }

    fn watch(&self) -> Option<Watch> {
        self.0.as_ref().map(|watching| {
            let _before = watching.tickets.fetch_add(1, Ordering::Relaxed);
            Watch {
                watching: watching.clone(),
                since: None,
            }
        })
    }
}

/// A ticket's part of a lookout for [`Waiting::Awake`]; it counts among
/// the tickets until dropped.
struct Watch {
    watching: Watching,
    /// When a task first found the ticket unanswered.
    since: Option<Instant>,
}

impl Watch {
    /// Whether the task that found the ticket unanswered `now` stays
    /// awake: it does, for a while, if no other ticket is out.
    fn awake(&mut self, now: Instant) -> bool {
        let since = *self.since.get_or_insert(now);
        now.saturating_duration_since(since) < self.watching.awake
            && self.watching.tickets.load(Ordering::Relaxed) == 1
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _before = self.watching.tickets.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Slot<T> {
    state: Mutex<State<T>>,
    filled: Condvar,
}

enum State<T> {
    /// Nothing yet, and who to wake once there is.
    Waiting(Waiter),
    /// The answer, not taken yet.
    Answered(T),
    /// The answer was taken, or the replica dropped its end unanswered.
    Over,
}

/// Who waits for the answer.
enum Waiter {
    /// No one yet.
    Nobody,
    /// A thread blocked on the slot's condition variable.
    Thread,
    /// A task, woken through its waker. Notifying the condition variable
    /// would cost a system call for no one.
    Task(Waker),
}

/// What a look at the slot finds.
enum Took<T> {
    Answer(T),
    /// No answer will come.
    Never,
    Pending,
}

impl<T> Took<T> {
    /// The answer, or `None` when none will come; `Err` while it waits.
    fn over(self) -> Result<Option<T>, ()> {
        match self {
            Self::Answer(value) => Ok(Some(value)),
            Self::Never => Ok(None),
            Self::Pending => Err(()),
        }
    }
}

/// The replica's end. Dropping it unanswered tells the caller that the
/// replica stopped.
pub(super) struct Answer<T>(Option<Arc<Slot<T>>>);

impl<T> Answer<T> {
    /// Gives the caller `value`.
    pub(super) fn send(mut self, value: T) {
        if let Some(slot) = self.0.take() {
            slot.end(State::Answered(value));
        }
    }
}

impl<T> Drop for Answer<T> {
    fn drop(&mut self) {
        if let Some(slot) = self.0.take() {
            slot.end(State::Over);
        }
    }
}

impl<T> Slot<T> {
    fn end(&self, end: State<T>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let State::Waiting(waiter) = std::mem::replace(&mut *state, end) {
            drop(state);
            match waiter {
                Waiter::Nobody => {}
                Waiter::Thread => self.filled.notify_all(),
                Waiter::Task(waker) => waker.wake(),
            }
        }
    }

    /// The answer if there is one, or whether there will be one.
    fn take(state: &mut State<T>) -> Took<T> {
        match std::mem::replace(state, State::Over) {
            State::Answered(value) => Took::Answer(value),
            State::Over => Took::Never,
            waiting @ State::Waiting(_) => {
                *state = waiting;
                Took::Pending
            }
        }
    }
}

/// A command's place in line for its outcome. A thread waits for it
/// with [`Ticket::wait`]; a task awaits it, which gives `None` when the
/// replica stopped first.
#[must_use = "a ticket is the only way to learn the outcome"]
pub struct Ticket<T>(Arc<Slot<T>>, Option<Watch>);

impl<T> std::fmt::Debug for Ticket<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ticket")
    }
}

impl<T> Ticket<T> {
    /// The answer if it came, without waiting; `None` otherwise, and from
    /// then on.
    #[cfg(test)]
    pub(super) fn try_take(&self) -> Option<T> {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        Slot::take(&mut state).over().ok().flatten()
    }

    /// Waits for the outcome. `None` when the replica stopped first.
    #[must_use]
    pub fn wait(self) -> Option<T> {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Ok(answer) = Slot::take(&mut state).over() {
                return answer;
            }
            *state = State::Waiting(Waiter::Thread);
            state = self
                .0
                .filled
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Waits for the outcome for at most `patience`. `None` when the
    /// replica stopped first or nothing came in time.
    #[must_use]
    pub fn wait_for(self, patience: Duration) -> Option<T> {
        let deadline = Instant::now().checked_add(patience);
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Ok(answer) = Slot::take(&mut state).over() {
                return answer;
            }
            *state = State::Waiting(Waiter::Thread);
            let left = deadline.map_or(patience, |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            if left.is_zero() {
                return None;
            }
            state = self
                .0
                .filled
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl<T> Future for Ticket<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(answer) = Slot::take(&mut state).over() {
            return Poll::Ready(answer);
        }
        *state = State::Waiting(Waiter::Task(cx.waker().clone()));
        drop(state);
        if let Some(watch) = &mut self.get_mut().1
            && watch.awake(Instant::now())
        {
            // Polled again at once, in place of sleeping.
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    }
}

/// The way an outcome goes back to whoever waits for it.
pub(super) type Reply<O> = Answer<Outcome<O>>;

/// How long a proposer waits for its answer.
pub(super) enum Awaits<O> {
    /// Until the machine applied its command.
    Applied(Reply<O>),
    /// Until the machine applied its command, which is a fence.
    Fence(Reply<O>),
    /// Until the leader appended it, if the machine as it applied the
    /// log up to this index tells what becomes of it.
    Appended(Reply<O>, Index),
    /// As [`Awaits::Appended`], until the leader's disk holds it too.
    Held(Reply<O>, Index),
}

impl<O> Awaits<O> {
    /// Its answer, however long it waits.
    pub(super) fn answer(self) -> Reply<O> {
        match self {
            Self::Applied(answer)
            | Self::Fence(answer)
            | Self::Appended(answer, _)
            | Self::Held(answer, _) => answer,
        }
    }
}

/// Tells the proposals of `proposals` that `write` takes out of the log
/// that they are lost.
pub(super) fn lose<O>(proposals: &mut BTreeMap<Index, (Term, Reply<O>)>, write: &Write) {
    let lost: Vec<Index> = proposals
        .range((Bound::Excluded(write.keep()), Bound::Unbounded))
        .filter(|&(&at, &(term, _))| write.term_at(at) != Some(term))
        .map(|(&at, _)| at)
        .collect();
    for at in lost {
        if let Some((_, answer)) = proposals.remove(&at) {
            answer.send(Outcome::Lost);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future as _;
    use std::pin::pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    use super::{Lookout, Ticket, Waiting, channel};

    fn asleep() -> Lookout {
        Lookout::new(Waiting::Asleep)
    }

    /// Counts its wake-ups.
    #[derive(Default)]
    struct Alarm(AtomicUsize);

    impl Wake for Alarm {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            let _before = self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// How often polling `ticket`, unanswered, once woke its task.
    fn wakes(ticket: Ticket<u8>) -> usize {
        let alarm = Arc::new(Alarm::default());
        let waker = Waker::from(Arc::clone(&alarm));
        let mut cx = Context::from_waker(&waker);
        let mut ticket = pin!(ticket);
        assert_eq!(ticket.as_mut().poll(&mut cx), Poll::Pending);
        alarm.0.load(Ordering::Relaxed)
    }

    #[test]
    fn a_ticket_whose_answer_is_dropped_ends_at_once() {
        let (answer, ticket) = channel::<u8>(&asleep());
        drop(answer);
        let mut ticket = pin!(ticket);
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(ticket.as_mut().poll(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn a_ticket_names_itself() {
        let (_answer, ticket) = channel::<u8>(&asleep());
        assert_eq!(format!("{ticket:?}"), "Ticket");
    }

    #[test]
    fn a_task_asleep_waits_for_the_answer_to_wake_it() {
        let (_answer, ticket) = channel::<u8>(&asleep());
        assert_eq!(wakes(ticket), 0);
    }

    #[test]
    fn a_lone_task_awake_wakes_itself_while_it_may() {
        let lookout = Lookout::new(Waiting::Awake(Duration::from_secs(60)));
        let (_answer, awake) = channel::<u8>(&lookout);
        assert_eq!(wakes(awake), 1);
        let over = Lookout::new(Waiting::Awake(Duration::ZERO));
        let (_unanswered, tired) = channel::<u8>(&over);
        assert_eq!(wakes(tired), 0);
    }

    #[test]
    fn a_thread_waits_for_the_answer_or_the_end() {
        let (answer, ticket) = channel(&asleep());
        let waiting = std::thread::spawn(move || ticket.wait());
        answer.send(7_u8);
        assert_eq!(waiting.join().unwrap(), Some(7));
        let (unanswered, over) = channel::<u8>(&asleep());
        drop(unanswered);
        assert_eq!(over.wait(), None, "it never comes");
    }

    #[test]
    fn a_task_awake_sleeps_while_another_awaits() {
        let lookout = Lookout::new(Waiting::Awake(Duration::from_secs(60)));
        let (_first, other) = channel::<u8>(&lookout);
        let (_second, crowded) = channel::<u8>(&lookout);
        assert_eq!(wakes(crowded), 0);
        drop(other);
        let (_third, alone) = channel::<u8>(&lookout);
        assert_eq!(wakes(alone), 1);
    }
}
