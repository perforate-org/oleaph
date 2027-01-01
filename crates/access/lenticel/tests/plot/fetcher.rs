//! Apps of another space that ask something of a daemon, and what carries
//! that.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use lenticel_core::PlotStore as _;
use oleaph_client::{Error, MailPlace};
use oleaph_codec::Reader;
use oleaph_lenticel::{Fetcher, Round, Running, Senders};
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Command, Dispatch, MAIL_LIFE, Mailed, Outcome};
use tokio::runtime::{Builder, Runtime};
use tokio::time::{advance, timeout};

use super::courier::{Office, asked};
use super::mailbox::{Mailboxes as _, Runner};
use super::{Cluster, OneShard};

/// How long a shard waits for a mail to tell of, most of the time.
const AWHILE: Duration = Duration::from_millis(600);

/// The space of the apps, as a runner of the daemon reaches it.
#[derive(Debug, Clone)]
struct Space {
    shard: Arc<OneShard>,
    /// How many of the next answers reach it, but nobody says so.
    unheard: Arc<AtomicU64>,
    /// The most bytes an answer may take.
    most: usize,
    /// How long it waits for a mail to tell of.
    waits: Duration,
    /// How often it was asked for mails.
    asked: Arc<AtomicUsize>,
    /// How many mails it told of.
    shown: Arc<AtomicUsize>,
}

impl Space {
    fn of(office: &Office) -> Self {
        Self {
            shard: Arc::clone(&office.cluster().shard),
            unheard: Arc::default(),
            most: usize::MAX,
            waits: AWHILE,
            asked: Arc::default(),
            shown: Arc::default(),
        }
    }

    fn after(&self, after: Option<MailPlace>) -> Vec<(MailPlace, Dispatch)> {
        let state = &self.shard.state.lock().0;
        let ids = state.outbox().map(|(id, _)| id);
        let past = |last, id| matches!(last, MailPlace::Outcall(last) if id > last);
        let ids = ids.filter(|id| after.is_none_or(|last| past(last, *id)));
        let mails = ids.take(2).map(|id| {
            let shown = state.dispatched(id).unwrap();
            (
                MailPlace::Outcall(id),
                Dispatch::decode(&mut Reader::new(&shown)).unwrap(),
            )
        });
        mails.collect()
    }
}

impl Senders for Space {
    fn shards(&self) -> Vec<ShardId> {
        vec![ShardId::FIRST]
    }

    async fn mails(&self, _: ShardId, after: Option<MailPlace>) -> Vec<(MailPlace, Dispatch)> {
        let _times = self.asked.fetch_add(1, Ordering::Relaxed);
        let shown = self.after(after);
        let mails = if shown.is_empty() {
            let _late = timeout(self.waits, pending::<()>()).await;
            self.after(after)
        } else {
            shown
        };
        let _before = self.shown.fetch_add(mails.len(), Ordering::Relaxed);
        mails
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
        if OneShard::took_one(&self.unheard) {
            Err(Error::Uncertain)
        } else {
            Ok(())
        }
    }
}

/// A fetcher at work, on a clock of its own that the test moves, until this is
/// dropped.
struct Fetching(Runtime);

impl Fetching {
    /// Fetches what `space` asks of the daemon `bot` of `home`, while it is
    /// `running`.
    fn start(home: &Cluster, space: Space, running: Running) -> Self {
        let mut clock = Builder::new_current_thread();
        let runtime = clock.enable_time().start_paused(true).build().unwrap();
        let fetcher = Fetcher::new(home.mailbox("bot"), "ledger", space);
        let _task = runtime.spawn(fetcher.run(running));
        Self(runtime)
    }

    /// Lets it go on for a tenth of a second, and as far as it gets then.
    fn goes_on(&self) {
        self.0.block_on(async {
            advance(Duration::from_millis(100)).await;
            for _ in 0..200 {
                tokio::task::yield_now().await;
            }
        });
    }

    /// Lets it go on until `held`, which takes some seconds at most.
    fn until(&self, mut held: impl FnMut() -> bool) {
        let came = (0..100).any(|_| {
            let holds = held();
            if !holds {
                self.goes_on();
            }
            holds
        });
        assert!(came, "it never came");
    }

    /// Lets it go on until `runner` has a job.
    fn brings(&self, runner: &mut Runner) {
        self.until(|| runner.next().is_some());
    }
}

