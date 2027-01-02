//! Threads that wait for work, of which each is woken for work of its own
//! alone.
//!
//! In one pool of [rayon], whoever is out of work looks for some among all
//! the others before it sleeps, and each job wakes two or three. That pays
//! where one job brings many more. Here a job often takes less than that
//! search does, and brings none. So each thread is a pool by itself, and the
//! crew notes which are free.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use rayon::{ThreadPool, ThreadPoolBuilder};

/// What a thread is to run for nobody that waits.
type Job = Box<dyn FnOnce() + Send>;

/// Some threads, and what they are to do.
pub(super) struct Crew {
    /// A pool of one thread each.
    threads: Vec<ThreadPool>,
    desk: Mutex<Desk>,
}

/// Who is free, and what waits for somebody to be.
struct Desk {
    /// The places of those that are, the last to become so at the end: it may
    /// not sleep yet.
    free: Vec<usize>,
    /// Only while nobody is.
    waiting: VecDeque<Job>,
}

/// A thread of a crew that has nothing to do but what whoever holds this has
/// for it, until this is dropped.
struct Hand {
    crew: &'static Crew,
    thread: &'static ThreadPool,
    place: usize,
}

impl Crew {
    /// As many of `threads` as the system starts, each after `begins`.
    pub(super) fn new(threads: impl Iterator<Item = String>, begins: fn()) -> Self {
        let threads = threads.map_while(|name| {
            let builder = ThreadPoolBuilder::new().num_threads(1);
            let builder = builder.thread_name(move |_only| name.clone());
            builder.start_handler(move |_only| begins()).build().ok()
        });
        let threads: Vec<_> = threads.collect();
        let desk = Mutex::new(Desk {
            free: (0..threads.len()).collect(),
            waiting: VecDeque::new(),
        });
        Self { threads, desk }
    }

    /// Runs `job` in one of them, once one is free: at once, in the thread
    /// that asks, if there are none.
    pub(super) fn start(&'static self, job: impl FnOnce() + Send + 'static) {
        if self.threads.is_empty() {
            return job();
        }
        let mut desk = self.desk();
        let hand = self.take(&mut desk);
        match hand {
            Some(hand) => {
                drop(desk);
                hand.run(job);
            }
            None => desk.waiting.push_back(Box::new(job)),
        }
    }

    /// Runs `work` in as many of them as are free, up to `others`, and in the
    /// thread that asks.
    pub(super) fn join(&'static self, others: usize, work: &(impl Fn() + Sync)) {
        let mut desk = self.desk();
        let hands: Vec<_> = (0..others).map_while(|_| self.take(&mut desk)).collect();
        drop(desk);
        among(&mut hands.into_iter(), work);
    }

    /// Runs `one` in the thread that asks and `other` in one of them
    /// meanwhile, or after it if none is free, and gives what each came to.
    pub(super) fn both<A, B: Send>(
        &'static self,
        one: impl FnOnce() -> A,
        mut other: impl FnMut() -> B + Send,
    ) -> (A, B) {
        let mut came = None;
        let hand = self.take(&mut self.desk());
        let one = match hand {
            Some(hand) => hand.beside(one, || came = Some(other())),
            None => one(),
        };
        (one, came.unwrap_or_else(other))
    }

    /// Takes one that is free.
    fn take(&'static self, desk: &mut Desk) -> Option<Hand> {
        let place = desk.free.pop()?;
        let thread = self.threads.get(place)?;
        Some(Hand {
            crew: self,
            thread,
            place,
        })
    }

    fn desk(&self) -> MutexGuard<'_, Desk> {
        super::lock(&self.desk)
    }
}

impl Hand {
    /// Has it run `job`, for which nobody waits.
    fn run(self, job: impl FnOnce() + Send + 'static) {
        self.thread.spawn(move || {
            let _busy = self;
            job();
        });
    }

    /// Has it run `other` while the thread that asks runs `one`: both are done
    /// then.
    fn beside<A>(self, one: impl FnOnce() -> A, other: impl FnOnce() + Send) -> A {
        self.thread.in_place_scope(|scope| {
            scope.spawn(move |_| {
                let _busy = self;
                other();
            });
            one()
        })
    }
}

