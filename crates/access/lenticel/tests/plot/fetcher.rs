//! Apps of another space that ask something of a daemon, and what carries
//! that.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lenticel_core::PlotStore as _;
use oleaph_client::{Error, Shards as _};
use oleaph_codec::Reader;
use oleaph_lenticel::{Fetcher, Round, Running, Senders};
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Command, Deadline, Dispatch, MAIL_LIFE, Mailed, OutcallId, Outcome};
use tokio::task::JoinHandle;
use tokio::time::sleep;

use super::courier::{Office, asked};
use super::mailbox::{Mailboxes as _, Runner};
use super::{Cluster, OneShard};

/// The space of the apps, as a runner of the daemon reaches it.
#[derive(Debug, Clone)]
struct Space {
    shard: Arc<OneShard>,
    /// How many of the next answers reach it, but nobody says so.
    unheard: Arc<AtomicU64>,
    /// The most bytes an answer may take.
    most: usize,
    /// How many mails it told of.
    shown: Arc<AtomicUsize>,
}

impl Space {
    fn of(office: &Office) -> Self {
        Self {
            shard: Arc::clone(&office.cluster().shard),
            unheard: Arc::default(),
            most: usize::MAX,
            shown: Arc::default(),
        }
    }

    fn after(&self, after: Option<OutcallId>) -> Vec<(OutcallId, Dispatch)> {
        let state = &self.shard.state.lock().0;
        let ids = state.outbox().map(|(id, _)| id);
        let ids = ids.filter(|id| after.is_none_or(|after| *id > after));
        let mails = ids.take(2).map(|id| {
            let shown = state.dispatched(id).unwrap();
            (id, Dispatch::decode(&mut Reader::new(&shown)).unwrap())
        });
        mails.collect()
    }
}

impl Senders for Space {
    fn shards(&self) -> Vec<ShardId> {
        vec![ShardId::FIRST]
    }

    async fn mails(&self, _: ShardId, after: Option<OutcallId>) -> Vec<(OutcallId, Dispatch)> {
        for _ in 0..60 {
            let mails = self.after(after);
            if !mails.is_empty() {
                let _before = self.shown.fetch_add(mails.len(), Ordering::Relaxed);
                return mails;
            }
            sleep(Duration::from_millis(10)).await;
        }
        Vec::new()
    }

    async fn tell(&self, mailed: Mailed) -> Result<(), Error> {
        let command = Command::Mailed(mailed);
        if command.clone().encode().unwrap().payload().len() > self.most {
            return Err(Error::TooLarge);
        }
        let outcome = self.shard.apply(command).unwrap();
        let taken = matches!(
            outcome,
            Outcome::Called { .. } | Outcome::Aborted(Abort::Unawaited)
        );
        assert!(taken, "{outcome:?}");
        let one_less = |unheard: u64| unheard.checked_sub(1);
        let ordering = (Ordering::Relaxed, Ordering::Relaxed);
        let unheard = self.unheard.fetch_update(ordering.0, ordering.1, one_less);
        if unheard.is_ok() {
            Err(Error::Uncertain)
        } else {
            Ok(())
        }
    }

    fn now(&self) -> Deadline {
        self.shard.now()
    }
}

/// A fetcher at work, which stops when this is dropped.
struct Fetching(JoinHandle<()>);