#[test]
fn an_app_of_another_space_gets_the_answer_of_a_daemon() {
    let (office, home) = (Office::new(), Cluster::new());
    let mut runner = Runner::new(&home);
    let fetching = Fetching::start(&home, Space::of(&office), runner.running());
    let paths = ["/1", "/2", "/3", "/4", "/5"];
    for path in paths {
        office.asks("a", path);
    }
    for path in paths {
        fetching.brings(&mut runner);
        assert_eq!(Office::does(&mut runner, path.as_bytes()), asked(path));
        let told = format!("ctx 201 {path}");
        fetching.until(|| office.kept("a").as_deref() == Some(&told));
    }
    fetching.until(|| home.is_empty());
    assert!(office.awaited().is_empty());
    assert_eq!(runner.next(), None, "each came once");
}

#[test]
fn a_mail_whose_answer_was_told_is_not_done_again_though_the_power_goes() {
    let (office, home) = (Office::new(), Cluster::new());
    office.asks("a", "/one");
    let mut runner = Runner::new(&home);
    let fetching = Fetching::start(&home, Space::of(&office), runner.running());
    fetching.brings(&mut runner);
    assert_eq!(Office::does(&mut runner, b"1"), asked("/one"));
    fetching.until(|| office.kept("a").is_some());
    drop(fetching);
    home.shard.lose_power();
    assert_eq!(Runner::new(&home).next(), None, "the end is on the disks");
}

//= docs/daemons.md#requests-from-a-bft-space
//# the same promises hold
#[test]
fn a_runner_goes_on_wherever_one_stopped() {
    let (office, home) = (Office::new(), Cluster::new());
    office.asks("a", "/one");
    office.asks("b", "/two");
    let space = Space::of(&office);
    let mut first = Runner::new(&home);
    let fetching = Fetching::start(&home, space.clone(), first.running());
    fetching.brings(&mut first);
    drop(fetching);
    // It did one and died, before the app was told.
    assert_eq!(Office::does(&mut first, b"1"), asked("/one"));
    assert_eq!(office.kept("a"), None);

    space.unheard.store(2, Ordering::Relaxed);
    let mut second = Runner::new(&home);
    let again = Fetching::start(&home, space, second.running());
    again.until(|| office.kept("a").as_deref() == Some("ctx 201 1"));
    again.brings(&mut second);
    assert_eq!(Office::does(&mut second, b"2"), asked("/two"));
    again.until(|| office.kept("b").as_deref() == Some("ctx 201 2"));
    again.until(|| home.is_empty());
    assert_eq!(second.next(), None, "each came once");
}

#[test]
fn only_a_runner_that_runs_the_daemon_fetches() {
    let (office, home) = (Office::new(), Cluster::new());
    office.asks("a", "/one");
    let space = Space::of(&office);
    let shown = Arc::clone(&space.shown);
    let mut plot = home.plot("bot");
    let fetching = Fetching::start(&home, space, plot.running());
    (0..20).for_each(|_| fetching.goes_on());
    assert_eq!(shown.load(Ordering::Relaxed), 0, "another may run it");
    let first = plot.claim().unwrap().generation();
    fetching.until(|| shown.load(Ordering::Relaxed) == 1);

    // Another runner takes over, and this one learns so.
    let _heir = Runner::new(&home);
    assert!(plot.verify_generation(first).is_err());
    assert!(plot.next_job(first).is_err());
    office.asks("b", "/two");
    (0..20).for_each(|_| fetching.goes_on());
    assert_eq!(shown.load(Ordering::Relaxed), 1, "it asks no more");
}

#[test]
fn a_mail_of_another_space_that_waits_too_long_is_given_up() {
    let (office, home) = (Office::new(), Cluster::new());
    let mut runner = Runner::new(&home);
    let fetching = Fetching::start(&home, Space::of(&office), runner.running());
    office.asks("a", "/one");
    fetching.brings(&mut runner);
    home.pass(MAIL_LIFE + Duration::from_secs(1));
    fetching.until(|| office.kept("a").as_deref() == Some("ctx Expired"));
    fetching.until(|| home.is_empty());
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
    let fetching = Fetching::start(&home, space, runner.running());
    office.asks("a", "/one");
    fetching.brings(&mut runner);
    let _asked = Office::does(&mut runner, &[b'x'; 200]);
    fetching.until(|| office.kept("a").as_deref() == Some("ctx TooLarge"));
    fetching.until(|| home.is_empty());
}

