use crate::dag::{Depth, Standing};
use std::collections::{BTreeSet, VecDeque};
use std::num::NonZeroU64;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use oleaph_allowance::Allowance;
use oleaph_consensus::NodeId;
use oleaph_shard::ShardState;
use oleaph_storage::{Command as Write, Span, WriteBatch};
use oleaph_wal::Options;
use parking_lot::Mutex;
use tempfile::TempDir;

use super::apart::Nobody;
use super::apart::Telling;
use super::runner::Load;
use super::{
    Applying, Attesting, Audience, BLOCKS, Done, Handover, Member, Ran, Restart, Settling, Told,
    Voter,
};
use crate::checkpoint::{Height, Interval, Part, Succession};
use crate::committee::Domain;
use crate::dag::Certificate;
use crate::dag::Scores;
use crate::dag::sync::{BURST, Namer, Supply, Transfer, Waits};
use crate::dag::{
    Applied, Base, Block, BlockId, Closing, Command, Config, Message, Parcel, Round, Vertex, Wait,
};
use crate::dag::{Stated, Weight};
use crate::fixture::{
    change_in, change_to, closed_at, closed_in, closed_to, ingress, key, keyring, order, vouchers,
};
use crate::order::Order;
use crate::rejection::Rejection;
use crate::replica::{Claim, Fate, KeysIn, Ledger, Parted, Settled, Slack};
use crate::view::{Epoch, Time};
use oleaph_codec::Reader;
use oleaph_crypto::merkle::Digest;

mod change;
mod changes;
mod draws;
mod presence;
mod record;
mod settle;

/// How many bytes of heights each member's trail holds: a few.
const TRAIL: u64 = 60_000;

const BEAT: Duration = Duration::from_nanos(8);

/// The committee of the fixture, each member with a journal of its own,
/// and the messages on their way.
struct Table {
    dirs: Vec<TempDir>,
    members: Vec<Member>,
    flights: VecDeque<(NodeId, NodeId, Message)>,
    /// The members no message reaches.
    cut: Vec<u64>,
    /// Which messages reach no member.
    drops: fn(&Message) -> bool,
    /// The ledgers the members applied: each height and its root.
    ledgers: Vec<Applied>,
    /// The heights of the ledgers each member's blocks say it and
    /// all applied, in order.
    pins: Vec<Vec<u64>>,
    /// The messages that reached no member.
    lost: Vec<(NodeId, NodeId, Message)>,
    /// The round each member waits for the leaders of.
    timers: Vec<Option<Round>>,
    /// The highest ledger each member got a certificate of.
    certified: Vec<Option<Height>>,
    /// The certificates the members got.
    words: Vec<Certificate>,
    /// The height each member's ledger moved on to with a state it
    /// took from the others.
    leapt: Vec<Option<Height>>,
    /// The epoch each member saw the shard go on to.
    succeeded: Vec<Option<Epoch>>,
    settled: Vec<Vec<Settling>>,
    /// The heights the first member ran before it committed them, each
    /// with its time.
    ahead: BTreeSet<(Height, Time)>,
    clock: u64,
    /// What makes a member's configuration of the plain one.
    shape: fn(Config) -> Config,
    /// When the members apply the heights they commit.
    when: When,
}

/// When the members of a table apply the heights they commit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum When {
    /// As they commit them.
    #[default]
    AtOnce,
    /// Apart from their consensus: only every so many messages, or once no
    /// message is on its way.
    Apart,
}

impl When {
    /// Both.
    pub(super) const EACH: [Self; 2] = [Self::AtOnce, Self::Apart];

    /// Whether members apply what they committed once `carried` messages
    /// reached them.
    pub(super) const fn applies(self, carried: u32) -> bool {
        matches!(self, Self::Apart) && carried.is_multiple_of(40)
    }

    pub(super) fn applying(self) -> Applying {
        match self {
            Self::AtOnce => Applying::AtOnce,
            Self::Apart => Applying::Deferred,
        }
    }
}

fn open(dir: &TempDir, node: u64, ledger: &Ledger, shape: fn(Config) -> Config) -> Member {
    let config = Config::new(NodeId::new(node), key(node), vouchers());
    let config = shape(config);
    let voter = Voter::new(config, keyring(dir.path(), node));
    let member = Restart::new(dir.path(), &Options::default(), voter, ledger)
        .and_then(|restart| restart.member(BEAT));
    member.unwrap().trailing(TRAIL).waiting()
}

impl Member {
    /// The height of the state it settled on.
    fn settled(&self) -> Option<Height> {
        let offered = self.lending.offered();
        offered.map(|offered| offered.whole().height())
    }
}

/// `member`, which applies the heights it commits `when` it says.
fn seated(member: Member, when: When) -> Member {
    member.applying(when.applying(), Arc::new(Nobody))
}

/// The configuration as it is.
const fn plain(config: Config) -> Config {
    config
}

fn unwritten() -> Ledger {
    Ledger::new(ShardState::default())
}

/// What the member at `seat` holds at `key`.
fn read(table: &Table, seat: usize, key: &str) -> Option<Vec<u8>> {
    let read = |ledger: &Ledger| {
        ledger
            .kv()
            .get(key.as_bytes())
            .unwrap()
            .map(|value| value.to_vec())
    };
    read(&table.members[seat].holding().ledger())
}

/// The block that `message` shows its member, which its sender just made.
fn shown((_, message): &(NodeId, Message)) -> Option<Vertex> {
    let Message::Lean(lean) = message else {
        return None;
    };
    Some(lean.vertex().clone())
}

/// The signed order that puts `value` at `key`, the client's `nonce`th.
fn put(nonce: u8, key: &str, value: &[u8]) -> Vec<u8> {
    let command = Write::Kv(WriteBatch::new().put(key, value)).encode();
    let command = command.unwrap().payload().to_vec();
    order(&ingress(1_000_000_000, nonce, command))
}

impl Table {
    fn new() -> Self {
        Self::of(unwritten)
    }

    /// The members, each with the ledger `ledger` makes.
    fn of(ledger: fn() -> Ledger) -> Self {
        Self::shaped(ledger, plain)
    }

    /// The members, each with the ledger `ledger` makes and the
    /// configuration `shape` makes of the plain one.
    fn shaped(ledger: fn() -> Ledger, shape: fn(Config) -> Config) -> Self {
        Self::when(ledger, shape, When::AtOnce)
    }

    /// As [`Table::shaped`], with members that apply the heights they
    /// commit `when` it says.
    fn when(ledger: fn() -> Ledger, shape: fn(Config) -> Config, when: When) -> Self {
        let dirs: Vec<TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
        let members = (1..)
            .zip(&dirs)
            .map(|(node, dir)| seated(open(dir, node, &ledger(), shape), when))
            .collect();
        let mut table = Self {
            dirs,
            members,
            flights: VecDeque::new(),
            cut: Vec::new(),
            drops: |_| false,
            ledgers: vec![Applied::NONE],
            pins: vec![Vec::new(); 4],
            lost: Vec::new(),
            timers: vec![None; 4],
            certified: vec![None; 4],
            words: Vec::new(),
            leapt: vec![None; 4],
            succeeded: vec![None; 4],
            settled: vec![Vec::new(); 4],
            ahead: BTreeSet::new(),
            shape,
            when,
            clock: 0,
        };
        for seat in 0..4 {
            table.tell(seat, Told::Start);
        }
        table.check();
        table
    }

    /// Has the members ask one another whether they went on, and answer:
    /// nothing else that is on its way arrives.
    fn check(&mut self) {
        for seat in 0..self.members.len() {
            let mut done = Done::default();
            self.members[seat].inquire(&mut done).unwrap();
            self.took(seat, &done);
        }
        for member in &mut self.members {
            member.staying.beat();
        }
        while let Some(at) = self.flights.iter().position(|(_, _, sent)| checks(sent)) {
            let (from, to, message) = self.flights.remove(at).unwrap();
            self.hand(from, to, message);
        }
    }

    fn now(&mut self) -> Time {
        self.clock = self.clock.saturating_add(1);
        Time::new(self.clock)
    }

    fn tell(&mut self, seat: usize, told: Told) {
        let now = self.now();
        let done = self.members[seat].handle(now, told).unwrap();
        self.took(seat, &done);
        self.ahead.extend(self.members[0].applier.ran_ahead());
    }

    fn took(&mut self, seat: usize, done: &Done) {
        let from = self.members[seat].node();
        let sends = done.sends().iter().cloned();
        self.flights
            .extend(sends.map(|(to, message)| (from, to, message)));
        let handed = done.handouts().iter();
        let handed = handed.filter_map(|handout| Some((from, handout.to(), handout.make()?)));
        self.flights.extend(handed);
        self.settled[seat].extend(done.settled().iter().cloned());
        self.ledgers.push(self.members[seat].applied());
        // A member's blocks say it applied a ledger it did apply.
        let blocks: Vec<Vertex> = done.sends().iter().filter_map(shown).collect();
        let own = blocks.iter().map(Vertex::header);
        for header in own.filter(|header| header.author() == from) {
            assert!(self.ledgers.contains(&header.attested().latest()));
            let pinned = header.attested().into_iter().last().unwrap();
            assert!(self.ledgers.contains(&pinned));
            self.pins[seat].push(pinned.height().get());
            self.pins[seat].dedup();
        }
        self.timers[seat] = done.timer().map(Wait::round).or(self.timers[seat]);
        let certified = done
            .certified()
            .of(Weight::OneHonest)
            .map(|certificate| certificate.applied().height());
        self.certified[seat] = self.certified[seat].max(certified);
        self.words
            .extend(done.certified().of(Weight::Quorum).cloned());
        self.leapt[seat] = done.leapt().or(self.leapt[seat]);
        if done.leapt().is_some() && done.succeeded().is_none() {
            // It does not wait to be sent what comes after the state.
            let asks = |(_, sent): &&(NodeId, Message)| matches!(sent, Message::More(..));
            let asked = done.sends().iter().filter(asks).count();
            assert_eq!(asked, self.members[seat].others.len());
        }
        self.succeeded[seat] = done.succeeded().or(self.succeeded[seat]);
    }

