//! Four members on a network that delays, reorders and loses blocks, with
//! a member that is silent, makes two blocks a round, or loses power.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;

use super::{Cadence, Config, Core, Event, Patience, Standing, Step, Wait};
use crate::checkpoint::Height;
use crate::dag::{
    Applied, Attested, Base, Batch, Block, BlockId, Certificate, Command, Decision, Depth, Parcel,
    Payload, Quota, Round, Scores, Slot, Subdag,
};
use crate::fixture::{key, vouchers};
use crate::view::{Epoch, Time};
use oleaph_codec::Reader;

/// A member that makes every block it may.
fn config(node: u64) -> Config {
    resting(node).restless()
}

/// A member that rests when it wants nothing more, as a shard's do.
fn resting(node: u64) -> Config {
    Config::new(NodeId::new(node), key(node), vouchers(), Epoch::FIRST)
}

/// What a network does with the blocks it carries.
#[derive(Clone, Copy)]
struct Weather {
    seed: u64,
    /// Of sixteen blocks sent, how many are lost.
    lost: u64,
}

/// A member on the network: a running one, or two faces of one that
/// tells half the others one thing and half another.
struct Seat {
    core: Core,
    /// The members its blocks are sent to.
    hears: Vec<u64>,
    /// The blocks it kept: what a restart finds.
    kept: Vec<Block>,
    /// Where it starts again, once it was told, and the blocks it
    /// starts again with there, as a journal writes them down.
    disk: (Option<Base>, Vec<Block>),
    timer: Option<Round>,
    /// The waits it started.
    waits: Vec<Wait>,
    decided: Vec<(Slot, Decision)>,
    committed: Vec<Subdag>,
    certified: Vec<Certificate>,
    /// How many of the sub-DAGs it committed its node has applied.
    applied: usize,
}

struct Network {
    seats: Vec<Seat>,
    /// The blocks on their way, each with the member it goes to.
    sent: Vec<(u64, Block)>,
    weather: Weather,
    clock: u64,
    /// How many of the seats, the first, follow the rules: the faces of
    /// a member with two come after them.
    honest: usize,
}

impl Network {
    /// Members 1 to 4 but `absent`, each sending to all the others.
    fn new(weather: Weather, absent: &[u64]) -> Self {
        Self::of(weather, absent, config)
    }

    /// Members 1 to 4 but `absent`, each as `member` has it, sending to
    /// all the others.
    fn of(weather: Weather, absent: &[u64], member: fn(u64) -> Config) -> Self {
        let seats: Vec<Seat> = (1..=4)
            .filter(|node| !absent.contains(node))
            .map(|node| Seat::new(Core::new(member(node)), (1..=4).collect()))
            .collect();
        Self {
            honest: seats.len(),
            seats,
            sent: Vec::new(),
            weather,
            clock: 0,
        }
    }

    /// The next number of a fixed sequence, below `bound`.
    fn draw(&mut self, bound: u64) -> u64 {
        self.weather.seed = self
            .weather
            .seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.weather.seed >> 33)
            .checked_rem(bound)
            .unwrap_or_default()
    }

    fn act(&mut self, seat: usize, event: Event) {
        self.clock = self.clock.saturating_add(1);
        let step = {
            let seat = &mut self.seats[seat];
            seat.core.tick(Time::new(self.clock));
            let step = seat.core.handle(event);
            seat.absorb(&step);
            seat.write(&step);
            step
        };
        let from = self.seats[seat].core.node().get();
        let others: Vec<u64> = self.seats[seat]
            .hears
            .iter()
            .copied()
            .filter(|to| *to != from)
            .collect();
        for block in step.made() {
            self.send(&others, block);
        }
        // Its node holds the state of a height as soon as it is
        // committed.
        for height in step.committed().iter().filter_map(Subdag::height) {
            self.act(seat, Event::Saved(height));
        }
        // What it lacks, any member that holds it sends: never lost, as a
        // member asks again until it has it.
        for id in step.wanted() {
            let held = self.seats.iter().find_map(|other| other.core.block(*id));
            self.sent.extend(held.cloned().map(|block| (from, block)));
        }
        // And so the parcels it lacks, at once.
        for (_, named) in step.lacking() {
            let held = self
                .seats
                .iter()
                .find_map(|other| other.core.parcel(*named));
            if let Some(parcel) = held.cloned() {
                self.act(seat, Event::Delivered(NodeId::new(1), parcel));
            }
        }
    }

    /// Sends `block` to each of `others`, unless the network loses it.
    fn send(&mut self, others: &[u64], block: &Block) {
        for to in others {
            if self.draw(16) >= self.weather.lost {
                self.sent.push((*to, block.clone()));
            }
        }
    }

    /// Hands `block` to the member `to`, or to both its faces.
    fn deliver(&mut self, to: u64, block: &Block) {
        for seat in 0..self.seats.len() {
            if self.seats[seat].core.node().get() == to {
                self.act(seat, Event::Received(Box::new(block.clone())));
            }
        }
    }

    /// Runs until every member that follows the rules has made a block of
    /// `round`:
    /// blocks arrive in any order, and a member that waits for a leader
    /// with nothing on its way gives up waiting.
    fn run(&mut self, round: u64) {
        for seat in 0..self.seats.len() {
            self.act(seat, Event::Start);
        }
        for turn in 0_u32..20_000 {
            // A timer runs out whatever else is on its way.
            if turn % 64 == 63 {
                self.time_out();
            }
            if self
                .seats
                .iter()
                .take(self.honest)
                .all(|seat| seat.core.round() >= Round::new(round))
            {
                return;
            }
            if self.sent.is_empty() {
                self.expire();
                continue;
            }
            let waiting = u64::try_from(self.sent.len()).unwrap();
            let pick = usize::try_from(self.draw(waiting)).unwrap();
            let (to, block) = self.sent.swap_remove(pick);
            self.deliver(to, &block);
        }
        panic!("the members did not reach round {round}");
    }

    /// Runs until every member rests: nothing is on its way, no timer
    /// runs, and each node has applied what its member committed and
    /// told it so.
    fn rest(&mut self) {
        assert!(self.rest_within(20_000), "the members do not rest");
    }

    /// Runs as [`Network::rest`] does for `turns` blocks delivered at
    /// most, and tells whether every member rests then.
    fn rest_within(&mut self, turns: u32) -> bool {
        for _turn in 0..turns {
            self.apply();
            if self.sent.is_empty() {
                self.time_out();
            }
            if self.sent.is_empty() {
                return true;
            }
            let waiting = u64::try_from(self.sent.len()).unwrap();
            let pick = usize::try_from(self.draw(waiting)).unwrap();
            let (to, block) = self.sent.swap_remove(pick);
            self.deliver(to, &block);
        }
        false
    }

    /// Each node applies what its member committed since it last did,
    /// and tells the member the ledger it has then.
    fn apply(&mut self) {
        for seat in 0..self.seats.len() {
            let fresh = self.seats[seat].committed[self.seats[seat].applied..].to_vec();
            self.seats[seat].applied = self.seats[seat].committed.len();
            if let Some(ledger) = fresh.iter().filter_map(ledger).next_back() {
                self.act(seat, Event::Applied(Attested::new(ledger, Applied::NONE)));
            }
        }
    }

    /// Every timer runs out; and every member is sent again the blocks
    /// the others kept, as a member that hears nothing asks for them.
    fn expire(&mut self) {
        self.time_out();
        if self.sent.is_empty() {
            let kept: Vec<Block> = self
                .seats
                .iter()
                .flat_map(|seat| seat.kept.clone())
                .collect();
            let nodes: BTreeSet<u64> = self
                .seats
                .iter()
                .map(|seat| seat.core.node().get())
                .collect();
            for to in nodes {
                self.sent
                    .extend(kept.iter().cloned().map(|block| (to, block)));
            }
        }
    }

    /// Every timer runs out.
    fn time_out(&mut self) {
        for seat in 0..self.seats.len() {
            if let Some(round) = self.seats[seat].timer.take() {
                self.act(seat, Event::Expired(round));
            }
        }
    }

    /// The decisions the members gave, checked to agree: the longest.
    fn agreed(&self) -> Vec<(Slot, Decision)> {
        let mut longest: &[(Slot, Decision)] = &[];
        for seat in &self.seats {
            let shared = longest.len().min(seat.decided.len());
            assert_eq!(
                longest[..shared],
                seat.decided[..shared],
                "member {} decides otherwise",
                seat.core.node()
            );
            if seat.decided.len() > longest.len() {
                longest = &seat.decided;
            }
        }
        let _same = self.ordered();
        longest.to_vec()
    }

    /// The sub-DAGs the members committed, checked to be the same in the
    /// same order, one for each leader block they decided to commit: the
    /// longest.
    fn ordered(&self) -> Vec<Subdag> {
        let mut longest: &[Subdag] = &[];
        for seat in &self.seats {
            let shared = longest.len().min(seat.committed.len());
            assert_eq!(
                longest[..shared],
                seat.committed[..shared],
                "member {} commits otherwise",
                seat.core.node()
            );
            let leaders: Vec<Decision> = seat
                .committed
                .iter()
                .map(|subdag| Decision::Commit(subdag.leader()))
                .collect();
            let decided: Vec<Decision> = seat
                .decided
                .iter()
                .map(|(_, decision)| *decision)
                .filter(|decision| *decision != Decision::Skip)
                .collect();
            assert_eq!(leaders, decided, "member {}", seat.core.node());
            if seat.committed.len() > longest.len() {
                longest = &seat.committed;
            }
        }
        longest.to_vec()
    }
}

impl Seat {
    fn new(core: Core, hears: Vec<u64>) -> Self {
        Self {
            core,
            hears,
            kept: Vec::new(),
            disk: (None, Vec::new()),
            timer: None,
            waits: Vec::new(),
            decided: Vec::new(),
            committed: Vec::new(),
            certified: Vec::new(),
            applied: 0,
        }
    }