#[test]
fn a_courier_leaves_the_mails_of_other_spaces_alone() {
    // The daemon's own space has an app that asks it too.
    let (office, own) = (Office::new(), Office::new());
    let mut runner = Runner::new(own.cluster());
    let mut courier = own.courier();
    let fetching = Fetching::start(own.cluster(), Space::of(&office), runner.running());
    office.asks("a", "/there");
    fetching.brings(&mut runner);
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

    let again = Fetching::start(own.cluster(), Space::of(&office), runner.running());
    again.until(|| office.kept("a").as_deref() == Some("ctx 201 there"));
    again.until(|| own.cluster().is_empty());
}

#[test]
fn an_answer_is_handed_back_as_soon_as_the_daemon_gave_it() {
    let (office, home) = (Office::new(), Cluster::new());
    let mut runner = Runner::new(&home);
    let fetching = Fetching::start(&home, Space::of(&office), runner.running());
    for path in ["/1", "/2", "/3"] {
        office.asks("a", path);
        fetching.brings(&mut runner);
        assert_eq!(Office::does(&mut runner, path.as_bytes()), asked(path));
        fetching.goes_on();
        let told = format!("ctx 201 {path}");
        assert_eq!(office.kept("a"), Some(told), "at once");
    }
}

#[test]
fn a_shard_is_asked_again_at_once_unless_it_answers_nothing_too_soon() {
    let (office, home) = (Office::new(), Cluster::new());
    for path in ["/1", "/2", "/3", "/4", "/5"] {
        office.asks("a", path);
    }
    let runner = Runner::new(&home);
    // As one that cannot be reached does.
    let space = Space {
        waits: Duration::from_millis(1),
        ..Space::of(&office)
    };
    let (times, shown) = (Arc::clone(&space.asked), Arc::clone(&space.shown));
    let fetching = Fetching::start(&home, space, runner.running());
    fetching.goes_on();
    assert_eq!(shown.load(Ordering::Relaxed), 5, "it showed two at a time");
    (0..20).for_each(|_| fetching.goes_on());
    let often = times.load(Ordering::Relaxed);
    assert!((4..=7).contains(&often), "once a second, not {often} times");
}

#[test]
fn a_shard_that_has_no_mail_for_a_while_is_asked_again_at_once() {
    let (office, home) = (Office::new(), Cluster::new());
    let runner = Runner::new(&home);
    let space = Space {
        waits: Duration::from_millis(500),
        ..Space::of(&office)
    };
    let times = Arc::clone(&space.asked);
    let fetching = Fetching::start(&home, space, runner.running());
    (0..31).for_each(|_| fetching.goes_on());
    let often = times.load(Ordering::Relaxed);
    assert!(
        (6..=8).contains(&often),
        "twice a second, not {often} times"
    );
}

#[test]
fn an_answer_that_a_space_has_is_forgotten_though_nobody_heard_so() {
    let (office, home) = (Office::new(), Cluster::new());
    let mut runner = Runner::new(&home);
    let space = Space::of(&office);
    let unheard = Arc::clone(&space.unheard);
    let first = Fetching::start(&home, space.clone(), runner.running());
    unheard.store(u64::MAX, Ordering::Relaxed);
    for (key, path) in [("a", "/one"), ("b", "/two")] {
        office.asks(key, path);
        first.brings(&mut runner);
        assert_eq!(Office::does(&mut runner, b"1"), asked(path));
        first.until(|| office.kept(key).as_deref() == Some("ctx 201 1"));
    }
    drop(first);
    assert!(!home.is_empty(), "nobody heard that the app has it");
    assert!(office.awaited().is_empty(), "nothing is to be fetched");

    // It hears of the one, and has to tell the other once more.
    unheard.store(1, Ordering::Relaxed);
    let second = Fetching::start(&home, space, runner.running());
    second.until(|| home.is_empty());
    assert_eq!(unheard.load(Ordering::Relaxed), 0, "it told again");
    second.goes_on();
    let calls = || home.shard.asked.load(Ordering::Relaxed);
    let before = calls();
    (0..20).for_each(|_| second.goes_on());
    assert_eq!(calls(), before, "there is nothing left to look for");
}
