//! The threads OleaphDB splits work of its own among, when one takes too
//! long.
//!
//! They wait for work, so that handing some to them costs less than starting
//! a thread would: a shard does it at every height. They are for this alone,
//! as work that others gave a pool, such as the compiling of an app, would
//! hold a shard up.

use std::num::NonZeroUsize;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;

use rayon::{ThreadPool, ThreadPoolBuilder};

/// How many threads one piece of work is split among at most, however many
/// cores there are.
const MOST: usize = 4;

/// How many cores there are.
static CORES: LazyLock<NonZeroUsize> =
    LazyLock::new(|| thread::available_parallelism().unwrap_or(NonZeroUsize::MIN));

/// The threads, but the one that has the work: none where the system starts
/// none.
static OTHERS: LazyLock<Option<ThreadPool>> = LazyLock::new(|| {
    let others = CORES.get().saturating_sub(1).max(1);
    let builder = ThreadPoolBuilder::new().num_threads(others);
    builder
        .thread_name(|at| format!("oleaph-hand-{at}"))
        .build()
        .ok()
});

/// How many threads to split a piece of work among at most, here.
#[must_use]
pub fn most() -> NonZeroUsize {
    NonZeroUsize::new(MOST).map_or(NonZeroUsize::MIN, |most| most.min(*CORES))
}

/// Runs each of `tasks`, in up to `hands` threads with this one, which take
/// the next as they are done with one, and gives what they came to in order.
///
/// # Errors
///
/// That of the first of `tasks` that failed. All of them ran.
pub fn split<T: Send, R: Send, E: Send>(
    tasks: Vec<T>,
    hands: NonZeroUsize,
    run: impl Fn(T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    let others = NonZeroUsize::new(hands.get().min(tasks.len()).saturating_sub(1));
    let Some((others, pool)) = others.zip(OTHERS.as_ref()) else {
        return tasks.into_iter().map(run).collect();
    };
    let done = Mutex::new(Vec::with_capacity(tasks.len()));
    let left = Mutex::new(tasks.into_iter().enumerate());
    let next = || lock(&left).next();
    let work = || {
        while let Some((at, task)) = next() {
            let came = run(task);
            lock(&done).push((at, came));
        }
    };
    pool.in_place_scope(|scope| {
        for _ in 0..others.get() {
            scope.spawn(|_| work());
        }
        work();
    });
    let mut came = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    came.sort_unstable_by_key(|(at, _)| *at);
    came.into_iter().map(|(_, came)| came).collect()
}

/// What `mutex` guards: a task that panicked did so outside of it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::{most, split};

    fn hands(hands: usize) -> NonZeroUsize {
        NonZeroUsize::new(hands).unwrap()
    }

    #[test]
    fn tasks_come_to_the_same_in_any_number_of_threads() {
        for many in 1..6 {
            let doubled = split((0..50).collect(), hands(many), |task: u32| {
                Ok::<_, ()>(task.saturating_mul(2))
            });
            let expected: Vec<_> = (0..50).map(|task| task * 2).collect();
            assert_eq!(doubled, Ok(expected), "in order, with {many}");
        }
        let none = split(Vec::new(), hands(3), Ok::<u32, ()>);
        assert_eq!(none, Ok(Vec::new()));
    }

    #[test]
    fn the_first_that_failed_is_told() {
        let run = |task: u32| (task % 7 != 5).then_some(task).ok_or(task);
        for many in [1, 3] {
            let failed = split((0..20).collect(), hands(many), run);
            assert_eq!(failed, Err(5));
        }
    }

    #[test]
    fn two_threads_run_at_once() {
        // Each waits for word of the other: one after another, the first would
        // wait for nothing.
        let long = Duration::from_secs(10);
        let ((to_one, by_one), (to_other, by_other)) = (channel(), channel());
        let ends = vec![(to_one, by_other), (to_other, by_one)];
        let met = split(ends, hands(2), |(other, own)| {
            other.send(()).map_err(|_gone| ())?;
            own.recv_timeout(long).map_err(|_none| ())
        });
        assert_eq!(met, Ok(vec![(), ()]));
    }

    #[test]
    fn no_more_threads_than_cores_are_asked_for() {
        let cores = std::thread::available_parallelism().unwrap();
        assert_eq!(most(), cores.min(hands(4)));
    }
}