    /// Writes down what `step` took in and made, or where the member
    /// starts again from now on with the blocks it holds for that.
    fn write(&mut self, step: &Step) {
        if let Some(base) = step.base() {
            self.disk = (Some(base.clone()), self.core.held().cloned().collect());
            return;
        }
        let made = step.made().iter().map(|block| block.header().id());
        let new = step.taken().iter().copied().chain(made);
        let new: Vec<Block> = new.filter_map(|id| self.core.block(id)).cloned().collect();
        self.disk.1.extend(new);
    }

    fn absorb(&mut self, step: &Step) {
        self.kept.extend(step.made().iter().cloned());
        self.timer = step.timer().map(Wait::round).or(self.timer);
        self.waits.extend(step.timer());
        self.decided.extend(step.decided());
        self.committed.extend(step.committed().iter().cloned());
        self.certified.extend(step.certified().cloned());
    }
}

fn commits(decided: &[(Slot, Decision)]) -> usize {
    decided
        .iter()
        .filter(|(_, decision)| matches!(decision, Decision::Commit(_)))
        .count()
}

const CALM: Weather = Weather { seed: 1, lost: 0 };

#[test]
fn four_members_commit_every_leaders_block() {
    let mut network = Network::new(CALM, &[]);
    network.run(8);
    let decided = network.agreed();
    assert!(decided.len() >= 5, "{decided:?}");
    assert_eq!(commits(&decided), decided.len(), "no slot is skipped");
    for seat in &network.seats {
        assert!(seat.decided.len() >= 4, "member {} lags", seat.core.node());
    }
    // Each block is committed once, by the first leader block that
    // reaches it, after the blocks of the rounds before it.
    let ordered = network.ordered();
    assert_eq!(ordered.len(), decided.len());
    let mut seen = BTreeSet::new();
    for subdag in &ordered {
        assert_eq!(subdag.blocks().last(), Some(&subdag.leader()));
        let rounds: Vec<Round> = subdag
            .blocks()
            .iter()
            .map(|id| network.seats[0].core.block(*id).unwrap().header().round())
            .collect();
        assert!(rounds.is_sorted(), "{rounds:?}");
        assert!(subdag.blocks().iter().all(|id| seen.insert(*id)));
    }
    // The leaders' blocks, and with them most of the others'.
    assert!(seen.len() > ordered.len() * 3, "{}", seen.len());
}

#[test]
fn a_silent_members_slots_are_skipped() {
    let mut network = Network::new(CALM, &[1]);
    network.run(10);
    let decided = network.agreed();
    assert!(decided.len() >= 6, "{decided:?}");
    for (slot, decision) in &decided {
        let silent = slot.round().get() % 4 == 1;
        assert_eq!(
            *decision == Decision::Skip,
            silent,
            "member 1 leads rounds 1, 5 and 9: {slot:?}"
        );
    }
}

#[test]
fn a_wait_lasts_twice_as_long_for_each_that_ran_out_since_a_commit() {
    let wait = |lapses| Wait {
        round: Round::new(3),
        lapses,
        patience: Patience::Leaders,
    };
    let first = Duration::from_millis(100);
    let most = Duration::from_secs(1);
    assert_eq!(wait(0).round(), Round::new(3));
    assert_eq!(wait(0).lasts(first, most), first);
    assert_eq!(wait(1).lasts(first, most), Duration::from_millis(200));
    assert_eq!(wait(3).lasts(first, most), Duration::from_millis(800));
    assert_eq!(wait(4).lasts(first, most), most);
    assert_eq!(wait(32).lasts(first, most), most);
    assert_eq!(wait(u32::MAX).lasts(first, most), most);
    let brief = Wait {
        patience: Patience::Brief(Duration::from_millis(3)),
        ..wait(4)
    };
    assert_eq!(brief.lasts(first, most), Duration::from_millis(3), "brief");
    // A wait for the same round in the same way lets the running timer
    // run on, whatever its lapses; one for another round, or another
    // way, or with no timer running, starts one.
    assert!(!wait(2).starts(Some(wait(0))));
    assert!(brief.starts(Some(wait(4))));
    let later = Wait {
        round: Round::new(4),
        ..wait(0)
    };
    assert!(later.starts(Some(wait(0))));
    assert!(wait(0).starts(None));
    // Three members wait for the fourth, silent, each time it leads,
    // and commit the others' slots between: each wait is a first one.
    let mut network = Network::new(CALM, &[1]);
    network.run(10);
    let waits = &network.seats[0].waits;
    let rounds: BTreeSet<u64> = waits.iter().map(|one| one.round().get()).collect();
    assert_eq!(rounds, BTreeSet::from([1, 5, 9]));
    assert!(waits.iter().all(|one| one.lasts(first, most) == first));
}

#[test]
fn members_agree_whatever_the_network_loses() {
    for seed in 0..40 {
        let mut network = Network::new(Weather { seed, lost: 5 }, &[]);
        network.run(9);
        let decided = network.agreed();
        assert!(commits(&decided) >= 2, "seed {seed}: {decided:?}");
    }
}

/// A ledger no member applied: a block that says so differs from one
/// that does not.
fn other() -> Attested {
    let applied = Applied::new(Height::new(1), Digest::new([9; 32]));
    Attested::new(applied, applied)
}

#[test]
fn members_agree_though_one_makes_two_blocks_a_round() {
    for seed in 0..40 {
        let mut network = Network::new(Weather { seed, lost: 2 }, &[1]);
        // Member 1 with two faces: one tells member 2, the other 3 and 4.
        let mut second = Core::new(config(1));
        let _step = second.handle(Event::Applied(other()));
        network.seats.push(Seat::new(Core::new(config(1)), vec![2]));
        network.seats.push(Seat::new(second, vec![3, 4]));
        network.run(9);
        let faces = network.seats.split_off(3);
        let twice = faces[0]
            .kept
            .iter()
            .zip(&faces[1].kept)
            .filter(|(one, other)| one.header().id() != other.header().id())
            .count();
        // A face takes the other's block for its own once a member sends
        // it on, and then makes no second one of that round.
        assert!(
            twice >= 1,
            "seed {seed}: member 1 made two blocks of a round"
        );
        let decided = network.agreed();
        assert!(commits(&decided) >= 2, "seed {seed}: {decided:?}");
    }
}

#[test]
fn a_member_that_lost_power_makes_no_second_block_of_a_round() {
    for seed in 0..20 {
        let mut network = Network::new(Weather { seed, lost: 3 }, &[]);
        network.run(4);
        // Member 3 restarts with the blocks it made, and those of the
        // others it had taken in.
        let seat = &mut network.seats[2];
        let held: Vec<Block> = network_blocks(&seat.core, &seat.kept);
        seat.core = Core::recover(config(3), held, []);
        seat.decided.clear();
        seat.committed.clear();
        network.run(9);
        let mut rounds: BTreeMap<Round, BlockId> = BTreeMap::new();
        for block in &network.seats[2].kept {
            let id = block.header().id();
            let made = *rounds.entry(block.header().round()).or_insert(id);
            assert_eq!(made, id, "seed {seed}: two blocks of one round");
        }
        let decided = network.agreed();
        assert!(commits(&decided) >= 2, "seed {seed}: {decided:?}");
    }
}

/// The blocks a member kept: its own, `made`, and every block of the
/// others it took in, which the test finds by the blocks its own refer
/// to.
fn network_blocks(core: &Core, made: &[Block]) -> Vec<Block> {
    let mut held: BTreeMap<BlockId, Block> = BTreeMap::new();
    let mut front: Vec<BlockId> = made.iter().map(|block| block.header().id()).collect();
    while let Some(id) = front.pop() {
        let Some(block) = core.block(id) else {
            continue;
        };
        if held.insert(id, block.clone()).is_none() {
            front.extend(block.cited().iter().map(|cited| cited.id()));
        }
    }
    held.into_values().collect()
}

#[test]
fn a_block_of_another_epoch_or_another_hand_is_unfit() {
    let mut member = Core::new(config(2));
    let other = Config::new(NodeId::new(1), key(1), vouchers(), Epoch::new(1));
    let mut other_epoch = Core::new(other.restless());
    let stray = other_epoch.handle(Event::Start).made()[0].clone();
    let step = member.handle(Event::Received(Box::new(stray)));
    assert_eq!(
        step.unfit(),
        Some(super::Unfit::OtherEpoch(Epoch::new(1))),
        "another epoch"
    );
    let stolen = Config::new(NodeId::new(1), key(3), vouchers(), Epoch::FIRST);
    let mut forger = Core::new(stolen.restless());
    let unsigned = forger.handle(Event::Start).made()[0].clone();
    let refused = member.handle(Event::Received(Box::new(unsigned)));
    assert!(
        matches!(refused.unfit(), Some(super::Unfit::Unsound(_))),
        "another member's key: {:?}",
        refused.unfit()
    );
    assert_eq!(member.round(), Round::new(1), "it made its own block");
}