    /// Carries the messages until none is on its way, and every member
    /// applied all it committed.
    fn carry(&mut self) {
        let mut rounds = 0_u32;
        self.deliver();
        while self.when == When::Apart && self.apply() {
            rounds = rounds.saturating_add(1);
            assert!(rounds < 50, "the members never rest");
            self.deliver();
        }
    }

    /// Has each member that applies apart apply what it committed, and says
    /// whether that moved a ledger or sent anything.
    fn apply(&mut self) -> bool {
        let before: Vec<Height> = self.members.iter().map(Member::height).collect();
        for seat in 0..self.members.len() {
            self.tell(seat, Told::Applied);
        }
        let after = self.members.iter().map(Member::height);
        !self.flights.is_empty() || !after.eq(before)
    }

    /// Carries the messages until none is on its way.
    fn deliver(&mut self) {
        let mut carried = 0_u32;
        while let Some((from, to, message)) = self.flights.pop_front() {
            carried = carried.saturating_add(1);
            assert!(carried < 1_500, "the members never rest");
            self.hand(from, to, message);
            if self.when.applies(carried) {
                let _moved = self.apply();
            }
        }
    }

    /// Hands the member `to` the `message` of `from`, unless one of
    /// the two is cut off.
    fn hand(&mut self, from: NodeId, to: NodeId, message: Message) {
        let seat = usize::try_from(to.get()).unwrap().saturating_sub(1);
        let cut = self.cut.contains(&from.get()) || self.cut.contains(&to.get());
        // A node not at the table yet hears nothing.
        if cut || (self.drops)(&message) || seat >= self.members.len() {
            self.lost.push((from, to, message));
            return;
        }
        self.tell(seat, Told::Heard(from, message));
    }

    /// Seats a fifth node at the table, one the committee does not
    /// hold, with no ledger and no journal.
    fn join(&mut self) {
        let dir = tempfile::tempdir().unwrap();
        let member = open(&dir, 5, &unwritten(), self.shape);
        self.members.push(seated(member, self.when));
        self.dirs.push(dir);
        self.pins.push(Vec::new());
        self.timers.push(None);
        self.certified.push(None);
        self.leapt.push(None);
        self.succeeded.push(None);
        self.settled.push(Vec::new());
        self.tell(4, Told::Start);
        self.check();
    }

    /// Has each member say what it holds.
    fn say(&mut self) {
        self.check();
        for seat in 0..self.members.len() {
            let from = self.members[seat].node();
            let said = self.members[seat].says().into_iter();
            let said = said.map(|(to, message)| (from, to, message));
            self.flights.extend(said);
        }
        self.carry();
    }

    /// Has each member at `seats` that waits for the leaders of a
    /// round wait no longer, in as many rounds as one leads on end.
    fn expire(&mut self, seats: &[usize]) {
        for _ in 0..3 {
            let waited = |seat: usize| Some((seat, self.timers[seat].take()?));
            let waited: Vec<(usize, Round)> = seats.iter().copied().filter_map(waited).collect();
            for (seat, round) in waited {
                self.tell(seat, Told::Expired(round));
            }
            self.carry();
        }
    }

    /// Stops the member at `seat`, which starts again with its journal
    /// and with the ledger `kept` makes of the one it had.
    fn restart(&mut self, seat: usize, kept: fn(Ledger) -> Ledger) {
        let node = self.members[seat].node().get();
        let spare = tempfile::tempdir().unwrap();
        let spare = open(&spare, node, &unwritten(), self.shape);
        let ledger = std::mem::replace(&mut self.members[seat], spare).stop();
        let member = open(&self.dirs[seat], node, &kept(ledger), self.shape);
        self.members[seat] = seated(member, self.when);
        self.tell(seat, Told::Start);
        self.check();
    }

    fn submit(&mut self, seat: usize, bytes: Vec<u8>) {
        self.tell(seat, Told::given(Command::new(bytes).unwrap()));
    }

    /// The height and the root of the ledger of the member at `seat`.
    fn ledger(&self, seat: usize) -> (Height, [u8; 32]) {
        let ledger = self.members[seat].holding().ledger();
        (ledger.height(), *ledger.attested().as_bytes())
    }

    /// What became of the commands the member at `seat` ran, in order.
    fn ran(&self, seat: usize) -> Vec<Settled> {
        let heights = self.settled[seat]
            .iter()
            .map(|settling| settling.height().get());
        assert!(
            heights.eq((1..).take(self.settled[seat].len())),
            "each once"
        );
        let settled = self.settled[seat].iter();
        let ran = settled.flat_map(Settling::ran);
        ran.map(|ran| ran.settled().clone()).collect()
    }
}

/// Whether `message` is of the check that the committee decides still.
pub(super) const fn checks(message: &Message) -> bool {
    matches!(message, Message::Asks(..) | Message::Stays(_))
}

fn applied(settled: &[Settled]) -> usize {
    let applied = |one: &&Settled| matches!(one, Settled::Applied(_));
    settled.iter().filter(applied).count()
}

#[test]
fn the_members_apply_the_commands_they_are_given_to_the_same_state() {
    for when in When::EACH {
        let mut table = Table::when(unwritten, plain, when);
        table.carry();
        assert_eq!(table.ledger(0).0, Height::ZERO, "nothing to run");
        table.submit(0, put(1, "a", b"1"));
        table.submit(0, b"garbage".to_vec());
        table.submit(1, put(2, "b", b"2"));
        table.carry();
        let first = table.ledger(0);
        assert!(first.0 >= Height::new(1));
        for seat in 0..4 {
            assert_eq!(table.ledger(seat), first, "seat {seat}");
            let ran = table.ran(seat);
            assert_eq!((ran.len(), applied(&ran)), (3, 2), "{ran:?}");
        }
        assert_eq!(read(&table, 2, "a"), Some(b"1".to_vec()));
        // The same order again changes nothing that the first did not.
        table.submit(2, put(1, "a", b"1"));
        table.submit(2, put(3, "a", b"3"));
        table.carry();
        for seat in 0..4 {
            assert_eq!(table.ledger(seat), table.ledger(0));
            assert_eq!(applied(&table.ran(seat)), 3);
        }
        assert_eq!(read(&table, 3, "a"), Some(b"3".to_vec()));
    }
}

#[test]
fn commands_too_long_for_a_block_run_as_one() {
    let mut table = Table::new();
    let long = vec![7; (crate::vertex::Batch::LIMIT >> 2) + 1_000];
    let parcel = Parcel::new(&put(1, "long", &long)).unwrap();
    table.tell(1, Told::given(parcel));
    table.submit(1, put(2, "a", b"1"));
    table.carry();
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(0));
        assert_eq!(applied(&table.ran(seat)), 2);
        assert_eq!(read(&table, seat, "long"), Some(long.clone()));
    }
}

#[test]
fn a_member_that_starts_again_applies_what_its_ledger_lacks_and_goes_on() {
    for when in When::EACH {
        for kept in [|_| unwritten(), |ledger| ledger] {
            let mut table = Table::when(unwritten, plain, when);
            table.submit(0, put(1, "a", b"1"));
            table.carry();
            table.submit(3, put(2, "b", b"2"));
            table.carry();
            let before = table.ledger(0);
            let ran = table.ran(2);
            table.settled[2].clear();
            table.restart(2, kept);
            let held = "what its journal holds, before it says anything";
            assert_eq!(table.ledger(2), before, "{held}");
            table.carry();
            assert_eq!(table.ledger(2), before, "and no more");
            // With no ledger it runs every height again, and none of those
            // its ledger holds.
            let again = table.settled[2].clone();
            assert!(again.is_empty() || table.ran(2) == ran, "{again:?}");
            table.settled[2].clear();
            table.submit(2, put(3, "c", b"3"));
            table.carry();
            assert!(table.ledger(0).0 > before.0);
            for seat in 0..4 {
                assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
            }
            let heights: Vec<u64> = table.settled[2]
                .iter()
                .map(|settling| settling.height().get())
                .collect();
            assert_eq!(heights.first(), before.0.next().map(Height::get).as_ref());
            let last: Vec<Settled> = table.settled[2]
                .iter()
                .flat_map(|settling| settling.ran().iter().map(|one| one.settled().clone()))
                .collect();
            assert_eq!(applied(&last), 1);
        }
    }
}

#[test]
fn a_member_that_was_cut_off_is_sent_what_it_missed_when_it_says_what_it_holds() {
    let mut table = Table::new();
    table.cut = vec![4];
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    table.submit(1, put(2, "b", b"2"));
    table.carry();
    assert!(table.ledger(0).0 >= Height::new(1));
    assert_eq!(table.ledger(3).0, Height::ZERO);
    table.cut.clear();
    for _ in 0..4 {
        table.say();
    }
    assert_eq!(table.ledger(3), table.ledger(0));
    assert_eq!(applied(&table.ran(3)), 2);
}

