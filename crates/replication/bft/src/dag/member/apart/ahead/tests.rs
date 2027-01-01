use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_feed::Recorder;
use oleaph_shard::ShardState;
use oleaph_storage::{Call, Command};
use tempfile::TempDir;

use super::{Ahead, FAR, Foretold, HEAVY, WARM, Warmth};
use crate::checkpoint::Height;
use crate::dag::member::Holding;
use crate::dag::member::archive::Archive;
use crate::dag::member::consents::Consents;
use crate::dag::member::runner::{By, Due, Load, Naming, Rehearsing, Runner};
use crate::dag::{BlockId, Config, Subdag};
use crate::fixture::{key, tick, vouchers};
use crate::replica::fixture::{installed, runs, shop};
use crate::replica::{Depot, Ledger};
use crate::view::Time;

/// How long a test waits for a thread at most.
const PATIENCE: Duration = Duration::from_secs(30);

impl Ahead {
    /// Waits until the height `height` ran.
    pub(in crate::dag::member::apart) fn settle(&self, height: u64) {
        let mut plan = self.plan.lock();
        while plan.ran.back().map(|ran| ran.height()) != Some(Height::new(height)) {
            assert!(!self.moved.wait_for(&mut plan, PATIENCE).timed_out());
        }
    }

    /// Whether `load` is to run, or did.
    pub(in crate::dag::member::apart) fn knows(&self, load: &Load) -> bool {
        self.plan.lock().holds(load)
    }

    /// The heights that ran, each with its time.
    pub(in crate::dag::member::apart) fn ran_at(&self) -> Vec<(Height, Time)> {
        self.plan.lock().ran.iter().map(|ran| ran.at()).collect()
    }

    /// The heights that ran.
    fn ran(&self) -> Vec<u64> {
        let ran = self.ran_at().into_iter();
        ran.map(|(height, _)| height.get()).collect()
    }
}

/// A new ledger.
fn holding(dir: &TempDir) -> Holding {
    kept_by(Ledger::new(ShardState::default()), dir)
}

/// `ledger`, for a member that keeps its states in `dir`.
fn kept_by(ledger: Ledger, dir: &TempDir) -> Holding {
    let depot = Depot::open(dir.path().join("states")).unwrap();
    let config = Config::new(NodeId::new(1), key(1), vouchers());
    let archive = Archive::new(depot, None);
    let runner = Runner::new(ledger, archive, Consents::default(), config);
    Holding::new(runner, Recorder::at(PathBuf::new()))
}

/// The height `height`, whose one command, `tag`, nobody can read.
fn tagged(height: u64, tag: u8) -> Load {
    Load::new((Height::new(height), Time::new(height)), vec![vec![tag]])
}

fn load(height: u64) -> Load {
    tagged(height, 0)
}

/// The sub-DAG `leader` commits as the height `height`, if it is one.
fn subdag(leader: u8, height: impl Into<Option<u64>>) -> Subdag {
    let height = height.into().map(Height::new);
    Subdag::alone(BlockId::new([leader; 32]), height)
}

#[test]
fn a_shard_is_warm_until_many_heights_in_a_row_burned_little() {
    let mut warmth = Warmth::default();
    assert!(warmth.holds(), "nothing is known yet");
    for _ in 1..WARM {
        warmth.learn(HEAVY.saturating_sub(1));
    }
    assert!(warmth.holds());
    warmth.learn(0);
    assert!(!warmth.holds());
    warmth.learn(0);
    assert!(!warmth.holds());
    warmth.learn(HEAVY);
    for _ in 1..WARM {
        warmth.learn(0);
        assert!(warmth.holds());
    }
    warmth.learn(0);
    assert!(!warmth.holds());
}

