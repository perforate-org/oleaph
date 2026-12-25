use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_shard::ShardState;
use oleaph_storage::{Command as Write, WriteBatch};
use parking_lot::Mutex;
use tempfile::TempDir;

use super::{Applier, Applying, Audience, QUEUED, Until};
use crate::checkpoint::{Height, Interval};
use crate::dag::Config;
use crate::dag::member::archive::Archive;
use crate::dag::member::consents::Consents;
use crate::dag::member::runner::{Due, Naming, Runner};
use crate::dag::member::{Holding, Ran};
use crate::fixture::{ingress, key, order, vouchers};
use crate::replica::{Depot, Ledger, Parted, Settled};
use crate::view::{Epoch, Time};

/// How long a test waits for a thread at most.
const PATIENCE: Duration = Duration::from_secs(30);

/// No height.
const NONE: [u64; 0] = [];

/// Tells, of each height, that it ran, and what it left at the key `k`.
#[derive(Debug)]
struct Told(Mutex<mpsc::Sender<(Height, Vec<u8>)>>);

impl Audience for Told {
    fn part(&self, _parted: &Parted) {}

    fn hear(&self, holding: &Holding, ran: &[Ran]) {
        assert!(matches!(ran[0].settled(), Settled::Applied(_)));
        let ledger = holding.ledger();
        let value = ledger.kv().get(b"k").unwrap().unwrap().to_vec();
        self.0.lock().send((ledger.height(), value)).unwrap();
    }
}

/// An applier of a ledger that keeps a state every so many heights, with
/// whoever hears what ran.
struct Stand {
    applier: Applier,
    heard: Receiver<(Height, Vec<u8>)>,
    dir: TempDir,
    handed: u8,
}

impl Stand {
    fn new(applying: Applying, every: u64) -> Self {
        let dir = TempDir::new().unwrap();
        let depot = Depot::open(dir.path().join("states")).unwrap();
        let ledger =
            Ledger::new(ShardState::default()).every(Interval::new(every.try_into().unwrap()));
        let config = Config::new(NodeId::new(1), key(1), vouchers(), Epoch::FIRST);
        let runner = Runner::new(
            ledger,
            Archive::new(depot, None),
            Consents::default(),
            config,
        );
        let (sender, heard) = mpsc::channel();
        let audience = Arc::new(Told(Mutex::new(sender)));
        let when = (applying, NodeId::new(1));
        let applier = Applier::new(when, Holding::new(runner), audience);
        Self {
            applier,
            heard,
            dir,
            handed: 0,
        }
    }

    /// Hands over the next height, which writes its number.
    fn hand(&mut self) -> io::Result<()> {
        let due = self.due();
        self.applier.hand(due)
    }

    /// The next height, which writes its number.
    fn due(&mut self) -> Due {
        self.handed = self.handed.saturating_add(1);
        let command = writing(self.handed);
        let time = Time::new(self.handed.into());
        Due::new(time, vec![command], Naming::Latest)
    }

    /// The next height that ran, as its audience heard.
    fn hear(&self) -> u8 {
        let (height, value) = self.heard.recv_timeout(PATIENCE).unwrap();
        assert_eq!(value, [u8::try_from(height.get()).unwrap()]);
        value[0]
    }

    /// The heights the consensus learns of when it asks so.
    fn learns(&mut self, until: Until) -> Vec<u64> {
        std::iter::from_fn(|| self.applier.next(until).unwrap())
            .map(|executed| executed.settling().height().get())
            .collect()
    }
}

/// A command that writes `number` at the key `k`.
fn writing(number: u8) -> Vec<u8> {
    let write = Write::Kv(WriteBatch::new().put("k", [number])).encode();
    let write = write.unwrap().payload().to_vec();
    order(&ingress(1_000_000_000, number, write))
}

/// Heights applied on a thread, which tells the receiver as it calls.
fn threaded(every: u64) -> (Stand, Receiver<()>) {
    let (sender, calls) = mpsc::channel();
    let wake = move || sender.send(()).unwrap();
    (Stand::new(Applying::Apart(Box::new(wake)), every), calls)
}