#[test]
fn a_member_votes_for_the_leaders_block_it_took_in_first() {
    // Member 1, the leader of round 1, makes two blocks of it.
    let mut one = Core::new(config(1));
    let mut other_face = Core::new(config(1));
    let twins = [
        one.handle(Event::Start).made()[0].clone(),
        other_face.handle(Event::Applied(other())).made()[0].clone(),
    ];
    assert_ne!(twins[0].header().id(), twins[1].header().id(), "two blocks");
    for first in 0..2 {
        let mut member = Core::new(config(3));
        let _own = member.handle(Event::Start);
        let _first = member.handle(Event::Received(Box::new(twins[first].clone())));
        let _second = member.handle(Event::Received(Box::new(twins[1 - first].clone())));
        let mut made = Vec::new();
        for node in [2, 4] {
            let block = Core::new(config(node)).handle(Event::Start).made()[0].clone();
            made.extend(
                member
                    .handle(Event::Received(Box::new(block)))
                    .made()
                    .to_vec(),
            );
        }
        assert_eq!(
            made.len(),
            1,
            "its block of round 2, after a quorum's of round 1"
        );
        let refs = &made[0];
        assert!(
            refs.rules().refers_to(twins[first].header().id()),
            "the first it took in"
        );
        assert!(
            !refs.rules().refers_to(twins[1 - first].header().id()),
            "not the other"
        );
        // What it starts again with has that one before the other, and
        // each round's blocks after those of the round before.
        let held: Vec<&Block> = member.held().collect();
        let place = |block: &Block| held.iter().position(|kept| *kept == block);
        assert!(place(&twins[first]) < place(&twins[1 - first]));
        assert_eq!(place(refs), Some(5));
        let again = Core::recover(config(3), held.into_iter().cloned(), []);
        assert_eq!(again.round(), Round::new(2));
    }
}

#[test]
fn a_member_keeps_to_its_own_block_when_it_is_sent_another_of_its_round() {
    let mut member = Core::new(config(1));
    let own = member.handle(Event::Start).made()[0].clone();
    let twin = Core::new(config(1)).handle(Event::Applied(other())).made()[0].clone();
    let again = member.handle(Event::Received(Box::new(own.clone())));
    assert_eq!(
        again,
        Step::default(),
        "its own block, sent back, is nothing new"
    );
    let _twin = member.handle(Event::Received(Box::new(twin.clone())));
    let mut made = Vec::new();
    for node in [2, 3] {
        let block = Core::new(config(node)).handle(Event::Start).made()[0].clone();
        made.extend(
            member
                .handle(Event::Received(Box::new(block)))
                .made()
                .to_vec(),
        );
    }
    assert_eq!(made.len(), 1, "its block of round 2");
    assert!(
        made[0].rules().refers_to(own.header().id()),
        "after its own"
    );
    assert!(
        !made[0].rules().refers_to(twin.header().id()),
        "not the other"
    );
}

#[test]
fn a_members_blocks_are_dated_by_its_clock_and_in_order() {
    let mut member = Core::new(config(2));
    member.tick(Time::new(50));
    let first = member.handle(Event::Start).made()[0].clone();
    assert_eq!(first.header().proposed_at(), Time::new(50), "its clock");
    // Its clock runs back: it tells the time it told last.
    member.tick(Time::new(20));
    let mut made = Vec::new();
    for node in [1, 3] {
        let block = Core::new(config(node)).handle(Event::Start).made()[0].clone();
        made.extend(
            member
                .handle(Event::Received(Box::new(block)))
                .made()
                .to_vec(),
        );
    }
    assert_eq!(made.len(), 1, "its block of round 2");
    assert_eq!(made[0].header().proposed_at(), Time::new(50), "no earlier");
}

/// The block `author` made of `round` on `network`.
fn made(network: &Network, author: u64, round: u64) -> Block {
    network
        .seats
        .iter()
        .flat_map(|seat| &seat.kept)
        .find(|block| {
            block.header().author() == NodeId::new(author)
                && block.header().round() == Round::new(round)
        })
        .cloned()
        .unwrap()
}

#[test]
fn a_member_asks_for_every_block_it_lacks_that_a_new_one_refers_to() {
    let mut network = Network::new(Weather { seed: 5, lost: 0 }, &[]);
    network.run(4);
    let first = made(&network, 1, 1);
    let second = made(&network, 3, 2);
    let third = made(&network, 3, 3);
    let lacked = |block: &Block, held: &[&Block]| -> BTreeSet<BlockId> {
        block
            .cited()
            .iter()
            .map(|cited| cited.id())
            .filter(|to| held.iter().all(|other| other.header().id() != *to))
            .collect()
    };
    // A member that comes late is sent the leader's block of round 1,
    // which refers to the first blocks only.
    let mut late = Core::new(config(4));
    let taken = late.handle(Event::Received(Box::new(first.clone())));
    assert!(taken.wanted().is_empty());
    // A block of round 2: it holds the leader's block that one refers
    // to, and lacks its author's.
    let waits = late.handle(Event::Received(Box::new(second.clone())));
    assert_eq!(*waits.wanted(), lacked(&second, &[&first]));
    assert!(!waits.wanted().is_empty());
    // A leader's block of round 3: of the blocks it sweeps, the member
    // asks for all but the one that waits.
    let swept = late.handle(Event::Received(Box::new(third.clone())));
    assert_eq!(*swept.wanted(), lacked(&third, &[&first, &second]));
    assert!(swept.wanted().len() >= 2, "{:?}", swept.wanted());
    assert!(third.rules().refers_to(second.header().id()));
    // What it kept, it asks the rest of when it starts again.
    let kept = [first.clone(), second.clone(), third.clone()];
    let mut again = Core::recover(config(4), kept, []);
    let started = again.handle(Event::Start);
    let mut all = lacked(&second, &[&first]);
    all.extend(lacked(&third, &[&first, &second]));
    assert_eq!(*started.wanted(), all);
    assert!(
        again
            .handle(Event::Expired(Round::new(1)))
            .wanted()
            .is_empty()
    );
}

/// Whether a member that is sent `blocks` in order, all but `held`,
/// lets `last` wait with nothing to ask for, and takes it in once
/// `held` comes.
fn waits_for(blocks: &[Block], held: &Block, last: &Block) -> bool {
    let mut late = Core::new(config(4));
    for block in blocks {
        if block.header().id() != held.header().id() {
            let _step = late.handle(Event::Received(Box::new(block.clone())));
        }
    }
    let step = late.handle(Event::Received(Box::new(last.clone())));
    // It can ask the block's author for the votes it lacks.
    let votes = (last.header().author(), held.header().round());
    let waits = step.unfit().is_none()
        && step.wanted().is_empty()
        && step.unshown().contains(&votes)
        && late.block(last.header().id()).is_none();
    // Once they come the block is taken in, and claims nothing unseen.
    let shown = late.handle(Event::Received(Box::new(held.clone())));
    waits && shown.unshown().is_empty() && late.block(last.header().id()).is_some()
}

/// The same when `last` comes before a block it refers to: it waits for
/// that one first, and for the votes once that one came.
fn waits_twice_for(blocks: &[Block], held: &Block, last: &Block) -> bool {
    let Some(named) = blocks
        .iter()
        .find(|block| last.rules().refers_to(block.header().id()))
    else {
        return false;
    };
    let mut late = Core::new(config(4));
    let kept = [held.header().id(), named.header().id()];
    for block in blocks {
        if !kept.contains(&block.header().id()) {
            let _step = late.handle(Event::Received(Box::new(block.clone())));
        }
    }
    let first = late.handle(Event::Received(Box::new(last.clone())));
    let votes = (last.header().author(), held.header().round());
    let lacks = first.wanted().contains(&named.header().id()) && first.unshown().is_empty();
    let second = late.handle(Event::Received(Box::new(named.clone())));
    let waits = second.unshown().contains(&votes) && late.block(last.header().id()).is_none();
    let _step = late.handle(Event::Received(Box::new(held.clone())));
    lacks && waits && late.block(last.header().id()).is_some()
}

#[test]
fn a_block_waits_for_the_blocks_that_show_what_it_claims() {
    // On a network that loses blocks, a member claims a commit that
    // three of the four voted for: without one of the three, a member
    // that holds a quorum's blocks of that round does not yet see it.
    let found = (0..20).any(|seed| {
        let mut network = Network::new(Weather { seed, lost: 3 }, &[]);
        network.run(8);
        let mut blocks: Vec<Block> = network
            .seats
            .iter()
            .flat_map(|seat| seat.kept.clone())
            .collect();
        blocks.sort_by_key(|block| block.header().round());
        blocks.iter().any(|last| {
            let round = last.header().round();
            let earlier: Vec<Block> = blocks
                .iter()
                .filter(|block| block.header().round() < round)
                .cloned()
                .collect();
            // With every member's block of the round before, the member
            // holds a quorum's without the one held back: the block
            // does not wait for those.
            let before: BTreeSet<NodeId> = earlier
                .iter()
                .filter(|block| block.header().round().next() == Some(round))
                .map(|block| block.header().author())
                .collect();
            before.len() == 4
                && earlier
                    .iter()
                    .filter(|held| held.header().round().next() == Some(round))
                    .filter(|held| !last.rules().refers_to(held.header().id()))
                    .any(|held| {
                        waits_for(&earlier, held, last) && waits_twice_for(&earlier, held, last)
                    })
        })
    });
    assert!(found, "no block waited for a vote");
}

#[test]
fn a_member_makes_every_block_it_may_at_once() {
    let mut network = Network::new(Weather { seed: 5, lost: 0 }, &[]);
    network.run(4);
    // A member that comes late is sent the blocks of round 2 before
    // those of round 1 they refer to, and the leader's of round 1 last.
    let mut late = Core::new(config(4));
    let early = [
        made(&network, 1, 2),
        made(&network, 2, 2),
        made(&network, 3, 2),
        made(&network, 4, 1),
        made(&network, 2, 1),
        made(&network, 3, 1),
    ];
    let mut before = 0;
    for block in early {
        let step = late.handle(Event::Received(Box::new(block)));
        before += step.made().len();
    }
    // It made its block of round 1, and waits for the leader of round 1.
    assert_eq!(before, 1);
    assert_eq!(late.round(), Round::new(1));
    // With the leader's block it holds a quorum's of rounds 1 and 2 and
    // both leaders': it makes its blocks of rounds 2 and 3.
    let step = late.handle(Event::Received(Box::new(made(&network, 1, 1))));
    let rounds: Vec<Round> = step
        .made()
        .iter()
        .map(|block| block.header().round())
        .collect();
    assert_eq!(rounds, [Round::new(2), Round::new(3)]);
}