#[test]
fn what_is_foretold_is_told_once_and_again_from_where_it_changes() {
    let mut foretold = Foretold::default();
    let none = foretold.learn(Height::ZERO, Vec::new());
    assert_eq!(none, None);
    // One that is no height runs nothing.
    let first = vec![subdag(1, 1), subdag(2, None), subdag(3, 2)];
    let first_told = foretold.learn(Height::ZERO, first.clone());
    let both = vec![subdag(1, 1), subdag(3, 2)];
    assert_eq!(first_told, Some((Height::new(1), both)));
    assert_eq!(foretold.learn(Height::ZERO, first), None, "nothing new");
    // The first was handed over: what follows it is as it was.
    let later = vec![subdag(3, 2), subdag(4, 3)];
    let after_one = foretold.learn(Height::new(1), later);
    assert_eq!(after_one, Some((Height::new(3), vec![subdag(4, 3)])));
    let otherwise = vec![subdag(5, 2), subdag(4, 3)];
    let from_two = foretold.learn(Height::new(1), otherwise.clone());
    assert_eq!(from_two, Some((Height::new(2), otherwise.clone())));
    // It foresees less than before: the rest is let go.
    let fewer = foretold.learn(Height::new(1), vec![subdag(5, 2)]);
    assert_eq!(fewer, Some((Height::new(3), Vec::new())));
    foretold.clear();
    let again = foretold.learn(Height::new(1), otherwise.clone());
    assert_eq!(again, Some((Height::new(2), otherwise)));
    // One it still foresees that was handed over is not to come.
    let gone = foretold.learn(Height::new(3), vec![subdag(4, 3)]);
    assert_eq!(gone, None);
}

#[test]
fn no_more_than_so_many_heights_are_foretold() {
    let many = (1..=20).map(|height| subdag(height, u64::from(height)));
    let told = Foretold::default().learn(Height::ZERO, many.collect());
    assert_eq!(told.map(|(_, fresh)| fresh.len()), Some(FAR));
}

#[test]
fn heights_run_ahead_in_order_from_the_ledgers_next() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(2), [load(2), load(3)]);
    ahead.run_all(&holding);
    assert_eq!(ahead.ran(), [0; 0], "the first is not known");
    ahead.expect(Height::new(1), [load(1), load(2), load(4)]);
    ahead.run_all(&holding);
    assert_eq!(ahead.ran(), [1, 2], "none without the one before it");
    assert_eq!(holding.height(), Height::ZERO, "the ledger stays");
    // Those before the ones that change hold still.
    ahead.expect(Height::new(2), [tagged(2, 1)]);
    assert_eq!(ahead.ran(), [1]);
    ahead.run_all(&holding);
    assert_eq!(ahead.ran(), [1, 2]);
    assert!(ahead.take(&load(1)).is_some_and(|ran| ran.is_of(&load(1))));
    let second = ahead.take(&tagged(2, 1)).unwrap();
    assert!(second.is_of(&tagged(2, 1)));
    assert!(ahead.take(&load(3)).is_none());
}

/// The next height that may run.
fn next(ahead: &Ahead) -> Option<Load> {
    let claim = ahead.claim(&mut ahead.plan.lock())?;
    Some(Load::clone(&claim.load))
}

#[test]
fn the_first_to_run_is_the_one_after_the_ledgers() {
    let ahead = Ahead::of(Height::new(7));
    ahead.expect(Height::new(8), [load(8)]);
    assert_eq!(next(&ahead), Some(load(8)));
}

#[test]
fn what_did_not_run_yet_changes_from_where_it_is_told_to() {
    let dir = TempDir::new().unwrap();
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), (1..=3).map(load));
    ahead.expect(Height::new(2), [tagged(2, 1), tagged(3, 1)]);
    ahead.run_all(&holding(&dir));
    assert_eq!(ahead.ran(), [1, 2, 3]);
    for same in [load(1), tagged(2, 1), tagged(3, 1)] {
        assert!(ahead.take(&same).is_some());
    }
}

#[test]
fn those_after_a_height_the_ledger_takes_first_run_ahead() {
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), (1..=3).map(load));
    assert!(ahead.take(&load(1)).is_none());
    assert_eq!(next(&ahead), None, "the ledger is not there yet");
    ahead.pass();
    assert_eq!(next(&ahead), Some(load(2)));
    assert_eq!(next(&ahead), None, "in order");
}

/// The next height runs on what the ledger lends while it is yet to be done
/// with the one before, and nobody copies the ledger for none.
#[test]
fn the_next_height_runs_on_what_the_ledger_lends() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let ahead = Ahead::of(Height::ZERO);
    let unasked = || -> Option<Rehearsing> { panic!("none is to run on it") };
    ahead.lend(unasked);
    assert!(ahead.take(&load(1)).is_none());
    ahead.expect(Height::new(3), [load(3)]);
    ahead.lend(unasked);
    ahead.expect(Height::new(2), [load(2), load(3)]);
    let first = Due::new(load(1), Naming::Latest);
    let lends = |_: By, runner: &Runner| {
        ahead.lend(|| runner.rehearsing());
        // It holds the ledger still: it would wait for a copy of its own.
        ahead.run_all(&holding);
        assert_eq!(ahead.ran(), [2, 3]);
        ahead.lend(unasked);
    };
    let _executed = holding.run(first, None, lends, |_parted| {}).unwrap();
    ahead.pass();
    for number in 2..=3 {
        let ran = ahead.take(&load(number)).unwrap();
        let due = Due::new(load(number), Naming::Latest);
        let executed = holding.run(due, Some(ran), |_by, _runner| {}, |_parted| {});
        assert_eq!(executed.unwrap().by(), By::Copy);
    }
    assert_eq!(holding.height(), Height::new(3));
}