/// It goes on with what waits, if anything does.
impl Drop for Hand {
    fn drop(&mut self) {
        let mut desk = self.crew.desk();
        let Some(job) = desk.waiting.pop_front() else {
            desk.free.push(self.place);
            return;
        };
        drop(desk);
        let next = Self {
            crew: self.crew,
            thread: self.thread,
            place: self.place,
        };
        next.run(job);
    }
}

/// Runs `work` in each of `hands` and in the thread that asks.
fn among(hands: &mut impl Iterator<Item = Hand>, work: &(impl Fn() + Sync)) {
    match hands.next() {
        Some(hand) => hand.beside(|| among(hands, work), work),
        None => work(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::iter;
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Barrier, LazyLock, Mutex};
    use std::thread;
    use std::time::Duration;

    use super::Crew;

    /// A crew of `many`, for one test.
    fn crew(many: usize) -> Crew {
        Crew::new((0..many).map(|at| format!("crew-{at}")), || ())
    }

    /// What `own` tells of before long.
    fn comes<T>(own: &Receiver<T>) -> T {
        own.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    /// The names of the threads that run work of `crew` that as many as
    /// `hands` may join, each of which waits for `met` of them.
    fn who(crew: &'static Crew, hands: usize, met: usize) -> BTreeSet<Option<String>> {
        let (names, meets) = (Mutex::new(BTreeSet::new()), Barrier::new(met));
        crew.join(hands, &|| {
            let _leads = meets.wait();
            let name = thread::current().name().map(str::to_owned);
            assert!(names.lock().unwrap().insert(name), "each joins once");
        });
        names.into_inner().unwrap()
    }

    #[test]
    fn those_that_are_free_join_and_no_others() {
        static CREW: LazyLock<Crew> = LazyLock::new(|| crew(3));
        assert_eq!(who(&CREW, 0, 1).len(), 1);
        assert_eq!(who(&CREW, 2, 3).len(), 3, "as many as are asked for");
        let ((go, goes), (tell, told)) = (channel::<()>(), channel());
        CREW.start(move || {
            tell.send(thread::current().name().map(str::to_owned))
                .unwrap();
            let _gone = goes.recv();
        });
        let busy = comes(&told);
        let joined = who(&CREW, 9, 3);
        assert!(!joined.contains(&busy), "{joined:?}");
        drop(go);
    }

    #[test]
    fn work_that_finds_nobody_free_is_done_by_whoever_asks() {
        static CREW: LazyLock<Crew> = LazyLock::new(|| crew(1));
        let (go, goes) = channel::<()>();
        CREW.start(move || {
            let _gone = goes.recv();
        });
        let own = thread::current().name().map(str::to_owned);
        assert_eq!(who(&CREW, 1, 1), iter::once(own).collect());
        assert_eq!(CREW.both(|| 1, || 2), (1, 2));
        drop(go);
    }

    #[test]
    fn a_job_waits_until_one_is_free() {
        static CREW: LazyLock<Crew> = LazyLock::new(|| crew(2));
        let (tell, told) = channel();
        let (let_go, held): (Vec<_>, Vec<_>) = (0..2).map(|_| channel::<()>()).unzip();
        for own in held {
            CREW.start(move || {
                let _gone = own.recv();
            });
        }
        for number in 0..5 {
            let tells = tell.clone();
            CREW.start(move || tells.send(number).unwrap());
        }
        assert!(told.try_recv().is_err(), "nobody is free");
        drop(let_go);
        let ran: BTreeSet<_> = (0..5).map(|_| comes(&told)).collect();
        assert_eq!(ran, (0..5).collect());
    }

    #[test]
    fn a_crew_of_nobody_does_all_at_once() {
        static CREW: LazyLock<Crew> = LazyLock::new(|| crew(0));
        let (tell, told) = channel();
        CREW.start(move || tell.send(1).unwrap());
        assert_eq!(told.try_recv(), Ok(1));
        assert_eq!(CREW.both(|| 1, || 2), (1, 2));
        assert_eq!(who(&CREW, 4, 1).len(), 1);
    }
}
