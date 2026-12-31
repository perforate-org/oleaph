//! Work that takes long, such as running a call of an app that reads much,
//! off the threads a node answers on.
//!
//! A node answers on as many threads as it has processors, its consensus
//! among what they carry. A call may run for a second, so a few at once would
//! hold up everything else: [`aside`] does such work on threads of its own.

use std::panic::resume_unwind;
use std::sync::LazyLock;
use std::thread::available_parallelism;

use oleaph_turns::{Gate, Room, Whose};
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;

/// How many pieces of such work a process does at once, for each processor:
/// so many that a short one does not wait for long ones to end, and that even
/// those of one asker leave no processor idle.
const EACH: usize = 4;

/// The least it does at once, however few processors there are. It is few of
/// the threads that Tokio has for work that blocks, which replicas apply and
/// sync on.
const LEAST: usize = 64;

/// What there is room for at once.
static ROOM: LazyLock<Gate> = LazyLock::new(|| Gate::new(Room::new(most(), 0)));

fn most() -> usize {
    let processors = available_parallelism().map_or(1, usize::from);
    processors.saturating_mul(EACH).max(LEAST)
}

/// The runtime shut down before the work began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the node is shutting down")]
#[non_exhaustive]
pub struct Stopped;

/// Does `work` on a thread of its own, and waits for it without holding up
/// the thread that asks.
///
/// Only so many are done at once. Those that wait for others to end take turns
/// by `whose` they are ([`Gate`]). Whoever stops waiting has no turn, but does
/// not stop work that began, and a panic of the work is theirs. It has to be
/// called on a Tokio runtime.
///
/// # Errors
///
/// [`Stopped`] when the runtime shuts down first.
pub async fn aside<T: Send + 'static>(
    whose: Whose,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Stopped> {
    let (told, turn) = oneshot::channel();
    let asked = ROOM.ask(whose, Room::new(1, 0), |place| drop(told.send(place)));
    let room = turn.await.map_err(|_| Stopped)?;
    drop(asked);
    let doing = spawn_blocking(move || {
        let done = work();
        drop(room);
        done
    });
    doing.await.map_err(|error| {
        error
            .try_into_panic()
            .map_or(Stopped, |panic| resume_unwind(panic))
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use oleaph_turns::Whose;

    use super::{LEAST, aside, most};

    #[tokio::test]
    async fn work_is_done_on_another_thread() {
        let here = thread::current().id();
        let there = aside(Whose::of(1), || thread::current().id()).await;
        assert!(there.is_ok_and(|there| there != here));
    }

    #[tokio::test]
    #[should_panic(expected = "of the work")]
    async fn a_panic_of_the_work_is_the_asker_s() {
        let _never = aside(Whose::of(1), || panic!("of the work")).await;
    }

    /// Work that says it started and ends once the other half of `ended` is
    /// dropped.
    fn waiting(start: Sender<()>, ended: Arc<Mutex<Receiver<()>>>) -> impl FnOnce() {
        move || {
            start.send(()).unwrap();
            assert!(ended.lock().unwrap().recv().is_err(), "none is sent");
        }
    }

    #[tokio::test]
    async fn the_asker_s_thread_goes_on_meanwhile() {
        // Each waits for all to have begun, which on one thread, or with
        // less room, they never would.
        assert!(most() >= LEAST);
        let (start, started) = mpsc::channel();
        let (end, ended) = mpsc::channel::<()>();
        let ended = Arc::new(Mutex::new(ended));
        let doing: Vec<_> = (0..most())
            .map(|whom| {
                let work = waiting(start.clone(), Arc::clone(&ended));
                tokio::spawn(aside(Whose::of(whom), work))
            })
            .collect();
        for _ in 0..most() {
            tokio::task::yield_now().await;
        }
        for _ in 0..most() {
            started.recv_timeout(Duration::from_secs(60)).unwrap();
        }
        drop(end);
        for each in doing {
            each.await.unwrap().unwrap();
        }
    }
}
