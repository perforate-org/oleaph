//! One outcome from the replica to whoever waits for it: a thread that
//! blocks, or a task that awaits.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

/// A pair of ends: the replica answers through the first, the caller
/// waits on the second.
pub(super) fn channel<T>() -> (Answer<T>, Ticket<T>) {
    let slot = Arc::new(Slot {
        state: Mutex::new(State::Waiting(Waiter::Nobody)),
        filled: Condvar::new(),
    });
    (Answer(Some(Arc::clone(&slot))), Ticket(slot))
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
pub struct Ticket<T>(Arc<Slot<T>>);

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
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future as _;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::channel;

    #[test]
    fn a_ticket_whose_answer_is_dropped_ends_at_once() {
        let (answer, ticket) = channel::<u8>();
        drop(answer);
        let mut ticket = pin!(ticket);
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(ticket.as_mut().poll(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn a_ticket_names_itself() {
        let (_answer, ticket) = channel::<u8>();
        assert_eq!(format!("{ticket:?}"), "Ticket");
    }
}