fn command(tag: u8, len: usize) -> Command {
    Command::new(vec![tag; len]).unwrap()
}

#[test]
fn the_members_commit_the_commands_they_are_given_once_each_at_the_same_heights() {
    let mut network = Network::new(CALM, &[]);
    // One command fills a block: the next waits for the member's next.
    let full = command(3, Batch::LIMIT - 4);
    let given = [
        (1, command(1, 10)),
        (1, command(2, 0)),
        (2, full.clone()),
        (2, command(4, 1)),
    ];
    for (seat, command) in &given {
        network.act(*seat, Event::Submitted(command.clone()));
    }
    network.run(8);
    let _decided = network.agreed();
    let ordered = network.ordered();
    let reader = &network.seats[0].core;
    let mut run: Vec<Command> = Vec::new();
    let mut heights = Vec::new();
    let mut times = Vec::new();
    for subdag in &ordered {
        let carried: Vec<Command> = subdag
            .blocks()
            .iter()
            .flat_map(|id| reader.block(*id).unwrap().batch().commands().to_vec())
            .collect();
        assert_eq!(subdag.height().is_some(), !carried.is_empty());
        assert_eq!(subdag.time().is_some(), !carried.is_empty());
        heights.extend(subdag.height().map(Height::get));
        times.extend(subdag.time());
        run.extend(carried);
    }
    // Each once, a member's in the order it was given them.
    let place = |command: &Command| run.iter().position(|other| other == command).unwrap();
    assert_eq!(run.len(), given.len(), "{heights:?}");
    assert!(place(&given[0].1) < place(&given[1].1));
    assert!(place(&full) < place(&given[3].1));
    // The full block and the one after it are committed apart: two
    // heights at least, counted from 1 with none left out, and the
    // ledger's time, the members' clocks', never runs back.
    assert!(heights.len() >= 2, "{heights:?}");
    assert!(heights.iter().copied().eq((1..).take(heights.len())));
    assert!(times.is_sorted_by(|one, next| one < next), "{times:?}");
    assert!(times[0] > Time::ZERO, "{times:?}");
    // No block is longer than a block may be.
    for block in &network.seats[2].kept {
        assert!(block.batch().encode().len() <= Batch::LIMIT);
    }
}

#[test]
fn the_members_certify_the_ledger_that_two_of_them_say_they_applied() {
    let mut network = Network::new(CALM, &[]);
    let ledger = |height: u64| Applied::new(Height::new(height), Digest::new([5; 32]));
    let says = |latest: u64| Attested::new(ledger(latest), Applied::NONE);
    // One member's word certifies nothing.
    network.act(0, Event::Applied(says(1)));
    network.run(3);
    assert!(network.seats.iter().all(|seat| seat.certified.is_empty()));
    // A second member's does, and a higher ledger that two say after.
    network.act(1, Event::Applied(says(1)));
    network.run(5);
    network.act(2, Event::Applied(says(2)));
    network.act(3, Event::Applied(says(2)));
    network.run(8);
    let committee = vouchers();
    for seat in &network.seats {
        let heights: Vec<u64> = seat
            .certified
            .iter()
            .map(|certificate| certificate.applied().height().get())
            .collect();
        assert_eq!(heights, [1, 2], "member {}", seat.core.node());
        for certificate in &seat.certified {
            assert!(certificate.weight() >= 2);
            assert_eq!(
                certificate.verify(committee.committee(), committee.domain()),
                Ok(())
            );
        }
        assert_eq!(seat.certified[0].applied(), ledger(1));
    }
}

/// The ledger a node has once it applied `subdag`, if that is a height:
/// its root is the name of the leader block here.
fn ledger(subdag: &Subdag) -> Option<Applied> {
    let root = Digest::new(*subdag.leader().as_bytes());
    subdag.height().map(|height| Applied::new(height, root))
}

#[test]
fn a_shard_with_no_command_makes_no_block() {
    let mut network = Network::of(CALM, &[], resting);
    network.rest();
    for seat in &network.seats {
        assert_eq!(seat.core.round(), Round::FIRST);
        assert!(seat.kept.is_empty());
    }
    // Nor when a timer runs out, or a member starts again.
    let mut again = Core::recover(resting(1), [], []);
    assert!(again.handle(Event::Start).made().is_empty());
    assert!(
        again
            .handle(Event::Expired(Round::new(1)))
            .made()
            .is_empty()
    );
}

#[test]
fn the_members_rest_once_a_quorum_says_it_applied_the_last_command() {
    for seed in 1..=20 {
        rest_twice(seed);
    }
}

/// The members are given a command and come to rest, twice, with the
/// blocks in the order `seed` makes.
fn rest_twice(seed: u64) {
    let mut network = Network::of(Weather { seed, lost: 0 }, &[], resting);
    for last in 1..=2_u64 {
        // A command wakes the shard: the member it is given to makes
        // a block, and the others answer it.
        network.act(0, Event::Submitted(command(1, 3)));
        network.rest();
        let ordered = network.ordered();
        let top = ordered.iter().filter_map(ledger).next_back().unwrap();
        assert_eq!(top.height(), Height::new(last));
        // The blocks they hold wake none of them when they come again.
        network.expire();
        network.rest();
        for seat in &mut network.seats {
            let node = seat.core.node();
            // Its last block says it applied the command, and it holds
            // a certificate of that ledger.
            let own = seat.kept.last().unwrap().header();
            assert_eq!(own.latest_applied(), top, "seed {seed}, member {node}");
            let certified = seat.certified.last().unwrap();
            assert_eq!(certified.applied(), top, "seed {seed}, member {node}");
            // And it makes no more, whatever runs out.
            let round = seat.core.round();
            let step = seat.core.handle(Event::Expired(round));
            assert!(step.made().is_empty(), "seed {seed}, member {node}");
        }
    }
}

#[test]
fn a_member_goes_on_until_it_has_said_what_it_applied() {
    // What its node applied, it says in a block, with nothing else to
    // say; and then waits for the others' word.
    let mut alone = Core::new(resting(1));
    let applied = Applied::new(Height::ZERO, Digest::new([5; 32]));
    let step = alone.handle(Event::Applied(Attested::new(applied, Applied::NONE)));
    assert_eq!(step.made().len(), 1);
    assert_eq!(step.made()[0].header().latest_applied(), applied);
    // The others do not rest a round behind it: one that was given a
    // command there would wait for their blocks of its round.
    let mut behind = Core::new(resting(3));
    let answer = behind.handle(Event::Received(Box::new(step.made()[0].clone())));
    assert_eq!(answer.made().len(), 1);
    assert_eq!(behind.round(), Round::new(1));
    // A command it was given wakes it: its first block carries none,
    // for the blocks before it are as old as its rest was long, and
    // would date the command.
    let mut given = Core::new(resting(2));
    let proposed = given.handle(Event::Submitted(command(1, 3)));
    assert_eq!(proposed.made().len(), 1);
    assert_eq!(proposed.made()[0].batch().commands(), []);
}

#[test]
fn members_whose_nodes_have_not_applied_what_is_committed_do_not_rest() {
    let mut network = Network::of(CALM, &[], resting);
    network.act(0, Event::Submitted(command(1, 3)));
    // No node tells its member that it applied the command.
    network.run(12);
    let ordered = network.ordered();
    assert_eq!(ordered.iter().filter_map(Subdag::height).count(), 1);
}

#[test]
fn a_height_after_a_rest_is_dated_after_the_rest() {
    let mut network = Network::of(CALM, &[], resting);
    // Whoever is given the command, and whoever leads then: after
    // every rest, not the first alone.
    for cycle in 0..40_usize {
        network.clock += 1_000_000;
        let woken = network.clock;
        let given = usize::try_from(network.draw(4)).unwrap();
        network.act(given, Event::Submitted(command(1, 3)));
        network.rest();
        let ordered = network.ordered();
        let last = ordered.iter().filter_map(Subdag::time).next_back().unwrap();
        assert!(last > Time::new(woken), "cycle {cycle}: {last:?}");
        assert_eq!(ordered.iter().filter_map(Subdag::height).count(), cycle + 1);
    }
}

/// A member that makes every block it may, two with commands at most
/// ahead of what the leaders sweep up.
fn rationed(node: u64) -> Config {
    config(node).within(Quota::new(2, 1 << 30))
}

#[test]
fn a_member_with_many_commands_makes_blocks_without_while_two_wait() {
    let mut network = Network::of(CALM, &[], rationed);
    // Each fills a block.
    let given: Vec<Command> = (0..8).map(|tag| command(tag, Batch::LIMIT - 4)).collect();
    for command in &given {
        network.act(0, Event::Submitted(command.clone()));
    }
    network.run(24);
    let ordered = network.ordered();
    let reader = &network.seats[1].core;
    let run: Vec<Command> = ordered
        .iter()
        .flat_map(Subdag::blocks)
        .flat_map(|id| reader.block(*id).unwrap().batch().commands().to_vec())
        .collect();
    assert_eq!(run, given, "the others take its blocks in, and all commit");
    // A leader block that a block claims committed is of two rounds
    // before, and refers to none of the member's blocks later than the
    // one before that: after two blocks with commands, those wait.
    let mut own: Vec<&Block> = network.seats[0]
        .kept
        .iter()
        .filter(|block| block.header().author() == NodeId::new(1))
        .collect();
    own.sort_by_key(|block| block.header().round());
    let laden: Vec<bool> = own
        .iter()
        .map(|block| block.header().payload() != Payload::Empty)
        .collect();
    assert_eq!(laden.iter().filter(|carries| **carries).count(), 8);
    assert!(
        laden.windows(3).all(|three| three.contains(&false)),
        "{laden:?}"
    );
}