/// The height `height`, in which each of the keys `name` numbers is added to
/// by a call.
fn adding(height: u8, name: &str) -> Load {
    let calls = (0..16).map(|number| {
        let key = format!("{name}-{number}").into_bytes();
        let args = vec![b"0".to_vec(), key.clone()];
        Command::Call(Call::app(shop(), b"adds".to_vec(), vec![key], args))
    });
    let block = tick(height.checked_mul(20).unwrap(), calls.collect());
    let orders: Vec<Vec<u8>> = block.commands().map(<[u8]>::to_vec).collect();
    Load::new((Height::new(u64::from(height)), Time::new(1)), orders)
}

/// The calls of the next height run while one does, and count if that is the
/// one that comes.
#[test]
fn a_height_runs_beside_the_calls_of_the_next() {
    let dir = TempDir::new().unwrap();
    let holding = kept_by(installed(), &dir);
    let all = |name: &str| (0..16).all(|number| runs(&format!("{name}-{number}")) == 1);
    let ahead = Ahead::of(Height::new(1));
    ahead.expect(Height::new(2), [adding(2, "one"), adding(3, "two")]);
    ahead.await_claim().unwrap().run(&holding);
    assert!(all("one"));
    // Nothing waits for those but their own height. On one core there is no
    // thread to run them in.
    while oleaph_hands::most().get() > 2 && !all("two") {
        thread::yield_now();
    }
    ahead.run_all(&holding);
    assert_eq!(ahead.ran(), [2, 3]);
    assert!(all("two"), "none ran again in its turn");
    // Another comes than the one whose calls ran.
    ahead.expect(Height::new(4), [adding(4, "three"), adding(5, "four")]);
    ahead.await_claim().unwrap().run(&holding);
    ahead.expect(Height::new(5), [adding(5, "five")]);
    ahead.run_all(&holding);
    assert!(all("five"));
}

/// Were it lent a copy while one runs, it would run it twice.
#[test]
fn the_ledger_lends_nothing_to_a_height_that_runs() {
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), [load(1), load(2)]);
    let _claim = ahead.await_claim().unwrap();
    ahead.lend(|| panic!("it runs"));
}

#[test]
fn what_was_committed_runs_ahead_as_what_was_foretold_does() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let ahead = Ahead::of(Height::ZERO);
    let coming = || -> Vec<Load> {
        let plan = ahead.plan.lock();
        plan.coming.iter().map(|load| Load::clone(load)).collect()
    };
    ahead.expect(Height::new(1), (1..=3).map(load));
    ahead.follow(&load(2));
    assert_eq!(coming(), [load(1), load(2), load(3)], "it was foretold");
    // What was foretold after another height does not hold.
    ahead.follow(&tagged(2, 1));
    assert_eq!(coming(), [load(1), tagged(2, 1)]);
    ahead.run_all(&holding);
    ahead.follow(&load(1));
    ahead.follow(&tagged(2, 1));
    ahead.follow(&load(3));
    assert_eq!(ahead.ran(), [1, 2], "they ran already");
    ahead.run_all(&holding);
    assert_eq!(ahead.ran(), [1, 2, 3]);
    // One that runs goes on.
    ahead.follow(&load(4));
    let claim = ahead.await_claim().unwrap();
    ahead.follow(&load(4));
    claim.run(&holding);
    assert_eq!(ahead.ran(), [1, 2, 3, 4]);
}

#[test]
fn a_height_committed_otherwise_lets_go_of_those_after_it() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), (1..=3).map(load));
    ahead.run_all(&holding);
    assert!(ahead.take(&tagged(1, 1)).is_none());
    assert_eq!(ahead.ran(), [0; 0]);
    // As does the ledger when it takes none.
    let other = Ahead::of(Height::ZERO);
    other.expect(Height::new(1), (1..=3).map(load));
    other.run_all(&holding);
    other.forget();
    assert_eq!(other.ran(), [0; 0]);
}

