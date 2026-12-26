//! Work that takes long, such as running a call of an app that reads much,
//! off the threads a node answers on.
//!
//! A node answers on as many threads as it has processors, its consensus
//! among what they carry. A call may run for a second, so a few at once would
//! hold up everything else: [`aside`] does such work on threads of its own.

use std::panic::resume_unwind;

use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;

/// How many pieces of such work a process does at once: more than most
/// machines have processors, so that a short one does not wait for long ones
/// to end, and few of the threads that Tokio has for work that blocks, which
/// replicas apply and sync on.
const MOST: usize = 64;

static ROOM: Semaphore = Semaphore::const_new(MOST);

/// The runtime shut down before the work began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the node is shutting down")]
#[non_exhaustive]
pub struct Stopped;

/// Does `work` on a thread of its own, and waits for it without holding up
/// the thread that asks.
///
/// No more than 64 are done at once: another waits for one to end. Whoever
/// stops waiting does not stop work that began, and a panic of the work is
/// theirs. It has to be called on a Tokio runtime.
///
/// # Errors
///
/// [`Stopped`] when the runtime shuts down first.
pub async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Stopped> {
    let room = ROOM.acquire().await.map_err(|_| Stopped)?;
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

    use super::{MOST, aside};

    #[tokio::test]
    async fn work_is_done_on_another_thread() {
        let here = thread::current().id();
        let there = aside(|| thread::current().id()).await;
        assert!(there.is_ok_and(|there| there != here));
    }

    #[tokio::test]
    #[should_panic(expected = "of the work")]
    async fn a_panic_of_the_work_is_the_asker_s() {
        let _never = aside(|| panic!("of the work")).await;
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
        let (start, started) = mpsc::channel();
        let (end, ended) = mpsc::channel::<()>();
        let ended = Arc::new(Mutex::new(ended));
        let doing: Vec<_> = (0..MOST)
            .map(|_| tokio::spawn(aside(waiting(start.clone(), Arc::clone(&ended)))))
            .collect();
        for _ in 0..MOST {
            tokio::task::yield_now().await;
        }
        for _ in 0..MOST {
            started.recv_timeout(Duration::from_secs(60)).unwrap();
        }
        drop(end);
        for each in doing {
            each.await.unwrap().unwrap();
        }
    }
}