fn parcel(tag: u8, over: usize) -> Parcel {
    Parcel::new(vec![tag; Batch::LIMIT.saturating_add(over)]).unwrap()
}

/// What `core` does about each of `blocks`, in order: the last step.
fn receive(core: &mut Core, blocks: &[&Block]) -> Step {
    let mut last = Step::default();
    for block in blocks {
        last = core.handle(Event::Received(Box::new((*block).clone())));
        assert_eq!(last.unfit(), None);
    }
    last
}

/// The one block a step made.
fn one(step: &Step) -> Block {
    let [block] = step.made() else {
        panic!("{} blocks", step.made().len());
    };
    block.clone()
}

/// Members 1 to 3 with their blocks of round 1, and the block of round 2
/// of member 1, which names `load`.
fn consigned(load: &Parcel) -> (Vec<Core>, Vec<Block>, Block) {
    let mut cores: Vec<Core> = (1..=3).map(|node| Core::new(config(node))).collect();
    let first: Vec<Block> = cores
        .iter_mut()
        .map(|core| one(&core.handle(Event::Start)))
        .collect();
    assert!(
        first
            .iter()
            .all(|block| block.header().payload() == Payload::Empty)
    );
    let given = cores[0].handle(Event::Consigned(load.clone()));
    assert_eq!(given.made(), [], "it waits for a quorum's blocks");
    assert_eq!(cores[0].parcel(load.named()), None, "no block names it yet");
    let named = one(&receive(&mut cores[0], &[&first[1], &first[2]]));
    (cores, first, named)
}

#[test]
fn a_block_names_the_parcel_its_member_was_given() {
    let load = parcel(7, 1);
    let (cores, _first, named) = consigned(&load);
    assert_eq!(named.header().payload(), load.payload());
    assert_eq!(named.batch(), &Batch::EMPTY);
    assert_eq!(cores[0].parcel(load.named()), Some(&load));
    assert_eq!(cores[0].block(named.header().id()), Some(&named));
}

#[test]
fn a_member_takes_a_block_in_once_it_holds_the_parcel_the_block_names() {
    let load = parcel(7, 1);
    let (mut cores, first, named) = consigned(&load);
    let id = named.header().id();
    let lacking = BTreeSet::from([(NodeId::new(1), load.named())]);
    // Member 2 makes its block of round 2, and is sent that of member 1.
    let second = one(&receive(&mut cores[1], &[&first[0], &first[2]]));
    let waits = receive(&mut cores[1], &[&named]);
    assert_eq!(waits.lacking(), &lacking);
    assert_eq!(cores[1].block(id), None);
    // It says so with every step, however the block comes again, and
    // keeps no parcel that no block names.
    assert_eq!(receive(&mut cores[1], &[&named]).lacking(), &lacking);
    let other = parcel(8, 1);
    let still = cores[1].handle(Event::Delivered(NodeId::new(4), other.clone()));
    assert_eq!(still.lacking(), &lacking);
    assert_eq!(cores[1].parcel(other.named()), None);
    assert_eq!(cores[1].block(id), None);
    // Member 3 holds the parcel, and its block of round 3, which it
    // leads, refers to the one that names it.
    let third = one(&receive(&mut cores[2], &[&first[0], &first[1]]));
    let _waits = receive(&mut cores[2], &[&named]);
    let came = cores[2].handle(Event::Delivered(NodeId::new(1), load.clone()));
    assert_eq!(came.lacking(), &BTreeSet::new());
    assert_eq!(cores[2].block(id), Some(&named));
    let leads = one(&receive(&mut cores[2], &[&second]));
    assert!(leads.rules().refers_to(id));
    // A block that member 2 takes in brings in none that waits for a
    // parcel, nor one that refers to it.
    let more = receive(&mut cores[1], &[&third, &leads]);
    assert_eq!(more.lacking(), &lacking);
    assert_eq!(more.wanted(), &BTreeSet::new(), "it holds what waits");
    assert_eq!(cores[1].block(third.header().id()), Some(&third));
    assert_eq!(cores[1].block(id), None);
    assert_eq!(cores[1].block(leads.header().id()), None);
    // The parcel brings in both.
    let both = cores[1].handle(Event::Delivered(NodeId::new(1), load.clone()));
    assert_eq!(both.lacking(), &BTreeSet::new());
    assert_eq!(cores[1].parcel(load.named()), Some(&load));
    assert_eq!(cores[1].block(id), Some(&named));
    assert_eq!(cores[1].block(leads.header().id()), Some(&leads));
}

#[test]
fn a_member_starts_again_with_the_parcels_it_kept() {
    let load = parcel(7, 1);
    let (_cores, first, named) = consigned(&load);
    let mut kept = first;
    kept.push(named.clone());
    let again = Core::recover(config(1), kept.clone(), [load.clone()]);
    assert_eq!(again.round(), Round::new(2));
    assert_eq!(again.parcel(load.named()), Some(&load));
    assert_eq!(again.block(named.header().id()), Some(&named));
    // A parcel that came before its block needs no asking for.
    let mut early = Core::new(config(4));
    let _own = early.handle(Event::Start);
    let _kept = early.handle(Event::Delivered(NodeId::new(1), load));
    let _first = receive(&mut early, &[&kept[0], &kept[1]]);
    assert_eq!(receive(&mut early, &[&named]).lacking(), &BTreeSet::new());
    assert_eq!(early.block(named.header().id()), Some(&named));
    // Without the parcel it does not hold its own block.
    let without = Core::recover(config(1), kept, []);
    assert_eq!(without.round(), Round::new(1));
}

#[test]
fn a_block_that_waits_for_a_parcel_asks_for_the_blocks_it_refers_to_too() {
    let load = parcel(7, 1);
    let (mut cores, first, named) = consigned(&load);
    // Member 3 has no block of round 1 but its own: the block of round
    // 2 waits for those, and for the parcel.
    let waits = receive(&mut cores[2], &[&named]);
    assert_eq!(waits.lacking().len(), 1);
    assert_eq!(waits.wanted().len(), 1, "that of member 2: {first:?}");
}

#[test]
fn the_members_commit_the_parcels_they_are_given_once_each() {
    let weather = Weather { seed: 5, lost: 4 };
    let mut network = Network::new(weather, &[]);
    network.run(2);
    let (before, after) = (command(1, 10), command(2, 10));
    let (first, second, third) = (parcel(3, 1), parcel(4, 2), parcel(5, 3));
    network.act(0, Event::Submitted(before.clone()));
    network.act(0, Event::Consigned(first.clone()));
    network.act(0, Event::Consigned(second.clone()));
    network.act(0, Event::Submitted(after.clone()));
    network.act(1, Event::Consigned(third.clone()));
    network.run(16);
    let ordered = network.ordered();
    for seat in &network.seats {
        let reader = &seat.core;
        let mut run = Vec::new();
        for subdag in &ordered {
            let carried: Vec<&[u8]> = reader.commands(subdag).collect();
            assert_eq!(subdag.height().is_some(), !carried.is_empty());
            run.extend(carried);
        }
        let place = |bytes: &[u8]| {
            let found: Vec<usize> = (0..run.len()).filter(|at| run[*at] == bytes).collect();
            assert_eq!(found.len(), 1, "member {}", reader.node());
            found[0]
        };
        assert_eq!(run.len(), 5, "member {}", reader.node());
        // A parcel goes after the commands given before it, and a
        // member's parcels in the order it was given them.
        assert!(place(before.as_bytes()) < place(first.as_bytes()));
        assert!(place(first.as_bytes()) < place(second.as_bytes()));
        let _once = (place(after.as_bytes()), place(third.as_bytes()));
    }
}

#[test]
fn a_member_with_a_parcel_to_give_does_not_rest() {
    let mut network = Network::of(CALM, &[], resting);
    network.act(0, Event::Start);
    assert_eq!(network.seats[0].kept.len(), 0, "nothing to say");
    network.act(1, Event::Consigned(parcel(3, 1)));
    network.rest();
    let ordered = network.ordered();
    assert_eq!(ordered.iter().filter_map(Subdag::height).count(), 1);
}

#[test]
fn a_member_far_behind_starts_again_abreast_of_the_others() {
    let mut network = Network::new(Weather { seed: 7, lost: 0 }, &[4]);
    network.run(8);
    let held: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| network_blocks(&seat.core, &seat.kept))
        .collect();
    let abreast = held
        .iter()
        .map(|block| block.header().round())
        .max()
        .unwrap();
    // Member 4 made no block while the others went through eight rounds
    // and more. With their blocks, it makes none of the rounds between.
    let mut late = Core::recover(config(4), held.clone(), []);
    // It waits for the leader of the last round first, as for any.
    let started = late.handle(Event::Start);
    let waited = started
        .timer()
        .map(|wait| late.handle(Event::Expired(wait.round())));
    let first = one(waited.as_ref().unwrap_or(&started));
    assert!(first.header().round() >= abreast, "abreast of the others");
    let own: Vec<Round> = first
        .cited()
        .iter()
        .filter(|cited| cited.author() == NodeId::new(4))
        .map(|cited| cited.round())
        .collect();
    assert_eq!(own, [Round::FIRST], "after its last, of round 0");
    assert_eq!(first.header().payload(), Payload::Empty);
    // The others take it in, though it comes after none of the round
    // before.
    let all: Vec<&Block> = held.iter().chain([&first]).collect();
    let _step = receive(&mut network.seats[0].core, &all);
    assert!(network.seats[0].core.block(first.header().id()).is_some());
}

/// A member whose blocks have their floors three rounds under them,
/// and which keeps every block it took in.
fn shallow(node: u64) -> Config {
    shedding(node).keeping()
}