#[test]
fn a_height_runs_as_it_is_handed_over_when_applied_at_once() {
    let mut stand = Stand::new(Applying::AtOnce, 100);
    assert_eq!(stand.learns(Until::Committed), NONE);
    stand.hand().unwrap();
    assert_eq!(stand.learns(Until::Committed), [1]);
    assert_eq!(stand.hear(), 1);
    assert_eq!(stand.learns(Until::All), NONE, "it learned of it");
}

#[test]
fn deferred_heights_run_once_told_or_as_too_many_wait() {
    let mut stand = Stand::new(Applying::Deferred, 100);
    for _ in 0..QUEUED {
        stand.hand().unwrap();
    }
    assert_eq!(stand.learns(Until::Committed), NONE);
    assert!(stand.heard.try_recv().is_err(), "none ran");
    stand.hand().unwrap();
    stand.hand().unwrap();
    assert_eq!(
        [stand.hear(), stand.hear()],
        [1, 2],
        "no more than so many wait"
    );
    assert!(stand.heard.try_recv().is_err());
    assert_eq!(stand.learns(Until::Committed), [1, 2]);
    assert_eq!(stand.learns(Until::Told), (3..=18).collect::<Vec<u64>>());
    stand.hand().unwrap();
    assert_eq!(stand.learns(Until::All), [19]);
}

#[test]
fn a_thread_runs_the_heights_in_order_and_calls_once_until_it_is_asked() {
    let (mut stand, calls) = threaded(100);
    for _ in 0..3 {
        stand.hand().unwrap();
    }
    // Those who wait hear before the consensus asks.
    assert_eq!([stand.hear(), stand.hear(), stand.hear()], [1, 2, 3]);
    calls.recv_timeout(PATIENCE).unwrap();
    assert_eq!(stand.learns(Until::All), [1, 2, 3]);
    assert!(calls.try_recv().is_err(), "it was called already");
    // It asks without waiting, and is called for the next.
    assert_eq!(stand.learns(Until::Told), NONE);
    stand.hand().unwrap();
    stand.hand().unwrap();
    let mut learned = Vec::new();
    while learned.len() < 2 {
        calls.recv_timeout(PATIENCE).unwrap();
        learned.extend(stand.learns(Until::Told));
    }
    assert_eq!(learned, [4, 5]);
}

#[test]
fn the_consensus_can_learn_of_a_height_once_anyone_heard_of_it() {
    let (mut stand, _calls) = threaded(100);
    for height in 1..=50 {
        stand.hand().unwrap();
        assert_eq!(stand.hear(), height);
        assert_eq!(stand.learns(Until::Told), [u64::from(height)]);
    }
}

#[test]
fn a_thread_applies_what_it_holds_before_it_ends() {
    let (mut stand, _calls) = threaded(100);
    // Signed before, as that takes longer than to apply one.
    let heights: Vec<Due> = (0..QUEUED).map(|_| stand.due()).collect();
    for due in heights {
        stand.applier.hand(due).unwrap();
    }
    let Stand { applier, heard, .. } = stand;
    drop(applier);
    let ran: Vec<u64> = heard.try_iter().map(|(height, _)| height.get()).collect();
    assert_eq!(ran, (1..=16).collect::<Vec<u64>>());
}

#[test]
fn a_height_that_cannot_be_applied_is_the_last() {
    // The second is a checkpoint, whose state has nowhere to go.
    let (mut stand, _calls) = threaded(2);
    std::fs::remove_dir_all(stand.dir.path().join("states")).unwrap();
    for _ in 0..3 {
        // The thread may have stopped by the third.
        let _handed = stand.hand();
    }
    let first = stand.applier.next(Until::All).unwrap().unwrap();
    assert_eq!(first.settling().height(), Height::new(1));
    assert!(stand.applier.next(Until::All).is_err(), "the failure");
    assert_eq!(stand.hear(), 1);
    assert!(stand.heard.recv().is_err(), "nobody hears of more");
    // The thread stopped: it takes in no more than may wait.
    assert!((0..=QUEUED).any(|_| stand.hand().is_err()));
}

#[test]
fn when_heights_are_applied_says_which_it_is() {
    let each = [
        Applying::AtOnce,
        Applying::Deferred,
        Applying::Apart(Box::new(|| {})),
    ];
    assert_eq!(format!("{each:?}"), "[AtOnce, Deferred, Apart]");
}