#[test]
fn a_height_the_ledger_takes_first_does_not_run_ahead() {
    let dir = TempDir::new().unwrap();
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), [load(1)]);
    assert!(ahead.take(&load(1)).is_none());
    ahead.run_all(&holding(&dir));
    assert_eq!(ahead.ran(), [0; 0]);
}

#[test]
fn whoever_takes_a_height_that_runs_waits_for_it() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), [load(1), load(2)]);
    let claim = ahead.await_claim().unwrap();
    assert!(ahead.claim(&mut ahead.plan.lock()).is_none(), "in order");
    let (sender, taken) = mpsc::channel();
    thread::scope(|scope| {
        let _taking = scope.spawn(|| sender.send(ahead.take(&load(1)).is_some()).unwrap());
        while ahead.plan.lock().taken < Height::new(1) {
            thread::yield_now();
        }
        assert!(taken.try_recv().is_err(), "it waits");
        claim.run(&holding);
        assert_eq!(taken.recv_timeout(PATIENCE), Ok(true));
    });
}

#[test]
fn nobody_waits_for_a_height_that_ended_without_running() {
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), [load(1)]);
    let claim = ahead.await_claim().unwrap();
    thread::scope(|scope| {
        let taking = scope.spawn(|| ahead.take(&load(1)).is_none());
        drop(claim);
        assert!(taking.join().unwrap());
    });
}

/// What is let go while a height runs does not count once it ran.
#[test]
fn a_height_let_go_as_it_runs_is_not_kept() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let lets_go: [fn(&Ahead); 3] = [
        |ahead| ahead.expect(Height::new(1), [tagged(1, 1)]),
        Ahead::forget,
        |ahead| ahead.restart(Height::ZERO),
    ];
    for let_go in lets_go {
        let ahead = Ahead::of(Height::ZERO);
        ahead.expect(Height::new(1), [load(1)]);
        let claim = ahead.await_claim().unwrap();
        let_go(&ahead);
        claim.run(&holding);
        assert_eq!(ahead.ran(), [0; 0]);
    }
    // One after the change does not go.
    let ahead = Ahead::of(Height::ZERO);
    ahead.expect(Height::new(1), [load(1)]);
    let claim = ahead.await_claim().unwrap();
    ahead.expect(Height::new(2), [load(2)]);
    claim.run(&holding);
    assert_eq!(ahead.ran(), [1]);
}

/// The ledger does not wait for a height that is not the one it takes. That
/// is asked on a thread of its own, so that this fails if it does wait.
#[test]
fn a_height_that_runs_otherwise_is_let_go() {
    let dir = TempDir::new().unwrap();
    let ahead = Arc::new(Ahead::of(Height::ZERO));
    ahead.expect(Height::new(1), [load(1)]);
    let claim = ahead.await_claim().unwrap();
    let (sender, taken) = mpsc::channel();
    let taking = Arc::clone(&ahead);
    let _detached = thread::spawn(move || sender.send(taking.take(&tagged(1, 1)).is_none()));
    assert_eq!(taken.recv_timeout(PATIENCE), Ok(true));
    claim.run(&holding(&dir));
    assert_eq!(ahead.ran(), [0; 0]);
}

#[test]
fn one_that_starts_again_goes_from_the_ledgers_height() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let ahead = Ahead::of(Height::new(7));
    ahead.expect(Height::new(8), [load(8)]);
    ahead.restart(Height::ZERO);
    ahead.run_all(&holding);
    assert_eq!(ahead.ran(), [0; 0]);
    ahead.expect(Height::new(1), [load(1)]);
    ahead.run_all(&holding);
    assert_eq!(ahead.ran(), [1]);
}

#[test]
fn a_thread_runs_what_comes_until_it_is_to_finish() {
    let dir = TempDir::new().unwrap();
    let holding = holding(&dir);
    let ahead = Arc::new(Ahead::of(Height::ZERO));
    let works = Arc::clone(&ahead);
    let worker = thread::spawn(move || works.work(&holding));
    ahead.expect(Height::new(1), [load(1)]);
    ahead.settle(1);
    ahead.expect(Height::new(2), [load(2)]);
    ahead.settle(2);
    // The next is known before the ledger is at the one before it.
    assert!(ahead.take(&load(1)).is_some());
    assert!(ahead.take(&load(2)).is_some());
    assert!(!worker.is_finished());
    ahead.finish(worker);
    assert_eq!(Arc::strong_count(&ahead), 1, "the thread ended");
}