#[test]
fn a_block_waits_for_its_authors_last_until_a_later_leader_block_is_committed() {
    let mut network = Network::of(Weather { seed: 7, lost: 0 }, &[4], shallow);
    network.run(8);
    let held: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| network_blocks(&seat.core, &seat.kept))
        .collect();
    // Member 4 makes a block of round 1, which reaches no one, and none
    // of the rounds after: it starts again abreast of the others, after
    // that block, far under the floor.
    let mut late = Core::new(shallow(4));
    let early = one(&late.handle(Event::Start));
    assert_eq!(early.header().round(), Round::new(1));
    // The last rounds first: it takes all in at once, with the first.
    let mut all: Vec<&Block> = held.iter().collect();
    all.sort_by_key(|block| std::cmp::Reverse(block.header().round()));
    let caught = receive(&mut late, &all);
    let waited = caught
        .timer()
        .map(|wait| late.handle(Event::Expired(wait.round())));
    let again = one(waited.as_ref().unwrap_or(&caught));
    let own: Vec<BlockId> = again
        .cited()
        .iter()
        .filter(|cited| cited.author() == NodeId::new(4))
        .map(|cited| cited.id())
        .collect();
    assert_eq!(own, [early.header().id()], "after its last, of round 1");
    assert!(
        again.header().round() > Round::new(4),
        "which is under the floor"
    );
    // A member that has committed nothing needs the block of round 1:
    // it may be all that leads a later leader block to a vote.
    let mut new = Core::new(shallow(1));
    let asked = new.handle(Event::Received(Box::new(again.clone())));
    assert_eq!(asked.unfit(), None);
    assert!(asked.wanted().contains(&early.header().id()));
    // Past the leader blocks it then commits, it needs that block no
    // more, and takes the one after it in without.
    let _step = receive(&mut new, &all);
    assert!(new.block(again.header().id()).is_some());
    assert!(new.block(early.header().id()).is_none());
    // It starts again with the blocks it took in, that one too: it
    // finds the leader blocks committed again first.
    let kept = held.iter().cloned().chain([again.clone()]);
    let back = Core::recover(shallow(1), kept, []);
    assert!(back.block(again.header().id()).is_some());
    assert_eq!(back.round(), new.round());
}

#[test]
fn a_block_too_old_to_be_committed_is_let_go() {
    let mut network = Network::of(Weather { seed: 7, lost: 0 }, &[4], shallow);
    network.run(12);
    let held: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| network_blocks(&seat.core, &seat.kept))
        .collect();
    let all: Vec<&Block> = held.iter().collect();
    let mut member = Core::new(shallow(1));
    let _step = receive(&mut member, &all);
    // Member 4's block of round 1 comes when the member has committed
    // leader blocks two floors past it: it keeps no blocks of that
    // round. The block is not taken in, does not wait, and is no fault
    // of its author's.
    let old = one(&Core::new(shallow(4)).handle(Event::Start));
    assert_eq!(old.header().round(), Round::new(1));
    let step = member.handle(Event::Received(Box::new(old.clone())));
    assert_eq!(step.unfit(), None);
    assert!(step.wanted().is_empty() && step.taken().is_empty());
    assert!(member.block(old.header().id()).is_none());
}

/// A member whose blocks have their floors three rounds under them,
/// and which lets go of the blocks no block to come needs.
fn shedding(node: u64) -> Config {
    config(node).reaching(Depth::new(3))
}

#[test]
fn members_that_let_old_blocks_go_commit_what_those_that_keep_all_do() {
    for (seed, lost) in [(3, 0), (5, 20), (11, 35)] {
        let weather = Weather { seed, lost };
        let mut all = Network::of(weather, &[], shallow);
        let mut few = Network::of(weather, &[], shedding);
        // A height every few rounds: the members start again from the
        // last, and keep what that takes.
        for (tag, round) in (1..=6).map(|part| (part, u64::from(part) * 5)) {
            for network in [&mut all, &mut few] {
                network.act(1, Event::Submitted(command(tag, 10)));
                network.run(round);
            }
        }
        assert_eq!(all.agreed(), few.agreed(), "seed {seed}");
        assert_eq!(all.ordered(), few.ordered(), "seed {seed}");
        assert!(commits(&few.agreed()) > 12, "seed {seed}");
        for (kept, shed) in all.seats.iter().zip(&few.seats) {
            // What it holds of the rounds two floors under the leader
            // block that committed the last height is its own last, if
            // that.
            let old = |core: &Core| {
                (1..=12)
                    .flat_map(|round| core.of(Round::new(round)))
                    .filter(|block| block.header().round() < core.round())
                    .count()
            };
            assert!(old(&kept.core) >= 36, "seed {seed}: it keeps them");
            assert_eq!(old(&shed.core), 0, "seed {seed}: it lets them go");
        }
    }
}

#[test]
fn a_member_lets_old_blocks_go_once_its_node_holds_a_later_state() {
    let mut network = Network::of(CALM, &[], shallow);
    let given = [command(1, 10), command(2, 20), command(3, 30)];
    for (command, round) in given.iter().zip([4, 8, 20]) {
        network.act(1, Event::Submitted(command.clone()));
        network.run(round);
    }
    let held: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| network_blocks(&seat.core, &seat.kept))
        .collect();
    // It starts again with all the blocks, and commits every sub-DAG at
    // once: those of the first rounds are two floors under the last
    // height, and it holds them until its node has run the commands.
    let mut member = Core::recover(shedding(4), held.clone(), []);
    let step = member.handle(Event::Start);
    assert!(step.committed().len() > 12);
    assert_eq!(step.base(), None);
    let run: Vec<Vec<u8>> = step
        .committed()
        .iter()
        .flat_map(|subdag| member.commands(subdag))
        .map(<[u8]>::to_vec)
        .collect();
    let all: Vec<Vec<u8>> = given.iter().map(|one| one.as_bytes().to_vec()).collect();
    assert_eq!(run, all);
    let first = step.committed()[0].leader();
    let _next = member.handle(Event::Expired(Round::new(1)));
    assert!(member.block(first).is_some(), "its node may start there");
    // The state of the last height saved, it starts again there.
    let last = step.committed().iter().filter_map(Subdag::height).max();
    assert_eq!(last, Some(Height::new(3)));
    // The ledger as of a height it committed since it can give: what
    // goes into the state its node saves of that height.
    let second = member.base(Height::new(2)).unwrap();
    let third = member.base(Height::new(3)).unwrap();
    assert_eq!(second.height(), Height::new(2));
    assert!(second.slot() < third.slot());
    assert_eq!(member.base(Height::new(4)), None, "not committed");
    assert!(!member.left(Round::FIRST), "it lets none go yet");
    let saved = member.handle(Event::Saved(Height::new(3)));
    assert_eq!(saved.base(), Some(&third));
    assert_eq!(member.base(Height::new(3)), None, "saved since");
    let from = saved.base().unwrap().slot().round();
    assert!(from.get() > 8, "{from:?}");
    assert!(member.block(first).is_some(), "to keep with the base");
    let kept: Vec<Round> = member.held().map(|block| block.header().round()).collect();
    assert!(kept.is_sorted());
    assert!(kept.iter().all(|round| round.get() + 6 > from.get()));
    let again = member.handle(Event::Saved(Height::new(3)));
    assert_eq!(again.base(), None, "once");
    assert!(member.block(first).is_none(), "and then it lets them go");
    // One that holds no block of the rounds it keeps, no blocks of its
    // bring up: the first round it keeps is five under where it starts.
    assert!(member.left(Round::FIRST));
    assert!(member.left(Round::new(from.get() - 7)));
    assert!(!member.left(Round::new(from.get() - 6)));
    assert!(!member.left(from));
    assert!(!member.left(Round::new(u64::MAX)));
    // One that keeps every block starts again where the committee did.
    let mut whole = Core::recover(shallow(4), held, []);
    assert_eq!(whole.handle(Event::Start).committed(), step.committed());
    // The ledger as of a height is the same for it: it holds blocks
    // the other let go, and they are none of the rounds kept from there.
    assert_eq!(whole.base(Height::new(2)), Some(second));
    assert_eq!(whole.base(Height::new(3)), Some(third));
    assert_eq!(whole.handle(Event::Saved(Height::new(2))).base(), None);
    assert_eq!(whole.base(Height::new(2)), None, "saved since");
    assert!(whole.base(Height::new(3)).is_some(), "not that one");
    assert!(whole.block(first).is_some(), "and it lets nothing go");
    assert!(!whole.left(Round::FIRST));
}

/// Gives member 2 of `network` a command for each of `parts`, and runs
/// the network five rounds on after each.
fn heights(network: &mut Network, parts: std::ops::RangeInclusive<u8>) {
    for part in parts {
        network.act(1, Event::Submitted(command(part, 10)));
        network.run(u64::from(part) * 5);
    }
}

#[test]
fn a_member_that_let_old_blocks_go_starts_again_where_its_node_holds_the_state() {
    for (seed, lost) in [(3, 0), (5, 20), (11, 35)] {
        let mut network = Network::of(Weather { seed, lost }, &[], shedding);
        heights(&mut network, 1..=5);
        // Member 3 starts again with what it wrote down: the ledger as
        // of the last height, and the blocks it keeps for that.
        let seat = &mut network.seats[2];
        let (base, blocks) = seat.disk.clone();
        let base = base.unwrap();
        assert!(base.slot().round().get() > 12, "seed {seed}");
        assert!(blocks.iter().all(|block| block.header().round().get() > 6));
        let last = seat.core.round();
        seat.core = Core::resume(shedding(3), base.clone(), blocks, []);
        assert_eq!(seat.core.round(), last, "seed {seed}");
        seat.decided.retain(|(slot, _)| *slot <= base.slot());
        seat.committed.retain(|subdag| subdag.slot() <= base.slot());
        // It gives the decisions after that, and the heights go on
        // from the one it starts at, the same as the others'.
        heights(&mut network, 6..=8);
        let decided = network.agreed();
        assert!(commits(&decided) > 30, "seed {seed}");
        let again = &network.seats[2];
        assert_eq!(again.committed, network.ordered(), "seed {seed}");
        let run: Vec<u64> = again
            .committed
            .iter()
            .filter_map(Subdag::height)
            .map(Height::get)
            .collect();
        assert_eq!(run, (1..=8).collect::<Vec<u64>>(), "seed {seed}");
    }
}

