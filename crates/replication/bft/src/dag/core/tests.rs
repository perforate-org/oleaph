//! Four members on a network that delays, reorders and loses blocks, with
//! a member that is silent, makes two blocks a round, or loses power.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;

use super::{Config, Core, Event, Step};
use crate::checkpoint::Height;
use crate::dag::{Applied, Attested, Block, BlockId, Decision, Round, Slot};
use crate::fixture::{key, vouchers};
use crate::view::{Epoch, Time};

fn config(node: u64) -> Config {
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
    timer: Option<Round>,
    decided: Vec<(Slot, Decision)>,
}

struct Network {
    seats: Vec<Seat>,
    /// The blocks on their way, each with the member it goes to.
    sent: Vec<(u64, Block)>,
    weather: Weather,
    clock: u64,
}

impl Network {
    /// Members 1 to 4 but `absent`, each sending to all the others.
    fn new(weather: Weather, absent: &[u64]) -> Self {
        let seats = (1..=4)
            .filter(|node| !absent.contains(node))
            .map(|node| Seat::new(Core::new(config(node)), (1..=4).collect()))
            .collect();
        Self {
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
        // What it lacks, any member that holds it sends: never lost, as a
        // member asks again until it has it.
        for id in step.wanted() {
            let held = self.seats.iter().find_map(|other| other.core.block(*id));
            self.sent.extend(held.cloned().map(|block| (from, block)));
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

    /// Runs until every running member has made a block of `round`:
    /// blocks arrive in any order, and a member that waits for a leader
    /// with nothing on its way gives up waiting.
    fn run(&mut self, round: u64) {
        for seat in 0..self.seats.len() {
            self.act(seat, Event::Start);
        }
        for _ in 0..20_000 {
            if self
                .seats
                .iter()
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

    /// Every timer runs out; and every member is sent again the blocks
    /// the others kept, as a member that hears nothing asks for them.
    fn expire(&mut self) {
        for seat in 0..self.seats.len() {
            if let Some(round) = self.seats[seat].timer.take() {
                self.act(seat, Event::Expired(round));
            }
        }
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
        longest.to_vec()
    }
}

impl Seat {
    fn new(core: Core, hears: Vec<u64>) -> Self {
        Self {
            core,
            hears,
            kept: Vec::new(),
            timer: None,
            decided: Vec::new(),
        }
    }

    fn absorb(&mut self, step: &Step) {
        self.kept.extend(step.made().iter().cloned());
        self.timer = step.timer().or(self.timer);
        self.decided.extend(step.decided());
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
        seat.core = Core::recover(config(3), held);
        seat.decided.clear();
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
            front.extend(block.refs().iter().copied());
        }
    }
    held.into_values().collect()
}

#[test]
fn a_block_of_another_epoch_or_another_hand_is_unfit() {
    let mut member = Core::new(config(2));
    let mut other_epoch = Core::new(Config::new(
        NodeId::new(1),
        key(1),
        vouchers(),
        Epoch::new(1),
    ));
    let stray = other_epoch.handle(Event::Start).made()[0].clone();
    let step = member.handle(Event::Received(Box::new(stray)));
    assert_eq!(
        step.unfit(),
        Some(super::Unfit::OtherEpoch(Epoch::new(1))),
        "another epoch"
    );
    let mut forger = Core::new(Config::new(
        NodeId::new(1),
        key(3),
        vouchers(),
        Epoch::FIRST,
    ));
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
        let refs = made[0].refs();
        assert!(
            refs.contains(&twins[first].header().id()),
            "the first it took in"
        );
        assert!(
            !refs.contains(&twins[1 - first].header().id()),
            "not the other"
        );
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
    assert!(made[0].refs().contains(&own.header().id()), "after its own");
    assert!(
        !made[0].refs().contains(&twin.header().id()),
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
