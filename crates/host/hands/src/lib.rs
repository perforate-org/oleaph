//! The threads Oleaph DB splits work of its own among, when one takes too
//! long.
//!
//! They wait for work, so that handing some to them costs less than starting
//! a thread would: a shard does it at every height. They are for this alone,
//! as work that others gave a pool, such as the compiling of an app, would
//! hold a shard up. So would signatures, of which a message may bring many:
//! those have threads of their own.
//!
//! [`Patience`] is for the other threads, which may have to wait for such work.

use std::convert::Infallible;
use std::num::NonZeroUsize;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;

use rayon::{ThreadPool, ThreadPoolBuilder};

pub use self::patience::Patience;
pub use self::turns::Turns;

mod patience;
mod turns;

/// How many threads one piece of work is split among at most, however many
/// cores there are.
const MOST: usize = 4;

/// How many cores there are.
static CORES: LazyLock<NonZeroUsize> =
    LazyLock::new(|| thread::available_parallelism().unwrap_or(NonZeroUsize::MIN));

/// Threads that wait for work: none where the system starts none.
type Pool = LazyLock<Option<ThreadPool>>;

/// The threads of [`split`], but the one that has the work.
static HANDS: Pool = LazyLock::new(|| pool("hand"));

/// The threads of [`check`], but the one that has the signatures.
static EYES: Pool = LazyLock::new(|| pool("eye"));

/// As many threads as there are cores beside that of whoever has the work,
/// each named for the `part` it has.
fn pool(part: &'static str) -> Option<ThreadPool> {
    let others = CORES.get().saturating_sub(1).max(1);
    let builder = ThreadPoolBuilder::new().num_threads(others);
    builder
        .thread_name(move |at| format!("oleaph-{part}-{at}"))
        .build()
        .ok()
}

/// How many threads run at once here.
#[must_use]
pub fn cores() -> NonZeroUsize {
    *CORES
}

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
    share(&HANDS, (tasks, hands), run)
}

/// Runs `one` and `other` at once, where there are threads for it, and gives
/// what each came to.
pub fn both<A: Send, B: Send>(
    one: impl FnOnce() -> A + Send,
    other: impl FnOnce() -> B + Send,
) -> (A, B) {
    match HANDS.as_ref() {
        Some(pool) => pool.join(one, other),
        None => (one(), other()),
    }
}

/// Checks each of `signatures`, or whatever else a message brings that is to
/// be checked before a shard has it, as [`split`] runs tasks, but in threads
/// that no shard waits for as it applies a height.
pub fn check<T: Send, R: Send>(
    signatures: Vec<T>,
    hands: NonZeroUsize,
    good: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let good = |signature| Ok::<_, Infallible>(good(signature));
    let Ok(checked) = share(&EYES, (signatures, hands), good);
    checked
}

/// Runs each of `tasks` as [`split`] does, with the threads of `pool`.
fn share<T: Send, R: Send, E: Send>(
    pool: &Pool,
    (tasks, hands): (Vec<T>, NonZeroUsize),
    run: impl Fn(T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    let others = NonZeroUsize::new(hands.get().min(tasks.len()).saturating_sub(1));
    let Some((others, pool)) = others.zip(pool.as_ref()) else {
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
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use super::{both, check, cores, most, split};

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
        let ((to_one, by_one), (to_other, by_other)) = (channel(), channel());
        let ends = vec![(to_one, by_other), (to_other, by_one)];
        let met = split(ends, hands(2), |(other, own)| {
            other.send(()).map_err(|_gone| ())?;
            comes(&own).then_some(()).ok_or(())
        });
        assert_eq!(met, Ok(vec![(), ()]));
    }

    #[test]
    fn both_of_two_tasks_give_what_they_come_to() {
        // Each splits what it has among the same threads.
        let sum = |many: u32| {
            let same = split((0..many).collect(), hands(3), Ok::<u32, ()>);
            same.map(|all| all.into_iter().sum::<u32>())
        };
        assert_eq!(both(|| sum(10), || sum(5)), (Ok(45), Ok(10)));
    }

    /// Whether what `own` tells of comes before long.
    fn comes(own: &Receiver<()>) -> bool {
        own.recv_timeout(Duration::from_secs(10)).is_ok()
    }

    #[test]
    fn signatures_are_checked_while_a_shard_has_every_hand() {
        let every = hands(cores().get().max(2));
        let (busy, begun) = channel();
        let (held, let_go): (Vec<_>, Vec<_>) = (0..every.get()).map(|_| channel()).unzip();
        let tasks = let_go.into_iter().map(|own| (busy.clone(), own)).collect();
        let shard = std::thread::spawn(move || {
            split(tasks, every, |(began, own)| {
                began.send(()).map_err(|_gone| ())?;
                comes(&own).then_some(()).ok_or(())
            })
        });
        assert!(
            (0..every.get()).all(|_| comes(&begun)),
            "every hand has one"
        );
        // Two that wait for each other take two threads.
        let ((to_one, by_one), (to_other, by_other)) = (channel(), channel());
        let ends = vec![(to_one, by_other), (to_other, by_one)];
        let met = check(ends, hands(2), |(other, own)| {
            other.send(()).is_ok() && comes(&own)
        });
        assert_eq!(met, [true, true]);
        for hand in held {
            hand.send(()).unwrap();
        }
        assert_eq!(shard.join().unwrap(), Ok(vec![(); every.get()]));
    }

    #[test]
    fn no_more_threads_than_cores_are_asked_for() {
        let cores = std::thread::available_parallelism().unwrap();
        assert_eq!(super::cores(), cores);
        assert_eq!(most(), cores.min(hands(4)));
    }
}