#[test]
fn a_member_starts_again_at_a_state_its_node_took_with_its_own_last_block() {
    let mut network = Network::of(CALM, &[4], shedding);
    heights(&mut network, 1..=5);
    let (base, blocks) = network.seats[0].disk.clone();
    let base = base.unwrap();
    // Member 4 heard none of the others: it holds the block it made,
    // of a round they keep no blocks of.
    let mut behind = Core::recover(shedding(4), [], []);
    let made = behind.handle(Event::Start);
    let own = made.made()[0].header().id();
    assert!(network.seats[0].core.left(behind.round()));
    let early: Vec<BlockId> = behind.held().map(|block| block.header().id()).collect();
    assert!(early.contains(&own), "{early:?}");
    behind.leap(base.clone());
    let kept: Vec<BlockId> = behind.held().map(|block| block.header().id()).collect();
    assert_eq!(kept, [own], "its last alone");
    assert!(
        early
            .iter()
            .all(|id| *id == own || behind.block(*id).is_none())
    );
    // It takes in the blocks the others keep, and commits what they
    // did after that state.
    let mut committed = Vec::new();
    for block in blocks {
        let step = behind.handle(Event::Received(Box::new(block)));
        committed.extend(step.committed().iter().cloned());
    }
    assert!(!committed.is_empty());
    let after: Vec<Subdag> = network
        .ordered()
        .into_iter()
        .filter(|subdag| subdag.slot() > base.slot())
        .collect();
    assert_eq!(committed, after[..committed.len()]);
    let mut heights = committed.iter().filter_map(Subdag::height);
    assert!(heights.all(|height| height > base.height()));
}

#[test]
fn a_member_starts_again_after_its_own_last_block_though_it_keeps_none_of_that_round() {
    let mut network = Network::of(CALM, &[], shedding);
    heights(&mut network, 1..=5);
    // Member 4 made no block after its first, as far as it wrote down.
    let (base, blocks) = network.seats[0].disk.clone();
    let four = NodeId::new(4);
    let first = made(&network, 4, 1);
    let others = blocks
        .into_iter()
        .filter(|block| block.header().author() != four);
    let kept: Vec<Block> = others.chain([first.clone()]).collect();
    let mut member = Core::resume(shedding(4), base.unwrap(), kept, []);
    assert_eq!(member.round(), Round::new(1));
    assert_eq!(member.block(first.header().id()), Some(&first));
    assert!(member.held().any(|block| *block == first), "to keep");
    // Its next is abreast of the others' it holds, and comes after
    // that one.
    let step = member.handle(Event::Start);
    let waited = step.timer().map(|wait| Event::Expired(wait.round()));
    let late = waited.map(|expired| member.handle(expired));
    let mut made = step.made().iter().chain(late.iter().flat_map(Step::made));
    let next = made.next().cloned().unwrap();
    // The blocks after one it led it lacks, which those refer to.
    assert!(next.header().round().get() > 12);
    let own: Vec<BlockId> = next
        .cited()
        .iter()
        .filter(|cited| cited.author() == four)
        .map(|cited| cited.id())
        .collect();
    assert_eq!(own, [first.header().id()]);
}

/// A member of the shard's third epoch, whose leaders the votes of the
/// second pick: member 2 gave the one there was.
fn later(node: u64) -> Config {
    let mut votes = 1_u32.to_le_bytes().to_vec();
    votes.extend(2_u64.to_le_bytes());
    votes.extend(1_u64.to_le_bytes());
    let votes = Scores::decode(&mut Reader::new(&votes)).unwrap();
    let config = Config::new(NodeId::new(node), key(node), vouchers(), Epoch::new(2));
    config.led_after(&votes).restless()
}

#[test]
fn where_a_member_starts_again_says_its_epoch_and_the_votes_its_leaders_are_picked_by() {
    let mut network = Network::of(Weather { seed: 3, lost: 0 }, &[], later);
    heights(&mut network, 1..=5);
    let (base, _) = network.seats[0].disk.clone();
    let base = base.unwrap();
    assert_eq!(base.epoch(), Epoch::new(2));
    let votes = |node| base.led_by().of(NodeId::new(node));
    assert_eq!([1, 2, 3, 4].map(votes), [0, 1, 0, 0]);
}

#[test]
fn a_node_the_committee_does_not_hold_decides_what_the_members_do() {
    let mut network = Network::of(Weather { seed: 5, lost: 0 }, &[], config);
    network.run(8);
    let seat = &network.seats[0];
    let mut blocks = network_blocks(&seat.core, &seat.kept);
    blocks.sort_by_key(|block| block.header().round());
    // It makes no block, and so is in no round of its own.
    let mut node = Core::new(config(5));
    let mut decided = Vec::new();
    for block in blocks {
        let step = node.handle(Event::Received(Box::new(block)));
        assert_eq!(step.unfit(), None);
        assert!(step.made().is_empty());
        decided.extend(step.decided().iter().copied());
    }
    assert_eq!(node.round(), Round::FIRST);
    assert!(commits(&decided) > 3, "{}", commits(&decided));
    assert_eq!(decided, network.agreed()[..decided.len()]);
}

/// A member of a committee all of whose members lead every round, that
/// waits `brief` nanoseconds for the last leaders once one's block came
/// and holds an empty block back as long, and rests `linger` after its
/// last command.
fn brisk(node: u64, brief: u64, linger: u64) -> Config {
    let brief = Duration::from_nanos(brief);
    let cadence = Cadence::new(brief, brief, Duration::from_nanos(linger));
    config(node).led_by_all().paced(cadence)
}

/// The first blocks of `nodes`, each as a member of its own makes it.
fn firsts(nodes: &[u64]) -> Vec<Block> {
    nodes
        .iter()
        .map(|node| Core::new(config(*node)).handle(Event::Start).made()[0].clone())
        .collect()
}

#[test]
fn a_member_waits_for_the_last_leaders_briefly_once_one_came() {
    let mut member = Core::new(brisk(2, 3, 0));
    let _first = member.handle(Event::Start);
    let mut steps: Vec<Step> = firsts(&[1, 3])
        .into_iter()
        .map(|block| member.handle(Event::Received(Box::new(block))))
        .collect();
    // Member 4 leads round 1 too: its block has not come.
    let waited = steps.pop().unwrap();
    assert!(waited.made().is_empty(), "it waits");
    let wait = waited.timer().unwrap();
    assert_eq!(wait.round(), Round::new(1));
    assert_eq!(wait.patience(), Patience::Brief(Duration::from_nanos(3)));
    // A member that waits for every leader asks for the long wait.
    let mut strict = Core::new(config(2).led_by_all());
    let _start = strict.handle(Event::Start);
    let long = firsts(&[1, 3])
        .into_iter()
        .map(|block| strict.handle(Event::Received(Box::new(block))))
        .last()
        .unwrap();
    assert_eq!(long.timer().unwrap().patience(), Patience::Leaders);
    // The brief wait runs out: it goes on, and counts no lapse of the
    // leaders.
    let after = member.handle(Event::Expired(Round::new(1)));
    assert_eq!(after.made().len(), 1, "its block of round 2");
    assert_eq!(member.lapses(), 0);
    assert!(member.brief.is_empty(), "it waits briefly after no round");
    // Without one leader's block, it waits for the leaders as long as
    // its timer runs: member 1 alone leads round 1 here.
    let mut one = Core::new(config(2).paced(Cadence::new(
        Duration::from_nanos(3),
        Duration::ZERO,
        Duration::ZERO,
    )));
    let _begin = one.handle(Event::Start);
    let unled = firsts(&[3, 4])
        .into_iter()
        .map(|block| one.handle(Event::Received(Box::new(block))))
        .last()
        .unwrap();
    assert_eq!(unled.timer().unwrap().patience(), Patience::Leaders);
}

/// A member led by all that waits 3 ns at least for the last leaders,
/// and holds no block back.
fn quick(node: u64) -> Config {
    let brief = Duration::from_nanos(3);
    let cadence = Cadence::new(brief, Duration::ZERO, Duration::ZERO);
    config(node).led_by_all().paced(cadence)
}

#[test]
fn a_wait_for_the_last_leaders_stretches_as_they_come_late() {
    // Each step on the network takes a nanosecond: leaders' blocks come
    // tens of steps apart.
    let mut network = Network::of(CALM, &[], quick);
    network.run(20);
    let briefs: Vec<Duration> = network.seats[0]
        .waits
        .iter()
        .filter_map(|one| match one.patience() {
            Patience::Brief(brief) => Some(brief),
            Patience::Leaders => None,
        })
        .collect();
    assert_eq!(briefs.first(), Some(&Duration::from_nanos(3)), "at first");
    assert!(
        briefs.iter().any(|brief| *brief > Duration::from_nanos(3)),
        "{briefs:?}"
    );
}

#[test]
fn a_member_waits_briefly_for_no_leader_that_made_no_block_of_late() {
    // Member 1 is silent, and leads every round with the others.
    let mut network = Network::of(CALM, &[1], quick);
    network.run(10);
    let waits = &network.seats[0].waits;
    let rounds: BTreeSet<u64> = waits.iter().map(|one| one.round().get()).collect();
    assert!(
        rounds.iter().all(|round| *round <= 2),
        "it waits for it in the first rounds alone: {rounds:?}"
    );
    assert!(network.seats[0].core.round() > Round::new(5), "it goes on");
}