impl Drop for Fetching {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Fetching {
    /// Fetches what `space` asks of the daemon `bot` of `home`, while it is
    /// `running`.
    fn start(home: &Cluster, space: Space, running: Running) -> Self {
        let fetcher = Fetcher::new(home.mailbox("bot"), "ledger", space);
        Self(home.runtime.spawn(fetcher.run(running)))
    }
}

/// Waits until `held`.
fn until(held: impl Fn() -> bool) {
    let began = Instant::now();
    while !held() {
        assert!(began.elapsed() < Duration::from_secs(20), "it never came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until the runner has a job.
fn waits(runner: &mut Runner) {
    let began = Instant::now();
    while runner.next().is_none() {
        assert!(began.elapsed() < Duration::from_secs(20), "no job came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_app_of_another_space_gets_the_answer_of_a_daemon() {
    let (office, home) = (Office::new(), Cluster::new());
    let mut runner = Runner::new(&home);
    let _fetching = Fetching::start(&home, Space::of(&office), runner.running());
    let paths = ["/1", "/2", "/3", "/4", "/5"];
    for path in paths {
        office.asks("a", path);
    }
    for path in paths {
        waits(&mut runner);
        assert_eq!(Office::does(&mut runner, path.as_bytes()), asked(path));
        let told = format!("ctx 201 {path}");
        until(|| office.kept("a").as_deref() == Some(&told));
    }
    until(|| home.is_empty());
    assert!(office.awaited().is_empty());
    assert_eq!(runner.next(), None, "each came once");
}

#[test]
fn a_runner_goes_on_wherever_one_stopped() {
    let (office, home) = (Office::new(), Cluster::new());
    office.asks("a", "/one");
    office.asks("b", "/two");
    let space = Space::of(&office);
    let mut first = Runner::new(&home);
    let fetching = Fetching::start(&home, space.clone(), first.running());
    waits(&mut first);
    drop(fetching);
    // It did one and died, before the app was told.
    assert_eq!(Office::does(&mut first, b"1"), asked("/one"));
    assert_eq!(office.kept("a"), None);

    space.unheard.store(2, Ordering::Relaxed);
    let mut second = Runner::new(&home);
    let _fetching = Fetching::start(&home, space, second.running());
    until(|| office.kept("a").as_deref() == Some("ctx 201 1"));
    waits(&mut second);
    assert_eq!(Office::does(&mut second, b"2"), asked("/two"));
    until(|| office.kept("b").as_deref() == Some("ctx 201 2"));
    until(|| home.is_empty());
    assert_eq!(second.next(), None, "each came once");
}

#[test]
fn only_a_runner_that_runs_the_daemon_fetches() {
    let (office, home) = (Office::new(), Cluster::new());
    office.asks("a", "/one");
    let space = Space::of(&office);
    let shown = Arc::clone(&space.shown);
    let mut plot = home.plot("bot");
    let _fetching = Fetching::start(&home, space, plot.running());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(shown.load(Ordering::Relaxed), 0, "another may run it");
    let first = plot.claim().unwrap().generation();
    until(|| shown.load(Ordering::Relaxed) == 1);

    // Another runner takes over, and this one learns so.
    let _heir = Runner::new(&home);
    assert!(plot.verify_generation(first).is_err());
    assert!(plot.next_job(first).is_err());
    // What it had asked for may still come.
    std::thread::sleep(Duration::from_millis(100));
    let before = shown.load(Ordering::Relaxed);
    office.asks("b", "/two");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(shown.load(Ordering::Relaxed), before, "it asks no more");
}

#[test]
fn a_mail_of_another_space_that_waits_too_long_is_given_up() {
    let (office, home) = (Office::new(), Cluster::new());
    let mut runner = Runner::new(&home);
    let _fetching = Fetching::start(&home, Space::of(&office), runner.running());
    office.asks("a", "/one");
    waits(&mut runner);
    office.cluster().pass(MAIL_LIFE + Duration::from_secs(1));
    until(|| office.kept("a").as_deref() == Some("ctx Expired"));
    until(|| home.is_empty());
    assert_eq!(runner.next(), None);
}

#[test]
fn an_answer_longer_than_its_space_takes_is_not_handed_back() {
    let (office, home) = (Office::new(), Cluster::new());
    let mut runner = Runner::new(&home);
    let space = Space {
        most: 200,
        ..Space::of(&office)
    };
    let _fetching = Fetching::start(&home, space, runner.running());
    office.asks("a", "/one");
    waits(&mut runner);
    let _asked = Office::does(&mut runner, &[b'x'; 200]);
    until(|| office.kept("a").as_deref() == Some("ctx TooLarge"));
    until(|| home.is_empty());
}

#[test]
fn a_courier_leaves_the_mails_of_other_spaces_alone() {
    // The daemon's own space has an app that asks it too.
    let (office, own) = (Office::new(), Office::new());
    let mut runner = Runner::new(own.cluster());
    let mut courier = own.courier();
    let fetching = Fetching::start(own.cluster(), Space::of(&office), runner.running());
    office.asks("a", "/there");
    waits(&mut runner);
    drop(fetching);
    own.asks("a", "/here");
    assert_eq!(own.round(&mut courier), Round::Moved);
    assert_eq!(Office::does(&mut runner, b"there"), asked("/there"));
    assert_eq!(Office::does(&mut runner, b"here"), asked("/here"));
    assert_eq!(own.round(&mut courier), Round::Moved);
    assert_eq!(own.kept("a").as_deref(), Some("ctx 201 here"));
    assert_eq!(own.round(&mut own.courier()), Round::Done);
    assert!(
        !own.cluster().is_empty(),
        "the other space was not told yet"
    );

    let _fetching = Fetching::start(own.cluster(), Space::of(&office), runner.running());
    until(|| office.kept("a").as_deref() == Some("ctx 201 there"));
    until(|| own.cluster().is_empty());
}
