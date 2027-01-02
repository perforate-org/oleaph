//! Four members that show each other their blocks, one of them behind.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::convert::Infallible;

use oleaph_beacon::Talk;
use oleaph_consensus::NodeId;
use proptest::prelude::*;

use super::{AUTHORS, BURST, Held, Message, Reach, Reply, Waits, asks};
use crate::checkpoint::{Height, Manifest, Part, Tips};
use crate::dag::{
    Applied, Batch, Block, BlockId, Carried, Certificate, Command, Config, Core, Event, Lean,
    Nonce, Parcel, Payload, Round, Stated,
};
use crate::fixture::{closed_to, dealt, key, vouchers};
use crate::replica::{Ledger, Portion};
use crate::view::{Epoch, Time};
use oleaph_crypto::merkle::{Digest, Path, Twig};
use oleaph_shard::ShardState;

/// The message `reply` makes of the blocks `core` holds, all whole.
fn whole(core: &Core, reply: Option<Reply>) -> Option<Message> {
    let elsewhere = |_| Ok::<_, Infallible>(None);
    let Ok(message) = reply?.message(core, elsewhere);
    message
}

fn answer(core: &Core, asked: &Message) -> Option<Message> {
    whole(core, super::answer(core, asked))
}

/// The block of `round` that the member in `seat` made, as `core` holds
/// it.
fn block_of(core: &Core, seat: usize, round: Round) -> Option<&Block> {
    let (name, _) = core.made(node(seat), round).next()?;
    core.block(name)
}

impl Reach {
    fn tells(&mut self, core: &Core, peer: NodeId, held: &Held) -> Option<Message> {
        let reply = self.told(core, peer, (Round::FIRST, held));
        whole(core, reply)
    }

    fn shows(&mut self, core: &Core, peer: NodeId, name: BlockId) -> Option<Message> {
        let reply = self.show(core, peer, name);
        whole(core, reply)
    }

    fn replies(&mut self, core: &Core, peer: NodeId, asked: &Message) -> Option<Message> {
        let reply = self.answers(core, peer, asked);
        whole(core, reply)
    }
}

/// Four members, each with what it knows the others hold.
struct Table {
    cores: Vec<Core>,
    reach: Vec<Reach>,
    /// The messages on their way: from whom, to whom.
    sent: VecDeque<(usize, usize, Message)>,
    /// How many blocks came with messages, and how many were asked
    /// for by name.
    carried: usize,
    wanted: usize,
    /// What was asked for: a member asks once.
    asked: BTreeSet<(usize, Vec<u8>)>,
}

fn seat_of(member: NodeId) -> usize {
    usize::try_from(member.get().saturating_sub(1)).unwrap()
}

fn node(seat: usize) -> NodeId {
    NodeId::new(u64::try_from(seat).unwrap().saturating_add(1))
}

impl Table {
    fn new() -> Self {
        let cores = (1..=4)
            .map(|member| {
                let config = Config::new(NodeId::new(member), key(member), vouchers());
                Core::new(config.restless())
            })
            .collect();
        Self {
            cores,
            reach: vec![Reach::default(); 4],
            sent: VecDeque::new(),
            carried: 0,
            wanted: 0,
            asked: BTreeSet::new(),
        }
    }

    /// Tells the member in `seat` of `event`: it shows the blocks it
    /// makes to each of `among`, and asks `from` for what it lacks.
    fn tell(&mut self, seat: usize, from: usize, event: Event, among: &[usize]) {
        let step = self.cores[seat].handle(event);
        for block in step.made() {
            for peer in among.iter().filter(|peer| **peer != seat) {
                let apart = Message::parcel(&self.cores[seat], block);
                self.sent.extend(apart.map(|apart| (seat, *peer, apart)));
                let shown =
                    self.reach[seat].shows(&self.cores[seat], node(*peer), block.header().id());
                self.sent.extend(shown.map(|shown| (seat, *peer, shown)));
            }
        }
        for (whom, ask) in asks(&step, step.wanted().iter().map(|cited| cited.id())) {
            let mut bytes = Vec::new();
            ask.encode(&mut bytes).unwrap();
            if !self.asked.insert((seat, bytes)) {
                continue;
            }
            if let Message::Want(names) = &ask {
                self.wanted = self.wanted.saturating_add(names.len());
            }
            let to = whom.map_or(from, seat_of);
            self.sent.push_back((seat, to, ask));
        }
    }

    fn take(&mut self, from: usize, to: usize, message: Message, among: &[usize]) {
        let reply = if matches!(message, Message::More(..)) {
            self.reach[to].replies(&self.cores[to], node(from), &message)
        } else {
            answer(&self.cores[to], &message)
        };
        if let Some(reply) = reply {
            self.sent.push_back((to, from, reply));
        }
        match message {
            Message::Blocks(blocks) => {
                self.carried = self.carried.saturating_add(blocks.len());
                self.reach[to].sent(node(from), &blocks);
                for block in blocks {
                    self.reach[to].heard(&self.cores[to], node(from), block.vertex());
                    self.tell(to, from, Event::Received(Box::new(block)), among);
                }
                for (peer, more) in self.reach[to].onward(&self.cores[to]) {
                    self.sent.push_back((to, seat_of(peer), more));
                }
            }
            Message::Parcel(parcel) => {
                self.tell(to, from, Event::Delivered(node(from), parcel), among);
            }
            Message::Section(_)
            | Message::Lean(_)
            | Message::Want(_)
            | Message::Round(..)
            | Message::All(_)
            | Message::Holds(..)
            | Message::More(..)
            | Message::Need(_)
            | Message::State(..)
            | Message::Part(..)
            | Message::Manifest(..)
            | Message::Chunk(..)
            | Message::Portions(..)
            | Message::Sits(_)
            | Message::Asks(..)
            | Message::Stays(_)
            | Message::Post(_)
            | Message::Succeeded(_)
            | Message::Talk(_)
            | Message::Awaits => {}
        }
    }

    /// How many times a parcel was asked for.
    fn needed(&self) -> usize {
        self.asked
            .iter()
            .filter(|(_, bytes)| matches!(Message::decode(bytes), Ok(Message::Need(_))))
            .count()
    }

    /// Runs the members `among` until each has made a block of
    /// `round`: a member that waits with nothing on its way gives up
    /// waiting for its round's leader.
    fn run(&mut self, among: &[usize], round: u64) {
        for seat in among {
            self.tell(*seat, *seat, Event::Start, among);
        }
        for _ in 0..100_000 {
            let there = |seat: &usize| self.cores[*seat].round() >= Round::new(round);
            if among.iter().all(there) {
                return;
            }
            self.turn(among);
        }
        panic!("the members do not reach round {round}");
    }