/// Hears of a height only while nobody else holds the lock.
#[derive(Debug, Default)]
struct Slow(Arc<Mutex<()>>);

impl Audience for Slow {
    fn part(&self, parted: &Parted) {
        parted.tell(Fate::Kept);
    }

    fn gather<'a>(&'a self, _ran: &'a [Ran]) -> Telling<'a> {
        Box::new(|_holding| drop(self.0.lock()))
    }
}

#[test]
fn a_member_with_many_heights_to_apply_is_behind_until_it_applied_them() {
    let mut table = Table::new();
    let last = table.members.pop().unwrap();
    let slow = Slow::default();
    let stands = Arc::clone(&slow.0);
    let still = stands.lock();
    let (ran, more) = mpsc::channel();
    let apart = Applying::Apart(Box::new(move || {
        let _heard = ran.send(());
    }));
    table.members.push(last.applying(apart, Arc::new(slow)));
    let behind = |of: &Table| of.members[3].standing() == Standing::Behind;
    // The others go on while it lags: only so many messages are carried
    // for each command.
    let given = (1..=u8::MAX).take_while(|nonce| {
        table.submit(0, put(*nonce, "a", b"1"));
        for _ in 0..100 {
            if let Some((from, to, message)) = table.flights.pop_front() {
                table.hand(from, to, message);
            }
        }
        // It makes no blocks meanwhile, for which they wait.
        for seat in 0..3 {
            if let Some(round) = table.timers[seat].take() {
                table.tell(seat, Told::Expired(round));
            }
        }
        !behind(&table)
    });
    assert!(given.count() > 1);
    assert!(behind(&table));
    drop(still);
    while behind(&table) {
        more.recv_timeout(Duration::from_secs(30)).unwrap();
        table.tell(3, Told::Applied);
    }
}

#[test]
fn a_member_many_bursts_behind_is_abreast_once_it_said_twice_what_it_holds() {
    let mut table = Table::new();
    table.cut = vec![4];
    let far = Round::new(u64::try_from(2 * BURST).unwrap());
    let first = |of: &Table| of.members[0].core.round();
    let given = (1..=u8::MAX).take_while(|nonce| {
        table.submit(
            usize::from(nonce % 3),
            put(*nonce, &nonce.to_string(), b"1"),
        );
        table.carry();
        table.expire(&[0, 1, 2]);
        first(&table) < far
    });
    assert!(given.count() > 1);
    assert!(first(&table) >= far);
    assert_eq!(table.ledger(3).0, Height::ZERO);
    table.cut.clear();
    // The others note what it holds, and send what it lacks by then.
    table.say();
    table.say();
    assert_eq!(table.ledger(3), table.ledger(0));
    // The next commit takes its blocks in.
    table.submit(0, put(0, "last", b"1"));
    table.carry();
    assert_eq!(table.members[3].standing(), Standing::Abreast);
}

/// The members `sends` asks for blocks by name, in order.
fn asked(sends: &[(NodeId, Message)]) -> Vec<u64> {
    let wants =
        |(to, message): &(NodeId, Message)| matches!(message, Message::Want(_)).then_some(to.get());
    sends.iter().filter_map(wants).collect()
}

#[test]
fn a_member_brought_blocks_at_once_asks_each_sender_for_what_its_own_refers_to() {
    let mut table = Table::new();
    table.cut = vec![4];
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    let lost = |sender: u64| -> Vec<Block> {
        let to_it = table.lost.iter();
        let to_it = to_it.filter(|(from, to, _)| from.get() == sender && to.get() == 4);
        let blocks = to_it.filter_map(|(_, _, message)| message.clone().supply().ok());
        let blocks = blocks.map(|load| match load {
            Supply::Blocks(several) => several,
            // One that carries commands lacks them here.
            Supply::Lean(lean) => lean.whole(|_| None).into_iter().collect(),
            Supply::Section(_) | Supply::Parcel(_) => Vec::new(),
        });
        blocks.flatten().collect()
    };
    let cited = |block: &Block| -> BTreeSet<BlockId> {
        // The first round's refer to those of round 0, which all hold.
        let cited = block.vertex().cited().iter();
        let cited = cited.filter(|cited| cited.round() > Round::new(0));
        cited.map(|cited| cited.id()).collect()
    };
    let (first, second) = (lost(1), lost(2));
    let (one, other) = (first.last().unwrap(), second.last().unwrap());
    let only_other: BTreeSet<BlockId> = cited(other).difference(&cited(one)).copied().collect();
    assert!(!only_other.is_empty(), "its author's last at least");
    let brought = [(1, one), (2, other)]
        .map(|(from, block)| (NodeId::new(from), Supply::Blocks(vec![block.clone()])));
    let now = table.now();
    let done = table.members[3]
        .handle(now, Told::Supplied(brought.to_vec()))
        .unwrap();
    let wants = [
        (NodeId::new(1), Message::Want(cited(one))),
        (NodeId::new(2), Message::Want(only_other)),
    ];
    assert_eq!(done.sends(), wants);
}

