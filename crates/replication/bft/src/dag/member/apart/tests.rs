use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_feed::Recorder;
use oleaph_shard::ShardState;
use oleaph_storage::{Command as Write, WriteBatch};
use parking_lot::Mutex;
use tempfile::TempDir;

use super::{
    Ahead, Applier, Applying, Audience, CROWDED, Does, LATE, Nobody, QUEUED, Telling, Until,
};
use crate::checkpoint::{Height, Interval};
use crate::dag::member::archive::Archive;
use crate::dag::member::consents::Consents;
use crate::dag::member::runner::{By, Due, Load, Naming, Runner};
use crate::dag::member::{Holding, Ran};
use crate::dag::{Base, BlockId, Config, Making, Round, Slot, Standing, Subdag};
use crate::fixture::{change_to, ingress, key, order, vouchers};
use crate::order::Order;
use crate::replica::fixture::{TOLD, called, installed};
use crate::replica::{Annals, Birthmark, Births, Depot, Fate, Ledger, Parted, Settled, Terms};
use crate::view::{Rank, Time};

mod changes;

/// How long a test waits for a thread at most.
const PATIENCE: Duration = Duration::from_secs(30);

/// No height.
const NONE: [u64; 0] = [];

impl Applier {
    /// The heights that ran ahead and were not committed yet, each with its
    /// time.
    pub(in crate::dag::member) fn ran_ahead(&self) -> Vec<(Height, Time)> {
        self.ahead.as_deref().map(Ahead::ran_at).unwrap_or_default()
    }
}

/// Tells, of each height, that it ran, and what it left at the key `k`.
#[derive(Debug)]
struct Told(Mutex<mpsc::Sender<(Height, Vec<u8>)>>);

impl Audience for Told {
    fn part(&self, parted: &Parted) {
        parted.tell(Fate::Kept);
    }

    fn gather<'a>(&'a self, ran: &'a [Ran]) -> Telling<'a> {
        assert!(matches!(ran[0].settled(), Settled::Applied(_)));
        Box::new(|holding| {
            let ledger = holding.ledger();
            let value = ledger.kv().get(b"k").unwrap().unwrap().to_vec();
            self.0.lock().send((ledger.height(), value)).unwrap();
        })
    }
}

/// An applier of a ledger that keeps a state every so many heights, with
/// whoever hears what ran.
struct Stand {
    applier: Applier,
    heard: Receiver<(Height, Vec<u8>)>,
    dir: TempDir,
    handed: u8,
    /// The heights it made, each signed once.
    loads: BTreeMap<u8, Load>,
}

/// A ledger that keeps a state every so many heights, and where it does.
fn keeping(dir: &TempDir, every: u64) -> (Ledger, Depot) {
    let depot = Depot::open(dir.path().join("states")).unwrap();
    let ledger = Ledger::new(ShardState::default()).every(Interval::new(every.try_into().unwrap()));
    (ledger.housed(&depot.keys()).unwrap(), depot)
}

/// Who runs the heights of `ledger`, whose states `depot` keeps.
fn runner((ledger, depot): (Ledger, Depot)) -> Runner {
    let config = Config::new(NodeId::new(1), key(1), vouchers());
    let archive = Archive::new(depot, None);
    Runner::new(ledger, archive, Consents::default(), config)
}

impl Stand {
    fn new(applying: Applying, every: u64) -> Self {
        let dir = TempDir::new().unwrap();
        let runner = runner(keeping(&dir, every));
        let (sender, heard) = mpsc::channel();
        let audience = Arc::new(Told(Mutex::new(sender)));
        let when = (applying, NodeId::new(1));
        let applier = Applier::new(
            when,
            Holding::new(runner, Recorder::at(PathBuf::new())),
            audience,
        );
        Self {
            applier,
            heard,
            dir,
            handed: 0,
            loads: BTreeMap::new(),
        }
    }

    /// Hands over the next height, with where to start again from it.
    fn hand_based(&mut self) {
        let due = self.due();
        let base = Base::at(Height::new(self.handed.into()));
        let due = due.from(Some(base));
        self.applier.hand(due).unwrap();
    }

    /// Hands over the next height, which writes its number.
    fn hand(&mut self) -> io::Result<()> {
        let due = self.due();
        self.applier.hand(due)
    }