    /// The next message arrives, or with none on its way the members
    /// `among` give up waiting.
    fn turn(&mut self, among: &[usize]) {
        match self.sent.pop_front() {
            Some((from, to, message)) if among.contains(&to) => {
                self.take(from, to, message, among);
            }
            Some(_) => {}
            None => among.iter().for_each(|seat| {
                let waited = self.cores[*seat].round().next().unwrap();
                self.tell(*seat, *seat, Event::Expired(waited), among);
            }),
        }
    }

    /// Delivers what is on its way: the members `among` take the
    /// blocks in, and the others answer what they are asked.
    fn settle(&mut self, among: &[usize]) {
        while let Some((from, to, message)) = self.sent.pop_front() {
            if among.contains(&to) {
                self.take(from, to, message, among);
            } else if let Some(reply) = answer(&self.cores[to], &message) {
                self.sent.push_back((to, from, reply));
            }
        }
    }
}

fn rounds(message: &Message) -> Vec<u64> {
    let Message::Blocks(blocks) = message else {
        return Vec::new();
    };
    blocks
        .iter()
        .map(|block| block.header().round().get())
        .collect()
}

#[test]
fn members_that_hear_each_other_ask_for_nothing() {
    let mut table = Table::new();
    table.run(&[0, 1, 2, 3], 12);
    assert_eq!(table.wanted, 0);
    // Each block goes to each of the others once: a member shows no
    // block twice, and none that the other showed it.
    let made: usize = (0..4)
        .map(|seat| usize::try_from(table.cores[seat].round().get()).unwrap())
        .sum();
    assert!(table.carried <= made * 3, "{} of {made}", table.carried);
}

/// The authors of the blocks `message` carries, each once.
fn authors(message: &Message) -> BTreeSet<NodeId> {
    let Message::Blocks(blocks) = message else {
        return BTreeSet::new();
    };
    blocks.iter().map(|block| block.header().author()).collect()
}

#[test]
fn a_member_that_missed_blocks_is_shown_the_authors_own_with_the_next() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 9);
    table.sent.clear();
    let own = table.cores[0].round();
    let last = block_of(&table.cores[0], 0, own).unwrap();
    let last = last.header().id();
    // The fourth member holds nothing. The first shows it its last
    // block, after all it made before, the earliest first: the others'
    // blocks are theirs to show.
    let mut fresh = Reach::default();
    let shown = fresh.shows(&table.cores[0], node(3), last).unwrap();
    assert_eq!(rounds(&shown), (1..=own.get()).collect::<Vec<_>>());
    assert_eq!(authors(&shown), BTreeSet::from([node(0)]));
    // The member takes them in, asks for the others' it lacks, and
    // holds the block.
    table.take(0, 3, shown, &[3]);
    table.settle(&[3]);
    assert!(table.wanted > 0);
    assert!(table.cores[3].block(last).is_some());
    // It is taken to hold what it was shown: nothing is shown again.
    assert_eq!(fresh.shows(&table.cores[0], node(3), last), None);
    // Of a block the first member does not hold it shows nothing.
    let none = BlockId::new([7; 32]);
    assert_eq!(fresh.shows(&table.cores[0], node(3), none), None);
}

#[test]
fn a_long_way_behind_comes_a_burst_at_a_time() {
    let mut table = Table::new();
    let burst = u64::try_from(BURST).unwrap();
    table.run(&[0, 1, 2], burst + 6);
    table.sent.clear();
    let own = table.cores[0].round();
    let last = block_of(&table.cores[0], 0, own).unwrap();
    let last = last.header().id();
    let mut fresh = Reach::default();
    let first = fresh.shows(&table.cores[0], node(3), last).unwrap();
    assert_eq!(rounds(&first), (1..=burst).collect::<Vec<_>>());
    let rest = fresh.shows(&table.cores[0], node(3), last).unwrap();
    assert_eq!(rounds(&rest), (burst + 1..=own.get()).collect::<Vec<_>>());
    assert_eq!(fresh.shows(&table.cores[0], node(3), last), None);
}

/// How far the blocks of the first three members are held.
fn upto(rounds: [u64; 3]) -> Held {
    let seats = (0..3).map(node);
    seats.zip(rounds.map(Round::new)).collect()
}

#[test]
fn an_author_whose_blocks_still_come_has_none_sent_again() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 9);
    let core = &table.cores[2];
    let mut reach = Reach::default();
    assert_eq!(reach.tells(core, node(3), &upto([2, 2, 2])), None);
    // The first's and the second's came further since: the third's did
    // not, and are lost. It sends its own.
    let sent = reach.tells(core, node(3), &upto([3, 4, 2])).unwrap();
    assert_eq!(authors(&sent), BTreeSet::from([node(2)]));
    assert_eq!(rounds(&sent).first(), Some(&3));
    // They came, and all go on.
    assert_eq!(reach.tells(core, node(3), &upto([4, 5, 5])), None);
    // Of an author it did not name before, nothing says they come.
    let mut other = Reach::default();
    let mut two = upto([2, 2, 2]);
    let _third = two.remove(&node(2));
    assert_eq!(other.tells(core, node(3), &two), None);
    let mut still = upto([3, 3, 1]);
    let _gone = still.remove(&node(2));
    let third = other.tells(core, node(3), &still).unwrap();
    assert_eq!(authors(&third), BTreeSet::from([node(2)]));
    assert_eq!(rounds(&third).first(), Some(&1));
}

#[test]
fn another_authors_blocks_go_once_it_does_not_send_them_itself() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 9);
    let core = &table.cores[0];
    let mut reach = Reach::default();
    assert_eq!(reach.tells(core, node(3), &upto([2, 2, 2])), None);
    // The third's are lost, and the third's to send.
    assert_eq!(reach.tells(core, node(3), &upto([3, 3, 2])), None);
    // It did not: the first does, and no block of those that come.
    let sent = reach.tells(core, node(3), &upto([4, 4, 2])).unwrap();
    assert_eq!(authors(&sent), BTreeSet::from([node(2)]));
    assert_eq!(rounds(&sent).first(), Some(&3));
    // They came as far as it held them: they are lost no more.
    let own = core.holds()[&node(2)].get();
    assert_eq!(reach.tells(core, node(3), &upto([5, 5, own])), None);
    assert_eq!(reach.tells(core, node(3), &upto([6, 6, own])), None);
}