#[test]
fn a_member_brought_all_it_lacks_at_once_makes_one_block_and_asks_for_none() {
    let mut table = Table::new();
    table.cut = vec![4];
    for nonce in 1..=6 {
        table.submit(0, put(nonce, "a", b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    let mut brought: Vec<(NodeId, Supply)> = table
        .lost
        .iter()
        .filter(|(_, to, _)| to.get() == 4)
        .filter_map(|(from, _, message)| Some((*from, message.clone().supply().ok()?)))
        .collect();
    // Those that others refer to come after them, but none before the
    // commands it carries.
    brought.reverse();
    brought.sort_by_key(|(_, load)| !matches!(load, Supply::Section(_)));
    let far = table.members[0].core.round();
    let now = table.now();
    let member = &mut table.members[3];
    let before = member.core.round();
    let mut done = member.handle(now, Told::Supplied(brought)).unwrap();
    assert_eq!(asked(done.sends()), [0_u64; 0], "all of them came");
    if let Some(wait) = done.timer().filter(|_| member.core.round() == before) {
        done = member.handle(now, Told::Expired(wait.round())).unwrap();
    }
    let made: Vec<Round> = done
        .sends()
        .iter()
        .filter(|(to, _)| to.get() == 1)
        .filter_map(shown)
        .map(|block| block.header().round())
        .filter(|round| *round > before)
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(made[0] >= far, "{made:?} abreast of {far:?}");
}

#[test]
fn a_member_asks_again_for_the_blocks_it_lacks_when_no_answer_comes() {
    let mut table = Table::new();
    table.cut = vec![4];
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    // One block that member 4 was not sent the blocks before.
    let alone = |(_, to, message): &&(NodeId, NodeId, Message)| {
        to.get() == 4 && matches!(message, Message::Lean(lean) if lean.names().is_empty())
    };
    let (from, _, bare) = table.lost.iter().rev().find(alone).unwrap().clone();
    let Message::Lean(lean) = bare else {
        panic!("a block without commands");
    };
    let block = Message::Blocks(vec![lean.whole(|_| None).unwrap()]);
    let now = table.now();
    let done = table.members[3]
        .handle(now, Told::Heard(from, block.clone()))
        .unwrap();
    assert_eq!(asked(done.sends()), [from.get()], "the one that holds them");
    assert_eq!(done.sends().len(), 1);
    // Before an answer could come it asks no member twice, but another
    // that sends it the block too: the first may be faulty.
    let other = NodeId::new(if from.get() == 1 { 2 } else { 1 });
    let mut twice = |sender: NodeId| {
        let told = Told::Heard(sender, block.clone());
        asked(table.members[3].handle(now, told).unwrap().sends())
    };
    assert_eq!(twice(from), [0_u64; 0], "asked already");
    assert_eq!(twice(other), [other.get()], "holds them too");
    assert_eq!(twice(other), [0_u64; 0], "asked too");
    // No answer comes: it asks each of the others in turn, and the
    // authors of the round for their blocks, which it lacks too.
    let mut again = Vec::new();
    let mut late = 0_usize;
    for _ in 0..4 {
        table.clock = table.clock.saturating_add(8);
        let later = table.now();
        let beaten = table.members[3].beat(later).unwrap();
        again.extend(asked(beaten.sends()));
        let rounds = beaten.sends().iter();
        let rounds = rounds.filter(|(_, message)| matches!(message, Message::Round(..)));
        late = late.saturating_add(rounds.count());
    }
    assert_eq!(again, [1, 2, 3, 1]);
    assert!(late >= 2, "{late}");
    // What was asked before the beat may be lost: the block has it ask
    // the one that sends it anew.
    let once_more = table.now();
    let told = Told::Heard(from, block);
    let anew = table.members[3].handle(once_more, told).unwrap();
    assert_eq!(asked(anew.sends()), [from.get()], "asked anew");
    assert_eq!(table.ledger(3).0, Height::ZERO);
}

#[test]
fn the_members_wait_for_a_leader_no_longer_than_they_are_to() {
    let mut table = Table::new();
    table.cut = vec![3];
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    let mut waited = 0_u32;
    while table.ledger(0).0 == Height::ZERO {
        waited = waited.saturating_add(1);
        assert!(waited < 16, "{:?}", table.timers);
        table.expire(&[0, 1, 2, 3]);
    }
    for seat in [0, 1, 3] {
        assert_eq!(table.ledger(seat), table.ledger(0));
        assert_eq!(applied(&table.ran(seat)), 1);
    }
}

#[test]
fn a_block_whose_commands_were_lost_is_asked_for_whole() {
    let mut table = Table::new();
    table.drops = |message| matches!(message, Message::Section(_));
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    assert!(!table.lost.is_empty(), "its author sent them ahead");
    for seat in 0..4 {
        assert_eq!(table.ledger(seat).0, Height::new(1), "seat {seat}");
        assert_eq!(read(&table, seat, "a"), Some(b"1".to_vec()));
    }
}

#[test]
fn commands_go_to_each_member_once_and_before_the_block_that_names_them() {
    let mut table = Table::new();
    table.submit(0, put(1, "a", b"1"));
    let mut ahead: Vec<(NodeId, NodeId, Digest)> = Vec::new();
    let mut carried = 0_usize;
    while let Some((from, to, message)) = table.flights.pop_front() {
        assert!(!matches!(message, Message::Want(_)), "nothing was lost");
        if let Message::Section(section) = &message {
            ahead.push((from, to, section.name()));
        } else if let Message::Lean(lean) = &message {
            let mut names = lean.names().iter();
            assert!(names.all(|name| ahead.contains(&(from, to, *name))));
            carried = carried.saturating_add(lean.names().len());
        }
        table.hand(from, to, message);
    }
    assert_eq!(
        (ahead.len(), carried),
        (3, 3),
        "one section to three others"
    );
    assert_eq!(read(&table, 3, "a"), Some(b"1".to_vec()));
}

#[test]
fn a_block_goes_before_the_commands_of_the_blocks_after_it() {
    let mut table = Table::new();
    let value = vec![7; 60_000];
    for nonce in 1..=240 {
        table.submit(0, put(nonce, "a", &value));
    }
    let mut ahead: BTreeSet<Digest> = BTreeSet::new();
    let mut full = 0_usize;
    while let Some((from, to, message)) = table.flights.pop_front() {
        let watched = from.get() == 1 && to.get() == 2;
        if let (true, Message::Section(section)) = (watched, &message) {
            assert!(ahead.insert(section.name()), "sent once");
        } else if let (true, Message::Lean(lean)) = (watched, &message)
            && !lean.names().is_empty()
        {
            let named: BTreeSet<Digest> = lean.names().iter().copied().collect();
            assert_eq!(ahead, named, "its own and no other");
            full = full.saturating_add(usize::from(named.len() > 4));
            ahead.clear();
        }
        table.hand(from, to, message);
    }
    assert!(ahead.is_empty() && full >= 2, "{full} full blocks");
}

/// The heights of the states the member at `seat` keeps, once on disk.
fn kept(table: &Table, seat: usize) -> Vec<u64> {
    table.members[seat].holding.runner().depot().wait();
    let states = table.dirs[seat].path().join("states");
    let files = std::fs::read_dir(states).unwrap();
    let named = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut heights: Vec<u64> = named
        .filter_map(|name| name.strip_suffix(".state")?.parse().ok())
        .collect();
    heights.sort_unstable();
    heights
}

/// A ledger that keeps its state every other height.
fn keeping() -> Ledger {
    unwritten().every(Interval::new(NonZeroU64::new(2).unwrap()))
}

/// As [`keeping`], its keys in files as they change.
fn filing() -> Ledger {
    keeping().keeping_in(KeysIn::Files(Slack::at_least(0)))
}

#[test]
fn members_that_keep_their_keys_in_files_go_on_as_the_others() {
    let mut table = Table::shaped(filing, shedding);
    table.cut = vec![4];
    // Each writes files of its own, and one is cut off for so long that it
    // takes the state another keeps in files.
    let mut nonces = 1..;
    let mut write = |all: &mut Table, seat: usize, heights: usize| {
        for nonce in nonces.by_ref().take(heights) {
            all.submit(seat, put(nonce, &nonce.to_string(), &[nonce; 100]));
            all.carry();
            all.expire(&[0, 1, 2]);
            for member in &mut all.members {
                member.holding.runner().depot().wait();
            }
        }
    };
    write(&mut table, 0, 9);
    let in_files = |all: &Table, seat: usize| {
        let ledger = all.members[seat].holding().ledger();
        ledger.kv().fields().is_some()
    };
    assert!((0..3).all(|seat| in_files(&table, seat)));
    table.cut.clear();
    for _ in 0..6 {
        table.say();
    }
    assert!(table.leapt[3].is_some());
    // One goes on with its keys in memory, those in files read from there,
    // and one that had them in memory with files.
    table.restart(1, |_| keeping());
    table.restart(3, |_| filing());
    table.carry();
    assert!(in_files(&table, 1), "those it had there");
    write(&mut table, 3, 4);
    table.say();
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(read(&table, seat, "1"), Some(vec![1; 100]), "seat {seat}");
        assert_eq!(read(&table, seat, "12"), Some(vec![12; 100]));
    }
    assert!(in_files(&table, 3));
}

/// As [`keeping`], on a node that allows its keys `limit` bytes of memory.
fn within(limit: u64) -> Ledger {
    keeping().within(Allowance::new(limit).share())
}

//= docs/bft.md#memory
//# where a node keeps its keys changes no hash and no proof.
#[test]
fn members_whose_nodes_allow_them_less_memory_go_on_as_the_others() {
    let mut table = Table::of(keeping);
    let in_files = |all: &Table, seat: usize| {
        let ledger = all.members[seat].holding().ledger();
        ledger.kv().fields().is_some()
    };
    let write = |all: &mut Table, nonces: std::ops::RangeInclusive<u8>| {
        for nonce in nonces {
            all.submit(0, put(nonce, &(nonce % 8).to_string(), &[nonce; 100]));
            all.carry();
            for member in &mut all.members {
                member.holding.runner().depot().wait();
            }
        }
    };
    table.restart(0, |_| within(0));
    table.restart(1, |_| within(1_000));
    table.carry();
    write(&mut table, 1..=3);
    let filed = |all: &Table| [0, 1, 2, 3].map(|seat| in_files(all, seat));
    assert_eq!(filed(&table), [true, false, false, false]);
    write(&mut table, 4..=20);
    assert_eq!(filed(&table), [true, true, false, false]);
    table.restart(0, |_| keeping());
    table.restart(2, |_| within(1));
    table.carry();
    write(&mut table, 21..=30);
    assert_eq!(filed(&table), [true, true, true, false]);
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(3), "seat {seat}");
        assert_eq!(read(&table, seat, "7"), Some(vec![23; 100]), "seat {seat}");
        assert_eq!(read(&table, seat, "6"), Some(vec![30; 100]), "seat {seat}");
    }
}

#[test]
fn a_member_starts_again_from_the_state_it_kept_last() {
    let mut table = Table::of(keeping);
    for nonce in 1..=5 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    assert_eq!(table.ledger(0).0, Height::new(5));
    table.settled[2].clear();
    table.restart(2, |_| keeping());
    table.carry();
    // It starts at the state at four, and keeps that at two, which it can
    // show to others.
    let ran: Vec<u64> = table.settled[2]
        .iter()
        .map(|settling| settling.height().get())
        .collect();
    assert_eq!(ran, [5], "what its state lacks");
    assert_eq!(table.ledger(2), table.ledger(0));
    assert_eq!(kept(&table, 2), [2, 4], "both");
    // Its ledgers say the same of the states kept as the others'.
    for nonce in 6..=9 {
        table.submit(2, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
        if nonce == 7 {
            // It heard no quorum's word for the ledger at five again: it
            // lets that at two go no sooner than it can show a later one.
            assert_eq!(kept(&table, 2), [2, 4, 6]);
            assert_eq!(kept(&table, 0), [4, 6]);
        }
    }
    assert_eq!(table.ledger(0).0, Height::new(9));
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(kept(&table, seat), [6, 8], "seat {seat}");
    }
    // The state holds where the consensus starts again at its
    // height, the same for each.
    let starts: Vec<Vec<u8>> = (0..4).map(|seat| start(&table, seat)).collect();
    let base = Base::decode(&mut Reader::new(&starts[0])).unwrap();
    assert_eq!(base.height(), Height::new(8));
    assert!(base.slot().round() > Round::FIRST);
    assert_eq!(starts, vec![starts[0].clone(); 4]);
}

#[test]
fn a_member_lets_the_files_of_states_before_go() {
    let mut table = Table::of(keeping);
    for nonce in 1..=30 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    assert_eq!(table.ledger(0).0, Height::new(30));
    table.members[0].holding.runner().depot().wait();
    let keys = table.dirs[0].path().join("states").join("keys");
    let files = std::fs::read_dir(keys).unwrap().count();
    assert!(files <= 12, "{files} for the last states");
}

/// Where the consensus starts again at the newest state the member
/// at `seat` keeps, as the state holds it.
fn start(table: &Table, seat: usize) -> Vec<u8> {
    let mut runner = table.members[seat].holding.runner();
    runner.depot().start().unwrap().unwrap()
}

/// A member whose blocks have their floors three rounds under
/// them, and which lets go of the blocks it does not start again
/// with.
fn shedding(config: Config) -> Config {
    config.reaching(Depth::new(3))
}

/// How many blocks of round 1 the member at `seat` holds.
fn early(table: &Table, seat: usize) -> usize {
    table.members[seat].core.of(Round::new(1)).count()
}