#[test]
fn a_member_holds_an_empty_block_back_for_a_command_to_go_with() {
    let held = |member: &mut Core| {
        let _first = member.handle(Event::Start);
        let steps: Vec<Step> = firsts(&[1, 3, 4])
            .into_iter()
            .map(|block| member.handle(Event::Received(Box::new(block))))
            .collect();
        steps
            .into_iter()
            .filter_map(|step| step.timer())
            .next_back()
    };
    let mut member = Core::new(brisk(2, 3, 0));
    let wait = held(&mut member).unwrap();
    assert_eq!(wait.patience(), Patience::Brief(Duration::from_nanos(3)));
    assert_eq!(member.round(), Round::new(1), "no block of round 2 yet");
    let given = member.handle(Event::Submitted(command(7, 3)));
    assert_eq!(given.made().len(), 1, "a command makes it at once");
    assert_eq!(given.made()[0].batch().commands(), [command(7, 3)]);
    assert!(member.brief.is_empty(), "it forgets the hold");
    // The hold runs out with no command: the block carries none.
    let mut idle = Core::new(brisk(2, 3, 0));
    let _wait = held(&mut idle).unwrap();
    let after = idle.handle(Event::Expired(Round::new(1)));
    assert_eq!(after.made().len(), 1);
    assert_eq!(after.made()[0].batch().commands(), []);
    // Nor is a block held back that says a ledger the last did not.
    let mut saying = Core::new(brisk(2, 3, 0));
    let _held = held(&mut saying).unwrap();
    let applied = Applied::new(Height::ZERO, Digest::new([5; 32]));
    let said = saying.handle(Event::Applied(Attested::new(applied, Applied::NONE)));
    assert_eq!(said.made().len(), 1, "it says so at once");
    // A member that holds nothing back makes it with the last block.
    let mut eager = Core::new(config(2).led_by_all());
    let _waits = held(&mut eager);
    assert_eq!(eager.round(), Round::new(2));
}

/// A member of a committee all of whose members lead every round, that
/// rests 5000 nanoseconds after its last command.
fn lingering(node: u64) -> Config {
    resting(node).led_by_all().paced(Cadence::new(
        Duration::from_nanos(1),
        Duration::from_nanos(1),
        Duration::from_micros(5),
    ))
}

#[test]
fn a_member_that_lingers_carries_a_command_with_its_next_block_and_rests_later() {
    // With `brief`, the round after the one a member is in when given a
    // second command: its block of that round carries it.
    let second = |member: fn(u64) -> Config| {
        let mut network = Network::of(CALM, &[], member);
        network.act(0, Event::Submitted(command(1, 3)));
        let _rests = network.rest_within(300);
        let round = network.seats[0].core.round().get();
        network.act(0, Event::Submitted(command(2, 3)));
        network.run(round + 1);
        let block = made(&network, 1, round + 1);
        let carried = block.batch().commands().to_vec();
        network.rest();
        (carried, network.clock)
    };
    // Resting at once, the first block after carries nothing.
    let (rested, _) = second(resting);
    assert_eq!(rested, []);
    let (lingered, clock) = second(lingering);
    assert_eq!(lingered, [command(2, 3)]);
    // And it rests in the end.
    assert!(clock > 5_000, "{clock}");
}

#[test]
fn a_late_member_takes_in_the_blocks_it_is_sent_latest_first() {
    let mut network = Network::new(Weather { seed: 7, lost: 0 }, &[4]);
    network.run(12);
    let mut blocks: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| seat.kept.iter().cloned())
        .collect();
    blocks.sort_by_key(|block| std::cmp::Reverse(block.header().round()));
    // Each waits for those of the rounds before it, which come later.
    let mut late = Core::new(config(4));
    for block in &blocks {
        let _step = late.handle(Event::Received(Box::new(block.clone())));
    }
    assert_eq!(late.waiting.len(), 0, "none waits");
    for block in &blocks {
        assert!(
            late.dag.get(block.header().id()).is_some(),
            "it took all in"
        );
    }
}

#[test]
fn a_block_that_waits_is_let_go_once_its_round_is_kept_no_more() {
    // A block of member 4 that names a parcel the member is never sent.
    let load = parcel(9, 1);
    let mut other = Network::of(Weather { seed: 9, lost: 0 }, &[], shedding);
    other.act(3, Event::Consigned(load.clone()));
    other.run(4);
    let stray = other.seats[3]
        .kept
        .iter()
        .find(|block| block.header().payload() == load.payload())
        .cloned()
        .unwrap();
    let mut network = Network::of(Weather { seed: 3, lost: 0 }, &[4], shedding);
    network.run(stray.header().round().get());
    network.act(0, Event::Received(Box::new(stray.clone())));
    let id = stray.header().id();
    assert!(network.seats[0].core.waiting.contains(id), "it waits");
    for (tag, round) in (1..=6).map(|part| (part, u64::from(part) * 5 + 5)) {
        network.act(0, Event::Submitted(command(tag, 10)));
        network.run(round);
    }
    assert!(commits(&network.agreed()) > 6);
    assert!(!network.seats[0].core.waiting.contains(id), "let go");
}

#[test]
fn a_member_sent_blocks_of_rounds_far_past_its_dag_is_behind_until_it_takes_them_in() {
    let mut network = Network::new(Weather { seed: 5, lost: 0 }, &[4]);
    network.run(40);
    let mut blocks: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| seat.kept.iter().cloned())
        .collect();
    blocks.sort_by_key(|block| std::cmp::Reverse(block.header().round()));
    let mut late = Core::new(config(4));
    assert_eq!(late.standing([]), Standing::Abreast);
    // One member's block of a round far on may be a faulty member's.
    let newest = &blocks[0];
    let _one = late.handle(Event::Received(Box::new(newest.clone())));
    assert_eq!(late.standing([]), Standing::Abreast, "one says so");
    // Two members' are one honest member's at least.
    let other = blocks
        .iter()
        .find(|block| block.header().author() != newest.header().author())
        .unwrap();
    let _two = late.handle(Event::Received(Box::new(other.clone())));
    assert_eq!(late.standing([]), Standing::Behind, "two say so");
    for block in &blocks {
        let _each = late.handle(Event::Received(Box::new(block.clone())));
    }
    let _start = late.handle(Event::Start);
    assert_eq!(late.standing([]), Standing::Abreast, "it caught up");
}

#[test]
fn a_member_back_is_behind_until_a_commit_takes_in_a_block_of_its_own() {
    let mut network = Network::new(Weather { seed: 7, lost: 0 }, &[4]);
    network.run(40);
    for seat in &network.seats {
        assert_eq!(seat.core.standing([]), Standing::Abreast, "theirs commit");
    }
    let kept: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| seat.kept.iter().cloned())
        .collect();
    network
        .seats
        .push(Seat::new(Core::new(config(4)), (1..=4).collect()));
    network.honest += 1;
    let back = network.seats.len() - 1;
    for block in kept {
        network.act(back, Event::Received(Box::new(block)));
    }
    network.act(back, Event::Start);
    let late = &network.seats[back].core;
    assert!(late.round() > Round::new(40), "it made a block abreast");
    assert_eq!(late.standing([]), Standing::Behind, "none of its commits");
    network.run(60);
    assert_eq!(
        network.seats[back].core.standing([]),
        Standing::Abreast,
        "the others took its blocks in"
    );
}

#[test]
fn a_member_the_others_say_are_far_past_its_dag_is_behind() {
    let late = Core::new(config(4));
    let far = Round::new(late.dag.reach().get() + super::LAGGING);
    let near = far.before().unwrap();
    assert_eq!(
        late.standing([(NodeId::new(2), far)]),
        Standing::Abreast,
        "one may lie"
    );
    assert_eq!(
        late.standing([(NodeId::new(2), far), (NodeId::new(3), near)]),
        Standing::Abreast,
        "one is near"
    );
    assert_eq!(
        late.standing([(NodeId::new(2), far), (NodeId::new(3), far)]),
        Standing::Behind,
        "two say so"
    );
}

#[test]
fn a_member_that_comes_back_under_load_leaves_the_others_writing_and_none_laden() {
    let mut network = Network::of(Weather { seed: 3, lost: 0 }, &[], shedding);
    heights(&mut network, 1..=4);
    // Member 3 goes down, after a block with a command that reached
    // none of the others; they write on without it.
    network.act(2, Event::Submitted(command(9, 10)));
    let three = NodeId::new(3);
    network
        .sent
        .retain(|(_, block)| block.header().author() != three);
    let down = network.seats.remove(2);
    network.honest -= 1;
    heights(&mut network, 5..=10);
    // It comes back with what it wrote down, far behind them: they let
    // go the blocks after it, and its node takes the state they hold.
    let (base, blocks) = down.disk;
    let mut back = Core::resume(shedding(3), base.unwrap(), blocks, []);
    assert!(network.seats[0].core.left(back.round()));
    let (theirs, _) = network.seats[0].disk.clone();
    back.leap(theirs.unwrap());
    network.seats.insert(2, Seat::new(back, (1..=4).collect()));
    network.honest += 1;
    heights(&mut network, 11..=16);
    for seat in &network.seats {
        let last = seat.committed.iter().filter_map(Subdag::height).max();
        assert_eq!(last, Some(Height::new(16)), "member {}", seat.core.node());
    }
    // With nothing more to commit, no block it holds or let go keeps a
    // member from resting.
    network.run(100);
    for seat in &network.seats {
        assert!(seat.core.drain.unladen(), "member {}", seat.core.node());
        assert_eq!(seat.core.standing([]), Standing::Abreast);
    }
}