#[test]
fn the_blocks_of_one_that_stopped_fall_to_the_next_that_goes_on() {
    let mut table = Table::new();
    table.run(&[0, 1, 2, 3], 4);
    table.run(&[0, 1, 2], 20);
    let nothing = Held::new();
    // Of a burst it takes in, each is asked for more: its own, and the
    // first those of the fourth too, for it comes after it in turn.
    let more = |seat: usize, peer: usize| {
        let asked = Message::More(Round::FIRST, nothing.clone());
        let mut reach = Reach::default();
        let sent = reach.replies(&table.cores[seat], node(peer), &asked);
        authors(&sent.unwrap())
    };
    assert_eq!(more(0, 2), BTreeSet::from([node(0), node(3)]));
    assert_eq!(more(1, 2), BTreeSet::from([node(1)]));
    // To the first they come from the second.
    assert_eq!(more(1, 0), BTreeSet::from([node(1), node(3)]));
    assert_eq!(more(2, 0), BTreeSet::from([node(2)]));
}

#[test]
fn a_member_asks_no_author_whose_blocks_still_come() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 8);
    let made = |seat: usize, round: u64| {
        let block = block_of(&table.cores[0], seat, Round::new(round));
        block.unwrap().clone()
    };
    let blocks = [made(0, 6), made(1, 3), made(1, 4), made(1, 5), made(1, 7)];
    let [first, third, fourth, fifth, seventh] = &blocks;
    // The fourth stood still: it holds none, and is sent one of the
    // first's, which waits for those before it.
    let core = &mut table.cores[3];
    let at = Time::new;
    let mut waits = Waits::default();
    let _step = core.handle(Event::Received(Box::new(first.clone())));
    waits.heard(node(0), first.header(), at(10));
    waits.heard(node(1), third.header(), at(10));
    let round = first.header().round();
    let ask = |seat: usize| (node(seat), round);
    // The first's of the round came, and the second's are on their way.
    assert_eq!(waits.late(core, at(10), at(20)), [ask(2)]);
    waits.heard(node(1), fourth.header(), at(10));
    waits.heard(node(1), fifth.header(), at(10));
    assert_eq!(waits.late(core, at(20), at(30)), [ask(2)]);
    // No more came of the second either.
    assert_eq!(waits.late(core, at(30), at(40)), [ask(1), ask(2)]);
    // One of a later round came: that of the round was lost.
    waits.heard(node(1), seventh.header(), at(99));
    assert_eq!(waits.late(core, at(40), at(50)), [ask(1), ask(2)]);
}

#[test]
fn a_member_that_catches_up_asks_for_nothing_on_its_way_for_a_while() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 24);
    let made = |seat: usize, round: u64| {
        let block = block_of(&table.cores[0], seat, Round::new(round));
        block.unwrap().clone()
    };
    // The fourth is sent two blocks of late rounds at once, which refer to
    // three that it lacks.
    let late = [made(0, 20), made(1, 20)];
    let own: Vec<Block> = (1..=16).map(|round| made(0, round)).collect();
    let core = &mut table.cores[3];
    let step = core.handle_all(late.map(|block| Event::Received(Box::new(block))));
    let lacked = step.wanted();
    let authors: BTreeSet<NodeId> = lacked.iter().map(|cited| cited.author()).collect();
    assert_eq!(authors, BTreeSet::from([node(0), node(1), node(2)]));
    let first = lacked.iter().filter(|cited| cited.author() == node(0));
    let on_its_way: BTreeSet<BlockId> = first.map(|cited| cited.id()).collect();
    let all: BTreeSet<BlockId> = lacked.iter().map(|cited| cited.id()).collect();
    let rest: BTreeSet<BlockId> = all.difference(&on_its_way).copied().collect();
    let mut waits = Waits::default();
    let beat = |of: &mut Waits, count: u64| {
        let _asks = of.late(core, Time::new(count), Time::new(count + 1));
    };
    assert_eq!(waits.to_ask(core, lacked), all, "none sent any yet");
    // The first's own come one a beat: it asks for those of the others.
    let mut own = own.iter().zip(1..);
    for (block, count) in own.by_ref().take(9) {
        waits.heard(node(0), block.header(), Time::new(99));
        beat(&mut waits, count);
        assert_eq!(waits.to_ask(core, lacked), rest, "beat {count}");
        assert!(waits.takes_in(core));
    }
    // It lets no one keep it waiting for long.
    let (block, count) = own.next().unwrap();
    waits.heard(node(0), block.header(), Time::new(99));
    beat(&mut waits, count);
    assert_eq!(waits.to_ask(core, lacked), all);
    assert!(!waits.takes_in(core));
    // Once none came for a beat it waits no more either way, and what
    // comes then is on its way again.
    beat(&mut waits, count + 1);
    assert_eq!(waits.to_ask(core, lacked), all, "none comes");
    let (next, _) = own.next().unwrap();
    waits.heard(node(0), next.header(), Time::new(99));
    beat(&mut waits, count + 2);
    assert_eq!(waits.to_ask(core, lacked), rest);
    // One that keeps up asks at once.
    assert_eq!(waits.to_ask(&table.cores[0], lacked), all);
    assert!(!waits.takes_in(&table.cores[0]));
}

/// The first three members made blocks of `rounds` rounds, and the fourth holds
/// those of the first three rounds.
fn left_behind(rounds: u64) -> Table {
    let mut table = Table::new();
    table.run(&[0, 1, 2], rounds);
    for round in 1..=3 {
        bring(&mut table, round);
    }
    table
}

/// Brings the fourth member the blocks the others made in `round`.
fn bring(table: &mut Table, round: u64) {
    for seat in 0..3 {
        let block = block_of(&table.cores[0], seat, Round::new(round)).unwrap();
        let received = Event::Received(Box::new(block.clone()));
        let _step = table.cores[3].handle(received);
    }
}