#[test]
fn a_member_that_lets_old_blocks_go_starts_again_where_it_kept_the_state() {
    let mut table = Table::shaped(keeping, shedding);
    for nonce in 1..=3 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    // The state at two is not written until that at four is begun.
    assert!((0..4).all(|seat| early(&table, seat) >= 3));
    for nonce in 4..=9 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    assert_eq!(table.ledger(0).0, Height::new(9));
    // That at six is written, and shown by a quorum: they start again
    // there, and keep no block two floors under the leader block that committed it.
    assert_eq!(kept(&table, 2), [6, 8]);
    assert!((0..4).all(|seat| early(&table, seat) == 0));
    table.settled[2].clear();
    table.restart(2, |_| keeping());
    table.carry();
    let ran: Vec<u64> = table.settled[2]
        .iter()
        .map(|settling| settling.height().get())
        .collect();
    assert_eq!(ran, [9], "what its state lacks");
    assert_eq!(table.ledger(2), table.ledger(0));
    assert_eq!(early(&table, 2), 0, "it wrote down none to take in again");
    for nonce in 10..=13 {
        table.submit(2, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    assert_eq!(table.ledger(0).0, Height::new(13));
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(kept(&table, seat), [10, 12], "seat {seat}");
    }
}

#[test]
fn a_member_reads_the_blocks_it_ran_from_its_journal_for_one_that_lacks_them() {
    let mut table = Table::shaped(unwritten, shedding);
    table.cut = vec![4];
    for nonce in 1..=9 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    // They keep all blocks, as they kept no state, but of the early ones
    // only what the consensus reads. So does one that starts again.
    table.restart(0, |ledger| ledger);
    table.carry();
    for seat in 0..3 {
        let core = &table.members[seat].core;
        let early: Vec<_> = core.of(Round::new(1)).map(|(name, _)| name).collect();
        assert_eq!(early.len(), 3, "seat {seat}");
        assert!(early.iter().all(|name| core.block(*name).is_none()));
        let own = core.made(core.node(), core.round()).next().unwrap().0;
        assert!(core.block(own).is_some(), "its last");
    }
    assert_eq!(table.ledger(3).0, Height::ZERO);
    // The one cut off is sent them all the same, and runs them.
    table.cut.clear();
    for _ in 0..6 {
        table.say();
    }
    assert_eq!(table.leapt[3], None, "no state to take");
    assert_eq!(table.ledger(3), table.ledger(0));
    assert_eq!(table.ran(3), table.ran(1));
    assert!(applied(&table.ran(3)) >= 6);
}

#[test]
fn a_member_that_lacks_blocks_the_others_let_go_takes_the_state_they_kept() {
    for when in When::EACH {
        let mut table = Table::when(keeping, shedding, when);
        table.cut = vec![4];
        for nonce in 1..=9 {
            table.submit(0, put(nonce, &nonce.to_string(), b"1"));
            table.carry();
            table.expire(&[0, 1, 2]);
        }
        // Commands that come while the others wait for the leader that
        // is cut off share a height.
        let before = table.ledger(0).0.get();
        assert!(before >= 6, "{before}");
        let whole = kept(&table, 0)[0];
        assert!(whole >= 4, "{whole}");
        assert!((0..3).all(|seat| early(&table, seat) == 0));
        assert_eq!(table.ledger(3).0, Height::ZERO);
        // A change its committee made that did not end the epoch, one
        // shows it: the committee names the state to take as before.
        let unmade = Message::Succeeded(Box::new(closed_to(1, &[1, 2, 3])));
        table.tell(3, Told::Heard(NodeId::new(1), unmade));
        assert!(!table.members[3].ahead.is_empty());
        // What it holds, they let go: they show it the last state they
        // hold whole, which it takes, and then the blocks since.
        table.cut.clear();
        for _ in 0..6 {
            table.say();
        }
        let leapt = Some(Height::new(whole));
        assert_eq!(table.leapt, [None, None, None, leapt]);
        assert_eq!(table.succeeded, [None; 4]);
        assert_eq!(table.ledger(3), table.ledger(0));
        let ran: Vec<u64> = table.settled[3]
            .iter()
            .map(|settling| settling.height().get())
            .collect();
        let top = table.ledger(0).0.get();
        let lacked: Vec<u64> = (whole.saturating_add(1)..=top).collect();
        assert_eq!(ran, lacked, "what the state lacks");
        assert_eq!(read(&table, 3, "1"), Some(b"1".to_vec()), "in the state");
        // It wrote down where it started again, before any state of its
        // own is written: it starts again there, and takes none anew.
        table.leapt[3] = None;
        table.restart(3, |_| keeping());
        table.carry();
        assert!(table.members[3].core.left(Round::FIRST));
        assert_eq!(table.ledger(3), table.ledger(0));
        // It goes on as the others do, and starts again as they would.
        for nonce in 10..=13 {
            table.submit(3, put(nonce, &nonce.to_string(), b"1"));
            table.carry();
            // It made no block of the rounds it lacked, and the others may
            // wait for one it leads.
            table.expire(&[0, 1, 2, 3]);
        }
        assert!(table.ledger(0).0.get() >= top.saturating_add(4));
        for seat in 0..4 {
            assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
            assert_eq!(kept(&table, seat), kept(&table, 0), "seat {seat}");
        }
        table.restart(3, |_| keeping());
        table.carry();
        table.submit(0, put(14, "14", b"1"));
        table.carry();
        table.say();
        assert_eq!(table.ledger(3), table.ledger(0));
        assert_eq!(table.leapt[3], None);
        assert_eq!(read(&table, 3, "14"), Some(b"1".to_vec()));
    }
}

#[test]
fn a_member_takes_only_a_state_the_committee_names_that_is_further_than_its_own() {
    let mut table = Table::shaped(keeping, shedding);
    for nonce in 1..=9 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
    let member = &mut table.members[0];
    let offered = member.lending.offered().cloned().unwrap();
    let written = offered.whole().height();
    assert_eq!(written, Height::new(6));
    let Message::State(shown) = offered.shown().clone() else {
        panic!("it shows the state it holds whole");
    };
    let top = member.applied();
    let said = member.holding().ledger().outline();
    // It shows the state to one that holds no block it keeps, and
    // not to one that holds what it does.
    let states = |sends: &[(NodeId, Message)]| {
        let state = |(_, message): &(NodeId, Message)| matches!(message, Message::State(_));
        sends.iter().filter(|send| state(send)).count()
    };
    let abreast = Message::holds(&member.core);
    let mut shown_to = |holds: Message| {
        let told = Told::Heard(NodeId::new(2), holds);
        states(member.handle(Time::new(1 << 40), told).unwrap().sends())
    };
    assert_eq!(shown_to(abreast), 0);
    assert_eq!(
        shown_to(Message::Holds(
            Round::FIRST,
            std::collections::BTreeMap::new()
        )),
        1
    );
    let namers = [Namer::new(vouchers(), NodeId::new(1))];
    let mut transfer = Transfer::default();
    let asked = |asks: Vec<(NodeId, Message)>| -> Vec<Message> {
        asks.into_iter().map(|(_, ask)| ask).collect()
    };
    let hear = |taking: &mut Transfer, stated: Stated, own: Height| {
        let heard = Message::State(Box::new(stated));
        asked(taking.hear(heard, (own, &namers), (|_: &_| None, &|_: &_| false)))
    };
    let none = Height::ZERO;
    let refused = hear(&mut transfer, (*shown).clone(), written);
    assert!(refused.is_empty(), "no further");
    let bare = Stated::new(Certificate::of(top, &[]), said);
    assert!(hear(&mut transfer, bare, none).is_empty(), "no word");
    let unsaid = Stated::new(Certificate::of(top, &[]), unwritten().outline());
    assert!(
        hear(&mut transfer, unsaid, none).is_empty(),
        "not what it says"
    );
    assert!(transfer.beat(&|_: &_| false).is_empty(), "it takes none");
    // The state at six it takes, and asks for the manifest: again
    // when no answer comes.
    let ask = vec![Message::Part(written, Part::Manifest)];
    let before = Height::new(5);
    assert_eq!(hear(&mut transfer, (*shown).clone(), before), ask);
    let again = hear(&mut transfer, (*shown).clone(), none);
    assert!(again.is_empty(), "it takes it already");
    assert!(transfer.taken(&|_: &_| false).is_none(), "no part yet");
    assert_eq!(asked(transfer.beat(&|_: &_| false)), ask, "it goes on");
    // Its own blocks bring it as far: it takes the state no more.
    transfer.reached(before);
    assert!(!transfer.beat(&|_: &_| false).is_empty(), "not yet");
    transfer.reached(written);
    assert!(transfer.beat(&|_: &_| false).is_empty());
}

#[test]
fn a_member_that_its_blocks_bring_on_takes_no_state() {
    let mut table = Table::shaped(keeping, shedding);
    table.cut = vec![4];
    for nonce in 1..=9 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    let offered = table.members[0].lending.offered().cloned().unwrap();
    let (kept, shown) = (offered.whole().height(), offered.shown().clone());
    let member = &mut table.members[3];
    let hear = |by: &mut Member| -> usize {
        let told = Told::Heard(NodeId::new(1), shown.clone());
        let done = by.handle(Time::new(1), told).unwrap();
        parts(done.sends())
    };
    member.waits = Waits::leapt(0);
    assert_eq!(hear(member), 0, "one that comes late");
    member.waits = Waits::default();
    assert_eq!(hear(member), 1, "it asks for the manifest");
    // It lets that rest while the blocks come, and then goes on.
    member.waits = Waits::leapt(0);
    assert_eq!(parts(&member.take_on()), 0);
    member.waits = Waits::default();
    assert_eq!(parts(&member.take_on()), 1);
    member.waits = Waits::leapt(0);
    member.handed.0 = kept;
    assert_eq!(parts(&member.take_on()), 0);
    member.waits = Waits::default();
    assert_eq!(parts(&member.take_on()), 0, "they brought it as far");
    // One that knows its epoch ended needs the state it ended with.
    member.handed.0 = Height::ZERO;
    let ended = Message::Succeeded(Box::new(closed_to(1, &[1, 2, 3])));
    let _done = member
        .handle(Time::new(1), Told::Heard(NodeId::new(1), ended))
        .unwrap();
    assert!(!member.ahead.is_empty());
    member.waits = Waits::leapt(0);
    assert_eq!(hear(member), 1);
}

/// How many of `sends` ask for a part of a state.
fn parts(sends: &[(NodeId, Message)]) -> usize {
    let part = |(_, message): &&(NodeId, Message)| matches!(message, Message::Part(..));
    sends.iter().filter(part).count()
}

#[test]
fn a_member_that_starts_with_no_height_says_it_applied_none() {
    let mut table = Table::new();
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    assert_eq!(table.ledger(0).0, Height::new(1));
    for member in &table.members {
        let mut first = member.core.made(member.node(), Round::new(1));
        let said = first.next().unwrap().1.header().attested().latest();
        assert_eq!(said, Applied::NONE, "{}", member.node());
    }
}

#[test]
fn the_members_say_they_applied_the_first_height_of_each_window() {
    let mut table = Table::new();
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    table.submit(1, put(2, "b", b"2"));
    table.carry();
    let window = u64::try_from(Attesting::WINDOW.as_nanos()).unwrap();
    table.clock = table.clock.saturating_add(window);
    table.submit(2, put(3, "c", b"3"));
    table.carry();
    assert_eq!(table.ledger(0).0, Height::new(3));
    for seat in 0..4 {
        assert_eq!(table.pins[seat], [0, 1, 3], "seat {seat}");
    }
    // One that starts again with its ledger does not know what the
    // others pin, until the next window.
    table.pins[1].clear();
    table.restart(1, |ledger| ledger);
    table.submit(1, put(4, "d", b"4"));
    table.carry();
    table.clock = table.clock.saturating_add(window);
    table.submit(1, put(5, "e", b"5"));
    table.carry();
    assert_eq!(table.pins[1], [0, 5]);
    assert_eq!(table.pins[0], [0, 1, 3, 5]);
}

#[test]
fn a_member_that_applies_many_heights_together_names_the_last_and_the_last_it_pins() {
    let mut table = Table::new();
    let window = u64::try_from(Attesting::WINDOW.as_nanos()).unwrap();
    for (nonce, key) in [(1, "a"), (2, "b"), (3, "c"), (4, "d"), (5, "e")] {
        if nonce == 3 {
            table.clock = table.clock.saturating_add(window);
        }
        table.submit(0, put(nonce, key, b"1"));
        table.carry();
    }
    let reached = table.ledger(0);
    assert_eq!(reached.0, Height::new(5));
    let provable = |held: &Table, seat: usize| -> Vec<u64> {
        let claim = Claim::Keys(Span::FULL.into());
        let proves = |height: &u64| {
            let proof = held.members[seat]
                .holding()
                .prove(Height::new(*height), &claim)
                .unwrap();
            proof.is_some()
        };
        (1..=5).filter(proves).collect()
    };
    assert_eq!(provable(&table, 0), [1, 2, 3, 4, 5], "one at a time");
    // One that starts again with no ledger applies them all at once: the
    // third is the first of its window.
    table.restart(2, |_| unwritten());
    assert_eq!(table.ledger(2), reached);
    assert_eq!(provable(&table, 2), [3, 5]);
    table.submit(2, put(6, "f", b"1"));
    table.carry();
    assert_eq!(table.pins[2].last(), Some(&3), "as its next block says");
}

#[test]
fn the_members_learn_that_enough_of_them_applied_a_ledger() {
    for when in When::EACH {
        let mut table = Table::when(unwritten, plain, when);
        table.submit(0, put(1, "a", b"1"));
        table.carry();
        let height = table.ledger(0).0;
        assert_eq!(table.certified, vec![Some(height); 4]);
    }
}

/// The order that changes the committee to `members` from `epoch`
/// on, which the first committee made.
fn change(epoch: u64, members: &[u64]) -> Vec<u8> {
    Order::Change(change_to(epoch, members)).encode()
}

#[test]
fn only_a_height_that_names_a_change_may_end_the_epoch() {
    let load = |commands| Load::new((Height::new(1), Time::ZERO), commands);
    let plain = put(1, "a", b"1");
    assert!(!load(Vec::new()).changes());
    assert!(!load(vec![plain.clone()]).changes());
    assert!(load(vec![plain, change(1, &[1, 2, 3, 4])]).changes());
}

#[test]
fn a_change_the_committee_made_ends_its_epoch_and_the_next_goes_on() {
    for when in When::EACH {
        let mut table = Table::when(unwritten, plain, when);
        table.submit(0, put(1, "a", b"1"));
        table.carry();
        // A change to the epoch after the next is none the committee
        // can make, and of two changes the first ends the epoch.
        table.submit(1, change(2, &[1, 2, 3, 4]));
        table.submit(1, change(1, &[1, 2, 3, 4]));
        table.submit(1, change(1, &[1, 2, 3]));
        table.carry();
        let next = Epoch::new(1);
        let ended = table.ledger(0);
        for seat in 0..4 {
            assert_eq!(table.succeeded[seat], Some(next), "seat {seat}");
            assert_eq!(table.members[seat].retired(), None);
            assert_eq!(table.ledger(seat), ended, "seat {seat}");
            let ran = table.ran(seat);
            let other = Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST);
            let late = Rejection::Ended(Epoch::FIRST);
            let changes = [Settled::Refused(other), Settled::Change(next)];
            assert_eq!(ran[1..3], changes, "seat {seat}");
            // The second change, if it came with the height that ended
            // the epoch and not after.
            assert!(ran[3..].iter().all(|one| *one == Settled::Refused(late)));
            // The state at the height that ended the epoch is kept,
            // though no checkpoint falls there. The next committee
            // made the height after it, with no command.
            let last = ended.0.get().saturating_sub(1);
            assert_eq!(kept(&table, seat).last(), Some(&last));
            assert_eq!(table.certified[seat], Some(ended.0), "seat {seat}");
        }
        let member = &table.members[0];
        let second = change_in(member.vouchers.domain(), 2, &[1, 2, 3]);
        let runner = member.holding.runner();
        let after = runner.made(&second, None).unwrap();
        assert_eq!(after.epoch(), Epoch::new(2));
        let again = runner.made(&second, Some(&after));
        drop(runner);
        assert_eq!(
            again,
            Err(Rejection::Ended(next)),
            "one change ends an epoch"
        );
        // The next committee goes on from the ledger where it was.
        table.submit(3, put(2, "b", b"2"));
        table.carry();
        let later = table.ledger(0);
        assert!(later.0 > ended.0);
        for seat in 0..4 {
            assert_eq!(table.ledger(seat), later, "seat {seat}");
            assert_eq!(read(&table, seat, "b"), Some(b"2".to_vec()));
        }
        // A member that starts again sits in the epoch it was in, with
        // the state it kept where the epoch began and the blocks since.
        table.restart(0, |_| unwritten());
        table.carry();
        assert_eq!(table.members[0].config.epoch(), next);
        table.submit(0, put(3, "c", b"3"));
        table.carry();
        for seat in 0..4 {
            assert_eq!(read(&table, seat, "c"), Some(b"3".to_vec()), "seat {seat}");
        }
    }
}

