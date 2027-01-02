//! The threads that wait for work, and who has which.

use std::cell::Cell;
use std::num::NonZeroUsize;
use std::sync::LazyLock;

use crate::cores;
use crate::crew::Crew;

/// How much less of a busy processor a thread that gives way has: a tenth of
/// what another has, as Linux reckons it.
#[cfg(target_os = "linux")]
const NICE: i32 = 10;

/// Threads that wait for work of one kind.
pub(super) type Pool = LazyLock<Crew>;

/// The threads of [`split`](crate::split), but the one that has the work.
static HANDS: Pool = LazyLock::new(|| pool("hand", others(), || ()));

/// The same for a thread that [gives way](give_way): they do so too.
static SPARE: Pool = LazyLock::new(|| pool("spare", others(), give_way));

/// The threads of [`start`](crate::start), which split their work among
/// themselves: a height that is split meanwhile waits for none of them.
pub(super) static AHEAD: Pool = LazyLock::new(|| pool("next", cores(), || HELPERS.set(&AHEAD)));

/// The threads of [`check`](crate::check), but the one that has the signatures.
pub(super) static EYES: Pool = LazyLock::new(|| pool("eye", others(), || ()));

thread_local! {
    /// Those that a thread splits its work among.
    static HELPERS: Cell<&'static Pool> = const { Cell::new(&HANDS) };
}

/// The threads that the one that asks splits its work among.
pub(super) fn helpers() -> &'static Pool {
    HELPERS.get()
}

/// Has the thread that calls it give way to the others from then on.
///
/// It does so wherever they all want the processors, and so do those it
/// [splits](crate::split) its work among: these are others than those that a
/// shard's heights are split among.
///
/// Only Linux can have one thread of a process give way: elsewhere only the
/// latter holds.
pub fn give_way() {
    HELPERS.set(&SPARE);
    #[cfg(target_os = "linux")]
    {
        // It works as well where that is not allowed, only not as smoothly.
        let _given = rustix::process::setpriority_process(None, NICE);
    }
}

/// How many threads there are cores for beside that of whoever has the work.
fn others() -> NonZeroUsize {
    NonZeroUsize::new(cores().get().saturating_sub(1)).unwrap_or(NonZeroUsize::MIN)
}

/// As many threads as `many`, each named for the `part` it has, which starts
/// with `begins`.
fn pool(part: &'static str, many: NonZeroUsize, begins: fn()) -> Crew {
    let names = (0..many.get()).map(|at| format!("oleaph-{part}-{at}"));
    Crew::new(names, begins)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    use crate::fixture::alone;
    use crate::{both, give_way, split};

    #[cfg(target_os = "linux")]
    fn nice() -> i32 {
        rustix::process::getpriority_process(None).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_thread_that_asks_gives_way_and_whoever_works_for_it() {
        let _alone = alone();
        let before = nice();
        let asks = || {
            give_way();
            let (one, other) = both(nice, nice);
            [nice(), one, other]
        };
        assert_eq!(thread::spawn(asks).join().unwrap(), [super::NICE; 3]);
        assert_eq!(nice(), before);
        assert_eq!(both(nice, nice), (before, before));
    }

    #[test]
    fn a_height_is_split_while_work_for_later_has_all_its_threads() {
        let _alone = alone();
        let every = NonZeroUsize::new(crate::cores().get().max(2)).unwrap();
        let (busy, begun) = channel();
        let (held, let_go): (Vec<_>, Vec<_>) = (0..every.get()).map(|_| channel()).unzip();
        let tasks: Vec<_> = let_go.into_iter().map(|own| (busy.clone(), own)).collect();
        let soon = Duration::from_secs(10);
        let later = thread::spawn(move || {
            give_way();
            split(tasks, every, |(began, own)| {
                began.send(()).map_err(|_gone| ())?;
                own.recv_timeout(soon).map_err(|_late| ())
            })
        });
        for _ in 0..every.get() {
            begun.recv_timeout(soon).unwrap();
        }
        // Each waits for word of the other, which takes two threads.
        let ((to_one, by_one), (to_other, by_other)) = (channel(), channel());
        let ends = vec![(to_one, by_other), (to_other, by_one)];
        let met = split(ends, every, |(other, own)| {
            other.send(()).map_err(|_gone| ())?;
            own.recv_timeout(soon).map_err(|_late| ())
        });
        assert_eq!(met, Ok(vec![(), ()]));
        for hand in held {
            hand.send(()).unwrap();
        }
        assert_eq!(later.join().unwrap(), Ok(vec![(); every.get()]));
    }
}