#[test]
fn a_member_far_behind_asks_by_name_for_what_comes_next_once_no_burst_brings_it_on() {
    let mut table = left_behind(110);
    // It is sent a block of the first and the second of each of these rounds:
    // those of the round before are what it lacks.
    let later = [30, 69, 71, 100];
    let blocks = later.into_iter().flat_map(|round| {
        let of = |seat| block_of(&table.cores[0], seat, Round::new(round)).unwrap();
        [0, 1].map(|seat| Event::Received(Box::new(of(seat).clone())))
    });
    let blocks: Vec<_> = blocks.collect();
    let step = table.cores[3].handle_all(blocks);
    let named = |waits: &Waits, core: &Core| -> BTreeSet<u64> {
        let asked = waits.to_ask(core, step.wanted());
        let lacked = step.wanted().iter();
        let asked = lacked.filter(|cited| asked.contains(&cited.id()));
        asked.map(|cited| cited.round().get()).collect()
    };
    let beat = |waits: &mut Waits, core: &Core| {
        let _asks = waits.late(core, Time::ZERO, Time::ZERO);
    };
    // Its DAG reaches the fifth round: a burst brings it to the 69th.
    let next = BTreeSet::from([29, 68]);
    assert_eq!(table.cores[3].reach(), Round::new(5));
    let mut waits = Waits::default();
    assert_eq!(named(&waits, &table.cores[3]), next);
    assert!(!waits.is_brought_on(&table.cores[3]));
    for _ in 0..2 {
        beat(&mut waits, &table.cores[3]);
    }
    assert_eq!(named(&waits, &table.cores[3]), next, "it stands");
    // While its DAG goes on it asks for none, and for a beat after.
    for round in [4, 5] {
        bring(&mut table, round);
    }
    for _ in 0..2 {
        assert_eq!(named(&waits, &table.cores[3]), BTreeSet::new());
        assert!(waits.is_brought_on(&table.cores[3]));
        beat(&mut waits, &table.cores[3]);
    }
    assert_eq!(named(&waits, &table.cores[3]), BTreeSet::from([29, 68, 70]));
    assert!(!waits.is_brought_on(&table.cores[3]));
    // One that keeps up goes on too, and asks for what it lacks.
    let mut abreast = Waits::leapt(0);
    assert_eq!(
        named(&abreast, &table.cores[0]),
        BTreeSet::from([29, 68, 70, 99])
    );
    assert!(abreast.is_brought_on(&table.cores[0]));
    beat(&mut abreast, &table.cores[0]);
    assert!(abreast.is_brought_on(&table.cores[0]));
    beat(&mut abreast, &table.cores[0]);
    assert!(!abreast.is_brought_on(&table.cores[0]));
}

#[test]
fn blocks_that_bring_a_member_on_too_slowly_do_so_for_so_long_only() {
    for (took, last) in [(0, 64), (60, 64), (70, 74)] {
        climbs_for_as_long(took, last);
    }
}

/// Has a member that took a state for `took` beats go by blocks that bring it on
/// by a round a beat: it does up to the round before `last`, and then no more.
fn climbs_for_as_long(took: u32, last: u64) {
    let mut table = left_behind(150);
    let far = [0, 1].map(|seat| {
        let block = block_of(&table.cores[0], seat, Round::new(145)).unwrap();
        Event::Received(Box::new(block.clone()))
    });
    let _step = table.cores[3].handle_all(far);
    let mut waits = Waits::leapt(took);
    let beat = |of: &mut Waits, core: &Core| {
        let _asks = of.late(core, Time::ZERO, Time::ZERO);
    };
    for round in 4..last {
        assert!(waits.is_brought_on(&table.cores[3]), "round {round}");
        bring(&mut table, round);
        beat(&mut waits, &table.cores[3]);
    }
    assert!(!waits.is_brought_on(&table.cores[3]), "a round a beat");
    // To stand for a while does not start it over.
    for _ in 0..3 {
        beat(&mut waits, &table.cores[3]);
    }
    bring(&mut table, last);
    assert!(!waits.is_brought_on(&table.cores[3]));
    // Once it is near the others it does.
    for round in (last..=114).skip(1) {
        bring(&mut table, round);
    }
    assert!(!table.cores[3].lags());
    beat(&mut waits, &table.cores[3]);
    bring(&mut table, 115);
    assert!(waits.is_brought_on(&table.cores[3]));
}

#[test]
fn a_member_lags_thirty_two_rounds_behind_as_many_as_include_an_honest_one() {
    for (round, lags) in [(36, false), (37, true)] {
        let mut table = left_behind(40);
        for (seat, is_enough) in [(0, false), (1, true)] {
            let block = block_of(&table.cores[0], seat, Round::new(round)).unwrap();
            let received = Event::Received(Box::new(block.clone()));
            let _step = table.cores[3].handle(received);
            assert_eq!(table.cores[3].lags(), lags && is_enough, "{round}");
        }
        assert!(table.cores[3].catches_up());
    }
}

#[test]
fn a_block_that_another_passes_on_tells_nothing_of_its_authors_own() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 6);
    let made = |seat: usize, round: u64| {
        let block = block_of(&table.cores[0], seat, Round::new(round));
        *block.unwrap().header()
    };
    let mut waits = Waits::default();
    waits.heard(node(0), &made(0, 6), Time::new(10));
    waits.heard(node(0), &made(1, 3), Time::new(10));
    let asked = waits.late(&table.cores[3], Time::new(10), Time::new(20));
    let asked: Vec<NodeId> = asked.into_iter().map(|(whom, _)| whom).collect();
    assert_eq!(asked, [node(0), node(1), node(2)]);
}

#[test]
fn a_member_asks_for_what_a_block_refers_to_and_is_answered() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 6);
    table.sent.clear();
    let own = table.cores[0].round();
    let last: Block = block_of(&table.cores[0], 0, own).unwrap().clone();
    // The fourth member is sent the others' last blocks alone, and
    // asks the sender of each for what it refers to, and for what
    // those refer to, until it holds them all.
    table.tell(3, 0, Event::Received(Box::new(last.clone())), &[3]);
    assert_eq!(table.wanted, last.cited().len());
    for seat in [1, 2] {
        let round = table.cores[seat].round();
        let block = block_of(&table.cores[seat], seat, round).unwrap();
        table.tell(3, seat, Event::Received(Box::new(block.clone())), &[3]);
    }
    table.settle(&[3]);
    assert!(table.cores[3].block(last.header().id()).is_some());
    assert!(table.wanted > last.cited().len());
    // Blocks ask for nothing, and one who holds none of what is asked
    // for sends none.
    let blocks = Message::Blocks(vec![last.clone()]);
    assert_eq!(answer(&table.cores[0], &blocks), None);
    let unknown = Message::Want(BTreeSet::from([BlockId::new([7; 32])]));
    assert_eq!(answer(&table.cores[0], &unknown), None);
    // The blocks of a round are had by their author and round.
    let asked = Message::Round(node(0), own);
    assert_eq!(
        answer(&table.cores[0], &asked),
        Some(Message::Blocks(vec![last]))
    );
    let later = Message::Round(node(0), Round::new(99));
    assert_eq!(answer(&table.cores[0], &later), None);
    let other = Message::Round(node(3), own);
    assert_eq!(answer(&table.cores[0], &other), None);
    // And all it holds of a round by the round.
    let before = own.before().unwrap();
    let all = answer(&table.cores[0], &Message::All(before)).unwrap();
    let Message::Blocks(held) = &all else {
        panic!("blocks");
    };
    let authors: BTreeSet<NodeId> = held.iter().map(|block| block.header().author()).collect();
    assert_eq!(authors, BTreeSet::from([node(0), node(1), node(2)]));
    assert_eq!(rounds(&all), vec![before.get(); 3]);
    assert_eq!(answer(&table.cores[0], &Message::All(Round::new(99))), None);
}