/// How the first epoch ended, as `signers` say, for the members of
/// `table`, each of which closed it or went on from it: with the change to
/// `members`.
fn end(table: &Table, members: &[u64], signers: &[u64]) -> Succession {
    let member = &table.members[0];
    let closed = member.closing.iter().map(|own| own.succession().clone());
    let mut ends = closed.chain(member.eras.since(Epoch::FIRST, usize::MAX).unwrap());
    let state = ends.next().unwrap().state();
    closed_at(state, vouchers().domain(), 1, (members, signers))
}

/// Whether `message` says how an epoch ended.
const fn closes(message: &Message) -> bool {
    matches!(message, Message::Succeeded(_))
}

/// The members once each closed the first epoch, with the change to the
/// same committee, and heard of no other that did.
fn closed() -> Table {
    let mut table = Table::new();
    table.submit(0, put(1, "a", b"1"));
    table.carry();
    table.drops = closes;
    table.submit(0, change(1, &[1, 2, 3, 4]));
    table.carry();
    for seat in 0..4 {
        assert!(table.members[seat].closing.is_some(), "seat {seat}");
        assert_eq!(table.succeeded[seat], None, "seat {seat}");
        assert_eq!(table.members[seat].epoch(), Epoch::FIRST);
    }
    table
}

/// Checks that the members of `table`, which hear each other again, go on
/// to the next epoch, and run what they are given there.
fn reopens(mut table: Table) {
    table.drops = |_| false;
    table.say();
    table.submit(1, put(3, "b", b"2"));
    table.carry();
    for seat in 0..4 {
        assert_eq!(table.succeeded[seat], Some(Epoch::new(1)), "seat {seat}");
        assert!(table.members[seat].closing.is_none(), "seat {seat}");
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(read(&table, seat, "b"), Some(b"2".to_vec()), "seat {seat}");
    }
}