    /// The next height, which writes its number.
    fn due(&mut self) -> Due {
        self.handed = self.handed.saturating_add(1);
        Due::new(self.load(self.handed), Naming::Latest)
    }

    /// The height `number`, which writes its number.
    fn load(&mut self, number: u8) -> Load {
        let load = self.loads.entry(number);
        load.or_insert_with(|| load_of(number)).clone()
    }

    /// Foretells those from `from` to `to`.
    fn foretell_all(&mut self, from: u8, to: u8) {
        let loads: Vec<Load> = (from..=to).map(|number| self.load(number)).collect();
        self.foretell(from.into(), loads);
    }

    /// Foretells `loads`, from the height `from` on.
    fn foretell(&self, from: u64, loads: impl IntoIterator<Item = Load>) {
        let ahead = self.applier.ahead.as_deref().unwrap();
        ahead.expect(Height::new(from), loads);
        self.applier.rehearse();
    }

    /// What ran each of the heights the consensus learns of when it asks
    /// for all.
    fn ran_by(&mut self) -> Vec<By> {
        std::iter::from_fn(|| self.applier.next(Until::All).unwrap())
            .map(|executed| executed.by())
            .collect()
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

/// The height `number`, which writes its number, signed anew.
fn load_of(number: u8) -> Load {
    let at = (Height::new(number.into()), Time::new(number.into()));
    Load::new(at, vec![writing(number)])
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
fn a_member_makes_no_blocks_and_is_behind_while_many_heights_wait() {
    let (mut stand, _calls) = threaded(1_000);
    let mut said = Vec::new();
    // However soon they run, they count until the consensus learns of them.
    for _ in 0..=LATE {
        stand.hand().unwrap();
        said.push((stand.applier.turned(0), stand.applier.standing(0)));
    }
    assert_eq!(said[QUEUED - 1], (None, Standing::Abreast));
    assert_eq!(said[QUEUED], (Some(Making::Halts), Standing::Abreast));
    assert_eq!(said[LATE - 1], (None, Standing::Abreast));
    assert_eq!(said[LATE], (None, Standing::Behind));
    // Each time it learns of some it makes a block.
    let _first = stand.applier.next(Until::All).unwrap().unwrap();
    assert_eq!(stand.applier.turned(0), Some(Making::Once));
    assert_eq!(stand.applier.turned(0), None, "it may not have made it yet");
    let _second = stand.applier.next(Until::All).unwrap().unwrap();
    assert_eq!(stand.applier.turned(0), Some(Making::Once));
    let ran = stand.learns(Until::All).len();
    assert_eq!(ran, LATE - 1);
    let now = (stand.applier.turned(0), stand.applier.standing(0));
    assert_eq!(now, (Some(Making::Goes), Standing::Abreast));
    assert_eq!(stand.applier.turned(0), None);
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
    // The thread stopped, and soon takes in no more.
    let ended = |applier: &Applier| match &applier.does {
        Does::Worker(worker) => worker.thread.as_ref().unwrap().is_finished(),
        Does::Asker(_) => false,
    };
    while !ended(&stand.applier) {
        thread::yield_now();
    }
    assert!(stand.hand().is_err());
}

#[test]
fn a_height_that_ran_ahead_is_not_run_again() {
    let mut stand = Stand::new(Applying::Deferred, 100);
    stand.foretell_all(1, 3);
    for _ in 0..4 {
        stand.hand().unwrap();
    }
    assert_eq!(
        stand.ran_by(),
        [By::Copy, By::Copy, By::Copy, By::Ledger],
        "the last was not foretold"
    );
    assert_eq!([(); 4].map(|()| stand.hear()), [1, 2, 3, 4]);
}

#[test]
fn a_height_foretold_otherwise_runs_as_it_was_committed_and_so_do_those_after() {
    let mut stand = Stand::new(Applying::Deferred, 100);
    let other = Load::new((Height::new(2), Time::new(2)), vec![writing(9)]);
    let (first, third) = (stand.load(1), stand.load(3));
    stand.foretell(1, [first, other, third]);
    for _ in 0..3 {
        stand.hand().unwrap();
    }
    assert_eq!(stand.ran_by(), [By::Copy, By::Ledger, By::Ledger]);
    assert_eq!([(); 3].map(|()| stand.hear()), [1, 2, 3]);
}

#[test]
fn what_ran_ahead_of_a_state_that_was_kept_since_runs_again() {
    // The second height is one the ledger keeps a state at.
    let mut stand = Stand::new(Applying::Deferred, 2);
    stand.foretell_all(1, 4);
    for _ in 0..4 {
        stand.hand_based();
    }
    assert_eq!(
        stand.ran_by(),
        [By::Copy, By::Copy, By::Ledger, By::Ledger],
        "none is adopted that was copied before"
    );
    assert_eq!([(); 4].map(|()| stand.hear()), [1, 2, 3, 4]);
}

#[test]
fn a_thread_runs_ahead_what_another_then_takes() {
    let (mut stand, _calls) = threaded(100);
    stand.foretell_all(1, 8);
    let ahead = stand.applier.ahead.as_deref().unwrap();
    ahead.settle(8);
    for _ in 0..8 {
        stand.hand().unwrap();
    }
    assert_eq!(stand.ran_by(), [By::Copy; 8]);
    // One that is taken as it runs is waited for, or never started.
    for number in 9..=60 {
        stand.foretell_all(number, number);
        stand.hand().unwrap();
        assert_eq!(stand.ran_by().len(), 1);
    }
    assert_eq!([(); 60].map(|()| stand.hear()).last(), Some(&60));
}

/// A height that waits for many others runs ahead, though nobody foretold
/// it: but for one with a change.
#[test]
fn a_height_that_waits_for_many_runs_ahead() {
    let mut stand = Stand::new(Applying::Deferred, 100);
    let known = |at: &Stand| {
        let ahead = at.applier.ahead.as_deref().unwrap();
        let known = at.loads.values().filter(|load| ahead.knows(load));
        known.map(Load::height).collect::<Vec<_>>()
    };
    for _ in 0..CROWDED {
        stand.hand().unwrap();
    }
    assert_eq!(known(&stand), [], "it keeps up");
    stand.hand().unwrap();
    stand.hand().unwrap();
    assert_eq!(known(&stand), [5, 6].map(Height::new));
    let change = Order::Change(change_to(2, &[1, 2, 3, 4])).encode();
    let changing = Load::new((Height::new(7), Time::new(7)), vec![change]);
    let due = Due::new(changing.clone(), Naming::Latest);
    stand.applier.hand(due).unwrap();
    assert!(!stand.applier.ahead.as_deref().unwrap().knows(&changing));
}

#[test]
fn an_applier_that_starts_again_lets_go_of_what_was_foretold() {
    let mut stand = Stand::new(Applying::Deferred, 100);
    stand.foretell_all(1, 2);
    stand.applier.restart(Height::ZERO);
    stand.hand().unwrap();
    assert_eq!(stand.ran_by(), [By::Ledger]);
}

/// The leader block of the first slot of `round`.
fn leaders(round: u8) -> Vec<(Slot, BlockId)> {
    let slot = Slot::new(Round::new(round.into()), Rank::TOP);
    vec![(slot, BlockId::new([round; 32]))]
}

/// A sub-DAG that is the height `height`.
fn foreseen(height: u8) -> Subdag {
    let leader = BlockId::new([height; 32]);
    Subdag::alone(leader, Some(Height::new(height.into())))
}

#[test]
fn heights_are_foretold_as_the_consensus_foresees_them_but_for_a_change() {
    let mut stand = Stand::new(Applying::Deferred, 100);
    assert!(stand.applier.foretells(0), "at first");
    assert!(!stand.applier.foretells(1), "one waits");
    let change = Order::Change(change_to(2, &[1, 2, 3, 4])).encode();
    let height = |subdag: &Subdag| u8::try_from(subdag.height().unwrap().get()).unwrap();
    let loads = BTreeMap::from([1, 2, 4].map(|number| (number, stand.load(number))));
    let foresee = |_: &[_]| (1..=4).map(foreseen).collect();
    let leaders = (leaders(1), foresee);
    stand.applier.foretell(Height::ZERO, leaders, |subdag| {
        let load = loads.get(&height(subdag)).cloned();
        let at = (Height::new(3), Time::new(3));
        load.or_else(|| Some(Load::new(at, vec![change.clone()])))
    });
    for _ in 0..3 {
        stand.hand().unwrap();
    }
    assert_eq!(stand.ran_by(), [By::Copy, By::Copy, By::Ledger]);
    let ahead = stand.applier.ahead.as_deref().unwrap();
    assert!(ahead.take(&loads[&4]).is_none(), "nor any after it");
}

#[test]
fn heights_are_foreseen_again_once_the_leaders_change() {
    let mut stand = Stand::new(Applying::Deferred, 100);
    let asked = Cell::new(0);
    let foretell = |applier: &mut Applier, round| {
        let foresee = |_: &[_]| {
            asked.set(asked.get() + 1);
            Vec::new()
        };
        applier.foretell(Height::ZERO, (leaders(round), foresee), |_| None);
        asked.get()
    };
    let applier = &mut stand.applier;
    assert_eq!(
        [1, 1, 2, 2].map(|round| foretell(applier, round)),
        [1, 1, 2, 2]
    );
    applier.restart(Height::ZERO);
    assert_eq!(foretell(applier, 2), 3, "it forgot them");
}

#[test]
fn heights_applied_at_once_are_not_foretold() {
    let stand = Stand::new(Applying::AtOnce, 100);
    assert!(!stand.applier.foretells(0));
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

#[test]
fn a_height_tells_what_fuel_its_calls_burned() {
    let dir = TempDir::new().unwrap();
    let depot = Depot::open(dir.path().join("states")).unwrap();
    let config = Config::new(NodeId::new(1), key(1), vouchers());
    let archive = Archive::new(depot, None);
    let runner = Runner::new(installed(), archive, Consents::default(), config);
    let holding = Holding::new(runner, Recorder::at(PathBuf::new()));
    let burned = |fuels: &[&str]| {
        let calls = fuels.iter().zip(1..).map(|(fuel, nonce)| {
            let call = called("tells", fuel).encode().unwrap();
            order(&ingress(100, nonce, call.payload().to_vec()))
        });
        let at = (holding.height().next().unwrap(), Time::new(1));
        let due = Due::new(Load::new(at, calls), Naming::Latest);
        holding
            .run(due, None, |_by, _runner| {}, |_parted| {})
            .unwrap()
            .burned()
    };
    assert_eq!(burned(&["7", "5"]), 12 + 2 * TOLD);
    assert_eq!(burned(&[]), 0);
}

#[test]
fn a_height_is_as_long_as_its_commands() {
    let at = (Height::new(1), Time::new(1));
    let load = Load::new(at, vec![vec![0; 300], vec![0; 42]]);
    assert_eq!(load.size(), 342);
    assert_eq!(Load::new(at, Vec::<Vec<u8>>::new()).size(), 0);
}

/// A simulation goes alike each time only if a member does not go on by how
/// fast the disk is.
#[test]
fn a_member_told_to_wait_goes_on_once_the_state_before_is_on_disk() {
    let dir = TempDir::new().unwrap();
    let (mut ledger, mut depot) = keeping(&dir, 1);
    let (mark, birth) = Birthmark::new();
    let mut births = Births::default();
    births.add(birth);
    let state = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
    depot.keep(state.after(births)).unwrap();
    let holding = Holding::new(runner((ledger, depot)), Recorder::at(PathBuf::new()));
    holding.wait();
    let mut applier = Applier::new(
        (Applying::AtOnce, NodeId::new(1)),
        holding,
        Arc::new(Nobody),
    );
    let (went_on, goes_on) = mpsc::channel();
    let writes = thread::spawn(move || {
        let was_early = goes_on.recv_timeout(Duration::from_millis(200)).is_ok();
        mark.tell(Fate::Kept);
        was_early
    });
    let due = Due::new(load_of(1), Naming::Latest);
    applier
        .hand(due.from(Some(Base::at(Height::new(1)))))
        .unwrap();
    assert!(applier.next(Until::Committed).unwrap().is_some());
    // Nobody listens any more if it waited.
    let _gone = went_on.send(());
    assert!(!writes.join().unwrap(), "it went on before");
}

#[test]
fn a_shard_that_nobody_starts_keeps_no_state_waiting() {
    let shard = ShardState::default().into_medium();
    let (handed, birth) = Parted::new(shard, Terms::first()).handed();
    let mut births = Births::default();
    births.add(birth);
    Nobody.part(&handed);
    let (told, tells) = mpsc::channel();
    let waiting = thread::spawn(move || told.send(births.wait().is_ok()));
    let waited = tells.recv_timeout(Duration::from_secs(20));
    assert_eq!(waited, Ok(true));
    waiting.join().unwrap().unwrap();
}