/// `message` reads as it was written, neither with more nor with less.
fn reads_back(message: Message) {
    let mut bytes = Vec::new();
    message.encode(&mut bytes).unwrap();
    assert_eq!(Message::decode(&bytes), Ok(message));
    bytes.push(0);
    assert!(Message::decode(&bytes).is_err());
    let _two = (bytes.pop(), bytes.pop());
    assert!(Message::decode(&bytes).is_err());
}

#[test]
fn what_members_say_of_their_secrets_reads_as_it_was_written() {
    let (root, hands) = dealt(3);
    reads_back(Message::Talk(Talk::Hand(root, Box::new(hands[1].clone()))));
    reads_back(Message::Talk(Talk::Unopened(Vec::new())));
}

#[test]
fn a_message_reads_as_it_was_written() {
    let mut table = Table::new();
    table.run(&[0, 1, 2, 3], 5);
    let blocks: Vec<Block> = (1..=3)
        .filter_map(|round| block_of(&table.cores[0], 1, Round::new(round)))
        .cloned()
        .collect();
    assert_eq!(blocks.len(), 3);
    let names: BTreeSet<BlockId> = blocks.iter().map(|block| block.header().id()).collect();
    // The certificate's own tests read one with headers.
    let applied = Applied::new(Height::new(3), Digest::new([5; 32]));
    let certificate = Certificate::of(applied, &[]);
    let outline = Ledger::new(ShardState::default()).outline();
    let chunks = [b"one".as_slice(), b"two"];
    let manifest = Manifest::over(chunks, listed(), Digest::new([6; 32]));
    let leaves: Vec<_> = (0_u8..9).map(|key| (vec![key], vec![7; 9])).collect();
    let whole = |leaf: &[_]| Twig::over(leaf, |content| Some(Digest::of(content)));
    let twigs: Vec<_> = leaves.chunks(1).filter_map(whole).collect();
    let (_, ways) = Twig::unfold(&twigs).unwrap();
    let way = ways[8].clone();
    let hashes: Vec<_> = twigs.iter().map(Twig::hash).collect();
    let mut portions: Vec<_> = twigs.into_iter().map(Portion::Twig).collect();
    portions.push(Portion::Leaves(leaves[..2].to_vec()));
    let height = Height::new(u64::MAX);
    let commands = [vec![1; 9], Vec::new()].map(|bytes| Command::new(bytes).unwrap());
    let batch = Batch::fill(&mut commands.into());
    let laden = block_of(&table.cores[0], 0, Round::new(1)).cloned();
    let laden = laden.unwrap().carrying(batch.clone());
    let section = batch.sections()[0].clone();
    let member = Config::new(node(0), key(1), vouchers());
    let stay = member.stays(Nonce::new([7; Nonce::LEN])).unwrap();
    for message in [
        Message::State(Box::new(Stated::new(certificate, outline))),
        Message::Part(height, Part::Manifest),
        Message::Part(height, Part::Chunk(u32::MAX)),
        Message::Part(height, Part::Keys(Path::TOP, Tips::default())),
        Message::Part(height, Part::Keys(way.clone(), Tips::of(hashes))),
        Message::Portions(height, Path::TOP, portions),
        Message::Portions(height, way.clone(), vec![Portion::Leaves(leaves)]),
        Message::Portions(height, way, Vec::new()),
        Message::Manifest(height, manifest),
        Message::Chunk(height, 7, vec![3; 1000]),
        Message::Chunk(Height::ZERO, 0, Vec::new()),
        Message::Sits(Epoch::new(u64::MAX)),
        Message::Asks(Epoch::new(u64::MAX), Nonce::new([7; Nonce::LEN])),
        Message::Stays(Box::new(stay)),
        Message::Post(vec![5; 300]),
        Message::Post(vec![5; Parcel::LIMIT]),
        Message::Succeeded(Box::new(closed_to(1, &[1, 2, 3]))),
        Message::Awaits,
        Message::Blocks(blocks),
        Message::Blocks(Vec::new()),
        Message::Want(names),
        Message::Round(node(2), Round::new(u64::MAX)),
        Message::holds(&table.cores[0]),
        Message::All(Round::new(7)),
        Message::Holds(Round::new(u64::MAX), BTreeMap::new()),
        Message::Section(section),
        Message::Lean(Box::new(Lean::of(&laden))),
        Message::Parcel(load(1)),
        Message::Parcel(Parcel::new(&vec![9; Parcel::LIMIT]).unwrap()),
        Message::Need(load(1).named()),
        Message::Need(Carried::new(u32::MAX, Digest::new([0xFF; 32]))),
    ] {
        reads_back(message);
    }
    assert!(Message::decode(&[19]).is_err(), "no such message");
    // A part is the manifest, a chunk or some of the keys.
    let mut part = Vec::new();
    let asked = Message::Part(Height::new(1), Part::Manifest);
    asked.encode(&mut part).unwrap();
    assert_eq!(part.pop(), Some(0));
    part.push(3);
    assert!(Message::decode(&part).is_err(), "no such part");
    // Bytes that travel with a block are no parcel, nor are more than
    // a parcel holds, whatever follows.
    for len in [Command::LIMIT, Parcel::LIMIT + 1] {
        let mut bytes = vec![5];
        bytes.extend(u32::try_from(len).unwrap().to_le_bytes());
        bytes.extend(vec![9; len]);
        assert!(Message::decode(&bytes).is_err(), "{len} bytes");
    }
    // Nor is an order.
    let mut long = Vec::new();
    let order = Message::Post(vec![5; Parcel::LIMIT + 1]);
    order.encode(&mut long).unwrap();
    assert!(Message::decode(&long).is_err());
    // A burst at most.
    let most = u32::try_from(BURST).unwrap();
    let mut over = vec![1];
    over.extend((most + 1).to_le_bytes());
    over.extend(vec![0; (BURST + 1) * 32]);
    assert!(Message::decode(&over).is_err());
    let mut full = vec![1];
    full.extend(most.to_le_bytes());
    full.extend((0..BURST).flat_map(|name| [u8::try_from(name).unwrap(); 32]));
    let Ok(Message::Want(read)) = Message::decode(&full) else {
        panic!("a full burst of names");
    };
    assert_eq!(read.len(), BURST);
}

