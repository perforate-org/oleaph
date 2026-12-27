//! One outcome from the replica to whoever waits for it: a thread that
//! blocks, or a task that awaits.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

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