#[test]
fn a_member_that_closed_its_epoch_makes_no_block_until_a_quorum_did() {
    let mut table = closed();
    let rounds: Vec<Round> = table.members.iter().map(|one| one.core.round()).collect();
    table.submit(0, put(2, "b", b"2"));
    table.expire(&[0, 1, 2, 3]);
    let now = table.now();
    let beat = table.members[0].beat(now).unwrap();
    // It asks who else closed the epoch, and for no block.
    let said = beat.sends().iter().filter(|(_, message)| !checks(message));
    let said: Vec<_> = said.cloned().collect();
    let sits = |node| (NodeId::new(node), Message::Sits(Epoch::FIRST));
    assert_eq!(said, [sits(2), sits(3), sits(4)]);
    let after: Vec<Round> = table.members.iter().map(|one| one.core.round()).collect();
    assert_eq!(after, rounds, "no block more");
    // The word of one other is not a quorum's.
    let own = |seat: usize| table.members[seat].closing.clone().unwrap();
    let (second, third) = (own(1), own(2));
    let told = |closing: &Closing| Message::Succeeded(Box::new(closing.succession().clone()));
    table.flights.clear();
    table.tell(0, Told::Heard(NodeId::new(2), told(&second)));
    assert_eq!(table.members[0].epoch(), Epoch::FIRST);
    let shown = table.flights.pop_front().unwrap();
    assert_eq!((shown.0, shown.1), (NodeId::new(1), NodeId::new(2)));
    let both = end(&table, &[1, 2, 3, 4], &[1, 2]);
    assert_eq!(shown.2, Message::Succeeded(Box::new(both)), "what it lacks");
    assert!(table.flights.is_empty());
    // Of a third it is, and all are shown who decides now.
    table.tell(0, Told::Heard(NodeId::new(3), told(&third)));
    assert_eq!(table.members[0].epoch(), Epoch::new(1));
    let whole = Message::Succeeded(Box::new(end(&table, &[1, 2, 3, 4], &[1, 2, 3])));
    let all = table.flights.iter().filter(|(_, _, sent)| *sent == whole);
    let whom: BTreeSet<u64> = all.map(|(_, to, _)| to.get()).collect();
    assert_eq!(whom, BTreeSet::from([2, 3, 4]));
    reopens(table);
}

#[test]
fn a_closing_no_member_made_counts_for_nothing() {
    let mut table = closed();
    let from = NodeId::new(2);
    let domain = vouchers().domain();
    let two = end(&table, &[1, 2, 3, 4], &[1, 2]);
    let state = two.state();
    let mut hear = |succession| {
        table.tell(
            0,
            Told::Heard(from, Message::Succeeded(Box::new(succession))),
        );
    };
    let elsewhere = Domain::new([3; 32]);
    let others: &[u64] = &[2, 3, 4];
    hear(closed_at(state, elsewhere, 1, (&[1, 2, 3, 4], others)));
    // With another change, or the shard at another state.
    hear(closed_at(state, domain, 1, (&[1, 2, 3], others)));
    hear(closed_in(domain, 1, &[1, 2, 3, 4], others));
    hear(closed_at(state, domain, 1, (&[1, 2, 3, 4], &[2, 7, 9])));
    assert_eq!(table.members[0].epoch(), Epoch::FIRST);
    let known = table.members[0].closing.as_ref().map(Closing::succession);
    assert_eq!(known, Some(&two), "but the one that is");
}

#[test]
fn a_member_that_starts_again_after_it_closed_its_epoch_waits_on() {
    let mut table = closed();
    let round = table.members[0].core.round();
    table.flights.clear();
    table.restart(0, |_| unwritten());
    assert!(table.members[0].closing.is_some());
    let says =
        |(_, _, message): &(NodeId, NodeId, Message)| matches!(message, Message::Succeeded(_));
    assert_eq!(table.flights.len(), 3, "it tells each of the others");
    assert!(table.flights.iter().all(says), "that it closed the epoch");
    table.submit(0, put(2, "b", b"2"));
    table.carry();
    assert_eq!(table.members[0].core.round(), round, "no block more");
    reopens(table);
}

#[test]
fn a_member_that_stopped_before_it_wrote_its_closing_down_closes_again() {
    let mut table = closed();
    // The state its epoch ended with is on its disk, and all but the last
    // record of its journal.
    let blocks = table.dirs[0].path().join(BLOCKS);
    let node = table.members[0].node().get();
    let spare = tempfile::tempdir().unwrap();
    let spare = open(&spare, node, &unwritten(), plain);
    drop(std::mem::replace(&mut table.members[0], spare).stop());
    let mut records = Vec::new();
    let start = oleaph_wal::Start::Oldest;
    let read = oleaph_wal::Wal::open(blocks.clone(), Options::default(), start, |_, bytes| {
        records.push(bytes.to_vec());
        Ok::<(), oleaph_codec::DecodeError>(())
    });
    drop(read.unwrap());
    let _closing = records.pop().unwrap();
    std::fs::remove_dir_all(&blocks).unwrap();
    let written = oleaph_wal::Wal::open(blocks, Options::default(), start, |_, _| {
        Ok::<(), oleaph_codec::DecodeError>(())
    });
    let (mut wal, _report) = written.unwrap();
    let _last = wal.append_batch(records).unwrap();
    drop(wal);
    table.members[0] = open(&table.dirs[0], node, &unwritten(), plain);
    assert!(table.members[0].closing.is_none());
    table.tell(0, Told::Start);
    table.carry();
    let opening = |seat: usize| table.members[seat].closing.as_ref().map(Closing::opening);
    assert!(opening(0).is_some());
    assert_eq!(opening(0), opening(1));
    reopens(table);
}

#[test]
fn a_member_that_went_on_shows_one_that_knows_less_how() {
    let mut table = Table::new();
    table.submit(0, change(1, &[1, 2, 3]));
    table.carry();
    let few = end(&table, &[1, 2, 3], &[2]);
    let from = NodeId::new(2);
    let mut shown = |seat: usize, message: Message| {
        let now = table.now();
        let done = table.members[seat].handle(now, Told::Heard(from, message));
        let sends = done.unwrap().sends().to_vec();
        let whole = sends.into_iter().filter_map(|(to, sent)| match sent {
            Message::Succeeded(told) => Some((to, told)),
            Message::State(_) | _ => None,
        });
        whole.collect::<Vec<_>>()
    };
    let few = || Message::Succeeded(Box::new(few.clone()));
    // Also one the next committee left out, which does nothing else.
    for seat in [0, 3] {
        let told = shown(seat, few());
        assert_eq!(told.len(), 1, "seat {seat}");
        let (to, whole) = &told[0];
        assert_eq!(*to, from);
        assert_eq!(whole.verify(&vouchers()), Ok(()));
        assert_eq!(
            shown(seat, Message::Sits(Epoch::FIRST)),
            told,
            "seat {seat}"
        );
        // One that knows as much is told nothing: they would never rest.
        let known = Message::Succeeded(told[0].1.clone());
        assert_eq!(shown(seat, known), [], "seat {seat}");
        assert_eq!(shown(seat, Message::Sits(Epoch::new(1))), [], "seat {seat}");
    }
}

#[test]
fn a_member_the_next_committee_leaves_out_retires() {
    let mut table = Table::new();
    table.submit(0, change(1, &[1, 2, 3]));
    table.carry();
    let next = Some(Epoch::new(1));
    assert_eq!(table.succeeded, [next; 4]);
    assert_eq!(table.members[3].retired(), next);
    assert_eq!(table.members[3].presence(Time::ZERO), None, "left out");
    assert_eq!(table.members[0].retired(), None);
    // The three go on without it, and it does nothing more.
    table.submit(1, put(1, "a", b"1"));
    table.carry();
    for seat in 0..3 {
        assert_eq!(read(&table, seat, "a"), Some(b"1".to_vec()), "seat {seat}");
    }
    assert_eq!(read(&table, 3, "a"), None);
    table.restart(3, |ledger| ledger);
    assert_eq!(table.members[3].retired(), next, "still");
    table.submit(3, put(2, "b", b"2"));
    assert!(table.flights.is_empty(), "it sends nothing");
    let now = table.now();
    let beat = table.members[3].beat(now).unwrap();
    assert!(beat.sends().is_empty(), "nor asks for anything");
    table.carry();
    assert_eq!(read(&table, 0, "b"), None);
}

#[test]
fn a_member_whose_node_stood_still_asks_for_nothing_at_the_first_beat_after() {
    let mut table = Table::new();
    let beat = u64::try_from(BEAT.as_nanos()).unwrap();
    let mut sends = |at: u64| {
        let done = table.members[0].beat(Time::new(at)).unwrap();
        done.sends().to_vec()
    };
    let start = 1_000;
    assert!(!sends(start).is_empty(), "the first");
    let late = start + beat * 2;
    assert!(!sends(late).is_empty(), "a beat late");
    // It stood still: what it lacks may wait to be read.
    let after = late + beat * 2 + 1;
    assert_eq!(sends(after), []);
    // The beat after asks, however late it is itself.
    let slow = after + beat * 9;
    assert!(!sends(slow).is_empty(), "the next");
    assert_eq!(sends(slow + beat * 9), [], "and it stood still again");
}