/// The chunks of a small graph.
fn listed() -> Vec<oleaph_graph::Listed> {
    let mut graph = oleaph_graph::Partitions::default();
    let (vgp, labels) = (oleaph_graph::Vgp::new(3), Vec::new());
    let vertex = oleaph_graph::Change::AddNode { vgp, labels };
    let _added = graph.apply(&vertex).unwrap();
    oleaph_graph::Roots::of(&graph).chunks(&graph)
}

/// A parcel a byte longer than a quarter of a batch, of `tag`.
fn load(tag: u8) -> Parcel {
    Parcel::new(&vec![tag; (Batch::LIMIT >> 2) + 1]).unwrap()
}

/// The block of `core` that names the parcel `named`.
fn naming(core: &Core, named: Carried) -> Option<&Block> {
    (1..=core.round().get())
        .flat_map(|round| core.of(Round::new(round)))
        .filter_map(|(name, _)| core.block(name))
        .find(|block| block.header().payload() == Payload::External(named))
}

#[test]
fn only_the_last_block_shown_goes_without_its_commands() {
    let mut table = Table::new();
    table.run(&[0, 1, 2, 3], 6);
    let core = &table.cores[0];
    let name = |round| block_of(core, 0, Round::new(round)).unwrap().header().id();
    let (first, last) = (name(1), name(2));
    let lean = Message::Lean(Box::new(Lean::of(core.block(last).unwrap())));
    let shown = Reply::Blocks(vec![first, last]).lean(core, last);
    assert_eq!(
        shown,
        (Some(Reply::Blocks(vec![first])), Some(lean.clone()))
    );
    let alone = Reply::Blocks(vec![last]).lean(core, last);
    assert_eq!(alone, (None, Some(lean)));
    // When there are more before it than go at once, it goes later.
    let more = Reply::Blocks(vec![first]);
    assert_eq!(more.clone().lean(core, last), (Some(more), None));
}

#[test]
fn a_parcel_comes_with_the_block_that_names_it() {
    let mut table = Table::new();
    let all = [0, 1, 2, 3];
    let given = load(1);
    table.tell(0, 0, Event::given(given.clone()), &all);
    table.run(&all, 6);
    for core in &table.cores {
        assert_eq!(core.parcel(given.named()), Some(&given), "{}", core.node());
        assert!(naming(core, given.named()).is_some(), "{}", core.node());
    }
    assert_eq!(table.needed(), 0, "none had to ask for it");
    // A block that names none sends none.
    let bare = block_of(&table.cores[1], 1, Round::new(1)).unwrap();
    assert_eq!(Message::parcel(&table.cores[1], bare), None);
    let named = naming(&table.cores[1], given.named()).unwrap();
    assert_eq!(
        Message::parcel(&table.cores[1], named),
        Some(Message::Parcel(given))
    );
}

#[test]
fn a_member_asks_the_author_for_the_parcel_a_block_names() {
    let mut table = Table::new();
    let given = load(1);
    table.tell(0, 0, Event::given(given.clone()), &[0, 1, 2]);
    table.run(&[0, 1, 2], 6);
    table.sent.clear();
    // The fourth member is sent the last block of the second, and asks
    // for what it reaches: the block that names the parcel, and then,
    // of its author, the parcel.
    let own = table.cores[1].round();
    let last: Block = block_of(&table.cores[1], 1, own).unwrap().clone();
    table.tell(3, 1, Event::Received(Box::new(last)), &[3]);
    for seat in [0, 2] {
        let round = table.cores[seat].round();
        let block = block_of(&table.cores[seat], seat, round).unwrap();
        table.tell(3, seat, Event::Received(Box::new(block.clone())), &[3]);
    }
    table.settle(&[3]);
    assert_eq!(table.needed(), 1);
    assert_eq!(table.cores[3].parcel(given.named()), Some(&given));
    assert!(naming(&table.cores[3], given.named()).is_some());
    // One that does not hold it sends none, and a parcel asks for
    // nothing.
    let asked = Message::Need(given.named());
    assert_eq!(
        answer(&table.cores[2], &asked),
        Some(Message::Parcel(given.clone()))
    );
    let unknown = Message::Need(load(2).named());
    assert_eq!(answer(&table.cores[2], &unknown), None);
    assert_eq!(answer(&table.cores[2], &Message::Parcel(given)), None);
}

/// The bytes that say `authors` hold blocks up to round 1, as written.
fn holding(authors: impl IntoIterator<Item = u64>) -> Vec<u8> {
    let authors: Vec<u64> = authors.into_iter().collect();
    let mut bytes = vec![3];
    bytes.extend(7_u64.to_le_bytes());
    bytes.extend(u32::try_from(authors.len()).unwrap().to_le_bytes());
    for author in authors {
        bytes.extend(author.to_le_bytes());
        bytes.extend(1_u64.to_le_bytes());
    }
    bytes
}

#[test]
fn how_far_blocks_are_held_names_each_author_once_in_order() {
    let most = u64::try_from(AUTHORS).unwrap();
    let Ok(Message::Holds(first, full)) = Message::decode(&holding(1..=most)) else {
        panic!("as many authors as may be");
    };
    assert_eq!(first, Round::new(7), "the first round kept");
    assert_eq!(full.len(), AUTHORS);
    assert_eq!(full.get(&node(0)), Some(&Round::new(1)));
    assert!(Message::decode(&holding(1..=most + 1)).is_err());
    assert!(Message::decode(&holding([1, 3])).is_ok());
    assert!(Message::decode(&holding([3, 1])).is_err());
    assert!(Message::decode(&holding([2, 2])).is_err());
}

