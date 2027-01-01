//! The threads Oleaph DB splits work of its own among, when one takes too
//! long.
//!
//! They wait for work, so that handing some to them costs less than starting
//! a thread would: a shard does it at every height. They are for this alone,
//! as work that others gave a pool, such as the compiling of an app, would
//! hold a shard up. So would signatures, of which a message may bring many:
//! those have threads of their own.
//!
//! So would what is [started](start) for the height after, while one applies:
//! that has threads of its own too.
//!
//! So would work for later, such as the writing of a state to disk, which goes
//! on for long: a thread that does such work says so with [`give_way`], and
//! has other threads to split it among.

use std::convert::Infallible;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;

pub use self::pools::give_way;
pub use self::turns::Turns;

use self::pools::{AHEAD, EYES, Pool, helpers};

mod pools;
mod turns;

/// How many threads one piece of work is split among at most, however many
/// cores there are.
const MOST: usize = 8;

/// How many cores there are.
static CORES: LazyLock<NonZeroUsize> =
    LazyLock::new(|| thread::available_parallelism().unwrap_or(NonZeroUsize::MIN));

/// How many threads run at once here.
fn cores() -> NonZeroUsize {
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
    spread(helpers(), (tasks, hands), run)
}

/// Runs `one` in the thread that asks and `other` in another meanwhile, or
/// after it where there is none, and gives what each came to.
pub fn both<A, B: Send>(one: impl FnOnce() -> A, mut other: impl FnMut() -> B + Send) -> (A, B) {
    let mut came = None;
    let Some(pool) = helpers().as_ref() else {
        return (one(), other());
    };
    let one = pool.in_place_scope(|scope| {
        scope.spawn(|_| came = Some(other()));
        one()
    });
    (one, came.unwrap_or_else(other))
}

/// Runs `job` in another thread, or at once where there is none.
///
/// It is as [`split`] and [`both`] run tasks, but in threads that whoever calls
/// those does not wait for, whatever the jobs take.
///
/// Nobody is told if it panics but by what it drops then.
pub fn start(job: impl FnOnce() + Send + 'static) {
    // A thread of these that panicked would end the process.
    let job = move || catch_unwind(AssertUnwindSafe(job)).unwrap_or_default();
    match AHEAD.as_ref() {
        Some(pool) => pool.spawn(job),
        None => job(),
    }
}

/// Checks each of `signatures`, or whatever else a message brings that is to
/// be checked before a shard has it.
///
/// It is as [`split`] runs tasks, but in threads that no shard waits for as it
/// applies a height: one for every `share` of them, as far as there are cores.
pub fn check<T: Send, R: Send>(
    signatures: Vec<T>,
    share: NonZeroUsize,
    good: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let good = |signature| Ok::<_, Infallible>(good(signature));
    let hands = shares(signatures.len(), share).min(cores());
    let Ok(checked) = spread(&EYES, (signatures, hands), good);
    checked
}

/// How many times `share` goes into `many`, the last time in part: once at
/// least.
fn shares(many: usize, share: NonZeroUsize) -> NonZeroUsize {
    NonZeroUsize::new(many.div_ceil(share.get())).unwrap_or(NonZeroUsize::MIN)
}

/// Runs each of `tasks` as [`split`] does, with the threads of `pool`.
fn spread<T: Send, R: Send, E: Send>(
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
    use std::sync::Barrier;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::thread;
    use std::time::Duration;

    use super::{both, check, cores, most, shares, split, start};

    fn hands(hands: usize) -> NonZeroUsize {
        NonZeroUsize::new(hands).unwrap()
    }

    #[test]
    fn one_runs_beside_the_thread_that_asks() {
        let soon = Duration::from_secs(10);
        let meets = Barrier::new(2);
        let (ended, ends) = channel();
        let asks = thread::current().id();
        thread::scope(|scope| {
            let _ended = scope.spawn(move || ends.recv_timeout(soon).expect("both met"));
            let own = || {
                let _leads = meets.wait();
                thread::current().id()
            };
            let (own, other) = both(own, own);
            ended.send(()).unwrap();
            assert_eq!(own, asks);
            assert_ne!(other, asks);
        });
    }

    #[test]
    fn a_job_runs_while_whoever_started_it_goes_on() {
        let ((go, goes), (tell, told)) = (channel(), channel());
        start(move || {
            if comes(&goes) {
                tell.send(thread::current().id()).unwrap();
            }
        });
        go.send(()).unwrap();
        let other = told.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_ne!(other, thread::current().id());
    }

    #[test]
    fn a_job_that_panics_does_so_alone() {
        let (held, let_go) = channel::<()>();
        start(move || {
            let _held = held;
            panic!("as it is to");
        });
        let gone = let_go.recv_timeout(Duration::from_secs(10));
        assert_eq!(gone, Err(RecvTimeoutError::Disconnected));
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
        let shard = thread::spawn(move || {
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
        let met = check(ends, NonZeroUsize::MIN, |(other, own)| {
            other.send(()).is_ok() && comes(&own)
        });
        assert_eq!(met, [true, true]);
        for hand in held {
            hand.send(()).unwrap();
        }
        assert_eq!(shard.join().unwrap(), Ok(vec![(); every.get()]));
    }

    #[test]
    fn a_height_is_split_while_jobs_have_all_their_threads() {
        let every = cores().get().max(2);
        let (busy, begun) = channel();
        let (held, let_go): (Vec<_>, Vec<_>) = (0..every).map(|_| channel()).unzip();
        for own in let_go {
            let tells = busy.clone();
            start(move || {
                let _told = tells.send(());
                let _let_go = comes(&own);
            });
        }
        assert!(comes(&begun), "a job runs");
        // Two that wait for each other take two threads.
        let ((to_one, by_one), (to_other, by_other)) = (channel(), channel());
        let ends = vec![(to_one, by_other), (to_other, by_one)];
        let met = split(ends, hands(2), |(other, own)| {
            other.send(()).map_err(|_gone| ())?;
            comes(&own).then_some(()).ok_or(())
        });
        assert_eq!(met, Ok(vec![(), ()]));
        for hand in held {
            hand.send(()).unwrap();
        }
    }

    #[test]
    fn a_thread_is_woken_for_every_share() {
        let threads = |many| shares(many, hands(4)).get();
        assert_eq!([0, 1, 4].map(threads), [1; 3], "its own");
        assert_eq!([5, 8, 9].map(threads), [2, 2, 3]);
    }

    #[test]
    fn no_more_threads_than_cores_are_asked_for() {
        let cores = thread::available_parallelism().unwrap();
        assert_eq!(super::cores(), cores);
        assert_eq!(most(), cores.min(hands(8)));
    }
}