/// The members after the first three went on to the next epoch and
/// ran `after` commands there, while the fourth was cut off: none
/// is cut off now, and each said what it holds a few times.
fn crossed(ledger: fn() -> Ledger, after: u8) -> (Table, Height) {
    let mut table = Table::of(ledger);
    table.cut = vec![4];
    for (nonce, key) in (1..).zip(["a", "b", "c", "d"]) {
        table.submit(0, put(nonce, key, b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    let made = change_to(1, &[1, 2, 3, 4]);
    table.submit(0, Order::Change(made).encode());
    table.carry();
    table.expire(&[0, 1, 2]);
    // The next committee made a height of its own already, with no
    // command.
    let ended = Height::new(table.ledger(0).0.get().saturating_sub(1));
    assert_eq!(table.succeeded[..3], [Some(Epoch::new(1)); 3]);
    // The members voted in the epoch that ended.
    let first = Config::new(NodeId::new(1), key(1), vouchers());
    let closed = end(&table, &[1, 2, 3, 4], &[1, 2, 3]);
    let unled = Handover::after(&first, &[], &closed, Scores::default()).ok();
    assert_ne!(table.members[0].handover, unled);
    for nonce in 5..after.saturating_add(5) {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    assert!(table.ledger(0).0 > ended);
    assert_eq!(table.ledger(3).0, Height::ZERO);
    assert_eq!(table.succeeded[3], None);
    table.cut.clear();
    for _ in 0..8 {
        table.say();
    }
    (table, ended)
}

/// Checks that the fourth member of `table` sits in the next epoch
/// with the ledger of the others, and goes on as they do, also
/// after it starts again.
fn goes_on(table: &mut Table, kept: fn(Ledger) -> Ledger) {
    assert_eq!(table.succeeded[3], Some(Epoch::new(1)));
    assert_eq!(table.members[3].config.epoch(), Epoch::new(1));
    assert_eq!(table.members[3].retired(), None);
    // By the same change, whoever each saw close the epoch.
    assert!(table.members[3].handover.is_some());
    assert_eq!(table.members[3].vouchers, table.members[0].vouchers);
    assert!(table.members[3].ahead.is_empty(), "it is there");
    let sits = Message::Sits(Epoch::new(1));
    let said = table.members[3].says();
    assert!(said.contains(&(NodeId::new(1), sits)));
    assert_eq!(table.ledger(3), table.ledger(0));
    assert_eq!(read(table, 3, "a"), Some(b"1".to_vec()), "in the state");
    table.submit(3, put(20, "x", b"1"));
    table.carry();
    table.restart(3, kept);
    table.carry();
    assert_eq!(table.members[3].config.epoch(), Epoch::new(1));
    table.submit(3, put(21, "y", b"1"));
    table.carry();
    table.say();
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(read(table, seat, "x"), Some(b"1".to_vec()), "seat {seat}");
        assert_eq!(read(table, seat, "y"), Some(b"1".to_vec()), "seat {seat}");
    }
}

#[test]
fn a_member_an_epoch_behind_takes_the_state_its_epoch_ended_with() {
    // The only state the others hold is that where the epoch ended.
    let (mut table, ended) = crossed(unwritten, 3);
    assert_eq!(table.leapt[3], Some(ended));
    // It picks the leaders by the votes of the epoch that ended, as
    // the others do: they commit together.
    goes_on(&mut table, |_| unwritten());
    // One that starts again still shows the change to a member an
    // epoch behind, and to no other.
    table.restart(0, |_| unwritten());
    let change = Message::Succeeded(Box::new(end(&table, &[1, 2, 3, 4], &[1, 2, 3])));
    let member = &mut table.members[0];
    let shown = member.ended(Epoch::FIRST);
    assert_eq!(
        shown,
        [change],
        "the epoch began with the state it settled on"
    );
    assert!(member.ended(Epoch::new(1)).is_empty(), "abreast");
    assert!(member.ended(Epoch::new(2)).is_empty(), "ahead");
}

#[test]
fn a_member_an_epoch_behind_takes_a_state_the_next_committee_kept_since() {
    let (mut table, ended) = crossed(keeping, 7);
    let leapt = table.leapt[3].unwrap();
    assert!(leapt > ended, "{leapt:?}");
    // One is shown the state as well, for it is not where the epoch began.
    let shown = table.members[0].ended(Epoch::FIRST);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert_eq!(shown.last(), table.members[0].shown().as_ref());
    let abreast = table.members[0].ended(Epoch::new(1));
    assert_eq!(abreast, [], "abreast");
    goes_on(&mut table, |_| keeping());
}

#[test]
fn a_member_trusts_no_change_its_committee_did_not_make() {
    let mut table = Table::new();
    let from = NodeId::new(2);
    // A change to an epoch that is not the next is none it made.
    let other = Message::Succeeded(Box::new(closed_to(2, &[1, 2, 3])));
    table.tell(0, Told::Heard(from, other));
    assert!(table.members[0].ahead.is_empty());
    let made = Message::Succeeded(Box::new(closed_to(1, &[1, 2, 3])));
    table.tell(0, Told::Heard(from, made));
    assert_eq!(table.members[0].presence(Time::ZERO), None, "it ended");
    let ahead = table.members[0].ahead.until(Epoch::new(1));
    assert_eq!(ahead, [closed_to(1, &[1, 2, 3])]);
    let now = table.now();
    // A member in its own epoch, or one that never ended an epoch,
    // is shown nothing.
    let sits = Message::Sits(Epoch::FIRST);
    let done = table.members[1].handle(now, Told::Heard(from, sits));
    assert!(done.unwrap().sends().is_empty());
}

#[test]
fn a_member_that_learns_its_epoch_ended_asks_the_next_committee_too() {
    let mut table = Table::new();
    let whom = |member: &Member| -> Vec<(NodeId, Message)> {
        let said = member.says().into_iter();
        said.filter(|(_, said)| matches!(said, Message::Sits(_)))
            .collect()
    };
    let sits = |epoch, others: &[u64]| -> Vec<(NodeId, Message)> {
        let others = others.iter().map(|other| NodeId::new(*other));
        others.map(|other| (other, Message::Sits(epoch))).collect()
    };
    assert_eq!(whom(&table.members[0]), sits(Epoch::FIRST, &[2, 3, 4]));
    // The first, the second and the third stay, and the fifth is new.
    let made = Message::Succeeded(Box::new(closed_to(1, &[1, 2, 3, 5])));
    table.tell(0, Told::Heard(NodeId::new(2), made));
    assert_eq!(whom(&table.members[0]), sits(Epoch::new(1), &[2, 3, 4, 5]));
}

/// Checks that the fifth node of `table` sits in the next epoch,
/// where the fourth does not, and that the commands it is given
/// run.
fn sits(table: &mut Table) {
    let next = Some(Epoch::new(1));
    assert_eq!(table.succeeded[4], next);
    assert_eq!(table.members[4].retired(), None);
    assert_eq!(table.members[3].retired(), next);
    assert_eq!(table.ledger(4), table.ledger(0));
    table.submit(4, put(30, "z", b"1"));
    table.carry();
    table.say();
    for seat in [0, 1, 2, 4] {
        assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
        assert_eq!(read(table, seat, "z"), Some(b"1".to_vec()), "seat {seat}");
    }
}

#[test]
fn a_node_the_next_committee_takes_in_follows_the_epoch_before_until_it_ends() {
    let mut table = Table::new();
    for (nonce, key) in (1..).zip(["a", "b", "c", "d"]) {
        table.submit(0, put(nonce, key, b"1"));
        table.carry();
    }
    // It makes no block of the committee it is not in, and takes
    // in theirs.
    table.join();
    for _ in 0..4 {
        table.say();
    }
    assert_eq!(table.ledger(4), table.ledger(0));
    assert_eq!(table.succeeded[4], None);
    // The others let the blocks that end the epoch go as they go
    // on: what it lacks of them, the state has.
    table.submit(0, change(1, &[1, 2, 3, 5]));
    table.carry();
    for nonce in 5..8 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    for _ in 0..8 {
        table.say();
    }
    sits(&mut table);
}

#[test]
fn a_node_that_starts_after_the_epoch_it_was_to_follow_ended_takes_the_state() {
    let mut table = Table::new();
    for (nonce, key) in (1..).zip(["a", "b", "c", "d"]) {
        table.submit(0, put(nonce, key, b"1"));
        table.carry();
    }
    table.submit(0, change(1, &[1, 2, 3, 5]));
    table.carry();
    for nonce in 5..8 {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    table.join();
    for _ in 0..8 {
        table.say();
    }
    assert!(table.leapt[4].is_some());
    sits(&mut table);
}

#[test]
fn members_run_ahead_what_they_then_commit() {
    let mut table = Table::when(unwritten, plain, When::Apart);
    for nonce in 1..=12 {
        table.submit(usize::from(nonce % 4), put(nonce, "a", &[nonce]));
        table.carry();
    }
    let settled = table.settled[0].iter();
    let committed: Vec<_> = settled.map(|one| (one.height(), one.time())).collect();
    let ahead = &table.ahead;
    assert!(ahead.len() >= 6, "{ahead:?} of {committed:?}");
    assert!(ahead.iter().all(|one| committed.contains(one)), "{ahead:?}");
    for seat in 0..4 {
        assert_eq!(table.ledger(seat), table.ledger(0));
        assert_eq!(applied(&table.ran(seat)), 12);
        let holding = table.members[seat].holding();
        assert_eq!(holding.ledger().attested(), holding.ledger().afresh());
    }
}