#[test]
fn a_member_says_how_far_it_holds_blocks_and_is_sent_what_it_missed() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 6);
    table.sent.clear();
    // It holds each member's blocks up to the last that came, and
    // none of the fourth, which made none.
    let held = table.cores[0].holds();
    assert_eq!(held.get(&node(0)), Some(&table.cores[0].round()));
    assert_eq!(held.get(&node(3)), None);
    assert_eq!(held.len(), 3);
    let first = table.cores[0].first_kept();
    assert_eq!(Message::holds(&table.cores[0]), Message::Holds(first, held));
    let after: Vec<u64> = table.cores[0]
        .since(Round::new(3))
        .map(|(_, block)| block.header().round().get())
        .collect();
    assert!(after.len() >= 3 && after.is_sorted(), "{after:?}");
    assert!(after.iter().all(|round| *round > 3), "{after:?}");
    assert_eq!(table.cores[0].since(Round::new(u64::MAX)).count(), 0);
    // The fourth says it holds nothing. What the first held when it
    // last said so comes, which is nothing the first time: a block
    // that came since may be on its way. Its own come first, and the
    // others' when they still did not come.
    let nothing = table.cores[3].holds();
    let mut reach = Reach::default();
    assert_eq!(reach.tells(&table.cores[0], node(3), &nothing), None);
    let early = reach.tells(&table.cores[0], node(3), &nothing).unwrap();
    assert_eq!(authors(&early), BTreeSet::from([node(0)]));
    let sent = reach.tells(&table.cores[0], node(3), &nothing).unwrap();
    let came = rounds(&sent);
    let all = table.cores[0].since(Round::FIRST).count();
    assert_eq!(came.len(), all);
    assert!(came.is_sorted(), "{came:?}");
    // What it was sent it is shown: the last block brings none of it.
    let own = table.cores[0].round();
    let last = block_of(&table.cores[0], 0, own).unwrap().clone();
    assert_eq!(
        reach.shows(&table.cores[0], node(3), last.header().id()),
        None
    );
    // One that says it holds them all is shown none of them either.
    let mut other = Reach::default();
    let whole = table.cores[0].holds();
    assert_eq!(other.tells(&table.cores[0], node(3), &whole), None);
    assert_eq!(
        other.shows(&table.cores[0], node(3), last.header().id()),
        None
    );
    // It takes them in, says so, and is sent no more.
    table.take(0, 3, sent, &[3]);
    let now = table.cores[3].holds();
    assert_eq!(now.get(&node(0)), Some(&own));
    let said = Message::Holds(Round::FIRST, now);
    assert_eq!(reach.replies(&table.cores[0], node(3), &said), None);
    // What it asks for by round it is sent whatever it was shown.
    let asked = Message::Round(node(0), own);
    assert_eq!(
        reach.replies(&table.cores[0], node(3), &asked),
        Some(Message::Blocks(vec![last]))
    );
    // One that holds the first member's blocks and lacks another's is
    // sent those alone.
    let mut partly = table.cores[0].holds();
    let _second = partly.insert(node(1), Round::new(2));
    assert_eq!(reach.tells(&table.cores[0], node(3), &partly), None);
    let rest = reach.tells(&table.cores[0], node(3), &partly).unwrap();
    let Message::Blocks(blocks) = &rest else {
        panic!("blocks");
    };
    assert!(
        blocks
            .iter()
            .all(|block| block.header().author() == node(1))
    );
    assert_eq!(rounds(&rest).first(), Some(&3));
}

#[test]
fn one_back_is_sent_what_it_lacks_though_another_stopped_long_ago() {
    // The fourth stops after more rounds than a burst has blocks, and the
    // others go on.
    let mut table = Table::new();
    let stopped = u64::try_from(BURST).unwrap() + 6;
    table.run(&[0, 1, 2, 3], stopped);
    table.run(&[0, 1, 2], stopped + 30);
    let core = &table.cores[0];
    // The third started again since. It keeps no block of the rounds in
    // which the fourth made any, and lacks the others' last.
    let first = core.round().before().and_then(Round::before).unwrap();
    let mut held = core.holds();
    let _stopped = held.remove(&node(3));
    let _behind = held.insert(node(0), first);
    let said = Message::Holds(first, held.clone());
    let mut reach = Reach::default();
    assert_eq!(reach.replies(core, node(2), &said), None);
    let sent = reach.replies(core, node(2), &said).expect("what it lacks");
    assert_eq!(authors(&sent), BTreeSet::from([node(0)]));
    let after = first.get();
    assert_eq!(rounds(&sent), [after + 1, after + 2]);
    // Nor is it sent more of what it says it holds than before.
    let stale = held.insert(node(3), Round::new(1));
    assert_eq!(stale, None);
    let again = reach.replies(core, node(2), &Message::Holds(first, held));
    assert_eq!(again, Some(sent), "nor any the fourth made before that");
    // With its next block the first shows it none of those either.
    let mut fresh = Reach::default();
    let none = Message::Holds(first, Held::new());
    assert_eq!(fresh.replies(core, node(2), &none), None);
    let last = block_of(core, 0, core.round()).unwrap().header().id();
    let shown = fresh.shows(core, node(2), last).expect("its own");
    assert_eq!(rounds(&shown), [after, after + 1, after + 2]);
}

#[test]
fn one_that_sends_a_block_is_shown_none_of_those_it_reaches() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 6);
    let core = &table.cores[0];
    // One of the second's blocks that refers to one of the first's: the
    // second holds that, and is not known to hold the next.
    let of_first = |block: &Block| {
        let mut cited = block.cited().iter();
        cited.find(|cited| cited.author() == node(0)).copied()
    };
    let (sent, last) = (2..6)
        .filter_map(|round| block_of(core, 1, Round::new(round)))
        .find_map(|block| Some((block, of_first(block)?)))
        .unwrap();
    let next = block_of(core, 0, last.round().next().unwrap()).unwrap();
    let mut reach = Reach::default();
    reach.heard(core, node(1), sent.vertex());
    assert!(reach.shows(core, node(1), last.id()).is_none());
    let news = reach.shows(core, node(1), next.header().id()).unwrap();
    assert_eq!(rounds(&news), [next.header().round().get()]);
}

#[test]
fn a_member_hears_how_far_each_other_holds_its_own_blocks() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 6);
    let mut reach = Reach::default();
    assert_eq!(reach.said().count(), 0);
    let held = table.cores[1].holds();
    let _sent = reach.tells(&table.cores[0], node(1), &held);
    let said: Vec<(NodeId, Round)> = reach.said().collect();
    assert_eq!(said, [(node(1), table.cores[1].round())]);
}

#[test]
fn what_a_member_missed_comes_a_burst_at_a_time() {
    let mut table = Table::new();
    let burst = u64::try_from(BURST).unwrap();
    table.run(&[0, 1, 2], burst + 6);
    let nothing = table.cores[3].holds();
    let mut reach = Reach::default();
    assert_eq!(reach.tells(&table.cores[0], node(3), &nothing), None);
    let sent = reach.tells(&table.cores[0], node(3), &nothing).unwrap();
    assert_eq!(rounds(&sent), (1..=burst).collect::<Vec<_>>());
    assert_eq!(authors(&sent), BTreeSet::from([node(0)]));
}

#[test]
fn one_far_behind_takes_in_all_it_missed_a_round_trip_a_burst() {
    let mut table = Table::new();
    let burst = u64::try_from(BURST).unwrap();
    table.run(&[0, 1, 2], 3 * burst);
    table.sent.clear();
    // It says twice what it holds: that each of the others sends it a
    // burst of its blocks, and what it takes in asks for the next.
    let nothing = table.cores[3].holds();
    for seat in 0..3 {
        let core = &table.cores[seat];
        assert_eq!(table.reach[seat].tells(core, node(3), &nothing), None);
        let sent = table.reach[seat].tells(core, node(3), &nothing).unwrap();
        table.sent.push_back((seat, 3, sent));
    }
    while let Some((from, to, message)) = table.sent.pop_front() {
        // What it asks for by name does not come: it needs none of it.
        if !matches!(message, Message::Want(_)) {
            table.take(from, to, message, &[3]);
        }
    }
    let held = table.cores[3].holds();
    for seat in 0..3 {
        let own = table.cores[seat].round();
        assert_eq!(held.get(&node(seat)), Some(&own), "seat {seat}");
    }
}

#[test]
fn one_that_asks_for_more_is_sent_none_of_the_rounds_it_let_go_of() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 20);
    let core = &table.cores[0];
    let own = core.round();
    // It went on with the others, without the first's blocks after the
    // second, and lets go of those before the tenth.
    let mut held = core.holds();
    let _first = held.insert(node(0), Round::new(2));
    let mut reach = Reach::default();
    let asked = Message::More(Round::new(10), held);
    let sent = reach.replies(core, node(3), &asked).unwrap();
    let kept: Vec<u64> = (10..=own.get()).collect();
    assert_eq!(rounds(&sent), kept);
}

#[test]
fn a_burst_asks_for_the_next_once_it_is_taken_in() {
    let mut table = Table::new();
    let burst = u64::try_from(BURST).unwrap();
    table.run(&[0, 1, 2], burst + 6);
    let core = &table.cores[0];
    let blocks: Vec<Block> = (1..=burst)
        .map(|round| block_of(core, 1, Round::new(round)).unwrap().clone())
        .collect();
    let mut reach = Reach::default();
    // Less than a burst is all there is.
    reach.sent(node(1), &blocks[1..]);
    assert_eq!(reach.onward(core), []);
    // A burst it does not hold yet waits until it does, and then asks
    // for the next once.
    reach.sent(node(1), &blocks);
    assert_eq!(reach.onward(&table.cores[3]), []);
    assert_eq!(
        reach.onward(core),
        [(node(1), Message::More(core.first_kept(), core.holds()))]
    );
    assert_eq!(reach.onward(core), []);
}

#[test]
fn a_member_asks_for_the_blocks_of_a_round_that_do_not_come() {
    let mut table = Table::new();
    table.run(&[0, 1, 2], 6);
    let core = &table.cores[0];
    let own = core.round();
    // The rounds of the blocks that the fourth passes on to it.
    let mut later = Table::new();
    later.run(&[0, 1, 2], own.get() + 1);
    let passed = |round: Round| {
        let block = block_of(&later.cores[0], 0, round);
        *block.unwrap().header()
    };
    let at = Time::new;
    // It holds the first three members' blocks of the round before
    // its last, and none of the fourth.
    let before = own.before().unwrap();
    assert_eq!(core.absent(before).collect::<Vec<_>>(), [node(3)]);
    let mut waits = Waits::default();
    waits.heard(node(3), &passed(before), at(10));
    // An earlier round's block that comes later starts no wait.
    waits.heard(node(3), &passed(Round::new(1)), at(1));
    assert_eq!(waits.late(core, at(9), at(19)), []);
    let ask = (node(3), before);
    assert_eq!(waits.late(core, at(10), at(20)), [ask]);
    // It is past that round: it asks no more.
    assert_eq!(waits.late(core, at(20), at(30)), []);
    // Of a round it is not past, it asks again, three times more.
    let ahead = own.next().unwrap();
    let all: Vec<NodeId> = core.absent(ahead).collect();
    assert_eq!(all, [node(1), node(2), node(3)]);
    waits.heard(node(3), &passed(ahead), at(40));
    waits.heard(node(3), &passed(ahead), at(99));
    for time in [40, 50, 60, 70] {
        assert_eq!(waits.late(core, at(time), at(time + 10)).len(), 3);
        assert_eq!(waits.late(core, at(time + 9), at(time + 19)), []);
    }
    assert_eq!(waits.late(core, at(80), at(90)), []);
    // With none lacking it asks nothing.
    let mut whole = Table::new();
    whole.run(&[0, 1, 2, 3], 5);
    let mut held = Waits::default();
    held.heard(node(3), &passed(Round::new(2)), at(1));
    assert_eq!(whole.cores[0].absent(Round::new(2)).count(), 0);
    assert_eq!(held.late(&whole.cores[0], at(1), at(2)), []);
}

#[test]
fn a_member_whose_blocks_stop_is_silent_once_the_others_are_well_ahead() {
    let mut table = Table::new();
    let silent = |at: &Table| at.cores[0].silent().into_iter().collect::<Vec<_>>();
    assert_eq!(silent(&table), [], "nobody made a block");
    table.run(&[0, 1, 2, 3], 5);
    assert_eq!(silent(&table), []);
    let newest = |at: &Table| at.cores[0].holds().into_values().max().unwrap();
    let mut ahead = 0;
    while ahead < 10 {
        let next = table.cores[0].round().get() + 1;
        table.run(&[0, 1, 2], next);
        let left = table.cores[0].holds()[&node(3)];
        ahead = newest(&table).get() - left.get();
        let expected = if ahead < 8 { vec![] } else { vec![node(3)] };
        assert_eq!(silent(&table), expected, "{ahead} rounds");
    }
}

proptest! {
    #[test]
    fn what_a_member_asks_and_says_reads_as_written(
        names in prop::collection::btree_set(any::<[u8; 32]>(), 0..8),
        held in prop::collection::btree_map(any::<u64>(), any::<u64>(), 0..8),
        author in any::<u64>(),
        round in any::<u64>(),
    ) {
        let held: Held = held
            .into_iter()
            .map(|(member, reached)| (NodeId::new(member), Round::new(reached)))
            .collect();
        for message in [
            Message::Want(names.into_iter().map(BlockId::new).collect()),
            Message::Round(NodeId::new(author), Round::new(round)),
            Message::All(Round::new(round)),
            Message::Holds(Round::new(round), held.clone()),
            Message::More(Round::new(round), held),
            Message::Need(Carried::new(author.to_le_bytes()[0].into(), Digest::new([round.to_le_bytes()[0]; 32]))),
        ] {
            let mut bytes = Vec::new();
            message.encode(&mut bytes).unwrap();
            prop_assert_eq!(Message::decode(&bytes), Ok(message));
        }
    }

    #[test]
    fn decoding_any_bytes_is_total_and_exact(
        tag in 0_u8..17,
        rest in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        let mut bytes = vec![tag];
        bytes.extend(rest);
        if let Ok(message) = Message::decode(&bytes) {
            let mut written = Vec::new();
            message.encode(&mut written).unwrap();
            prop_assert_eq!(written, bytes);
        }
    }
}
