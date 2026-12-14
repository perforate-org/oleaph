//! A committee of the DAG consensus ([`oleaph_bft::dag`]) on a seeded
//! network: blocks are lost and delayed, members are cut off, lose power
//! and start again with what they kept, and one may make two blocks a
//! round and show each to half the others.
//!
//! The members are [`Core`]s, which do no I/O, so an [`Assembly`] needs
//! no runtime: it steps a clock, and every choice comes from its seed.
//! It keeps for each member what the member's node would: every block it
//! holds is on disk before a block it makes is sent, so power loss takes
//! only the blocks that came after its last own.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_bft::dag::{
    Block, BlockId, Command, Config, Decision, Event, Round, Scores, Slot, Subdag,
};
use oleaph_bft::{Committee, Domain, Epoch, Height, Vouchers};
use oleaph_consensus::NodeId;
use oleaph_crypto::KeyPurpose;
use oleaph_shard::ShardId;

use self::record::Record;
use self::seat::Seat;
use crate::Rng;
use crate::cluster::secret;

mod record;
mod seat;

/// The shard the committee signs for.
const SHARD: ShardId = ShardId::new(41);

/// What the network does with the blocks it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Weather {
    lost: u64,
    delay: u64,
    patience: u64,
}

impl Weather {
    /// A network that loses `lost` blocks in a thousand and takes up to
    /// `delay` ticks more than one to carry a block.
    #[must_use]
    pub const fn new(lost: u64, delay: u64) -> Self {
        Self {
            lost,
            delay,
            patience: delay.saturating_mul(4).saturating_add(4),
        }
    }
}

impl Default for Weather {
    /// A network that loses nothing and carries a block in a tick.
    fn default() -> Self {
        Self::new(0, 0)
    }
}

/// How an assembly broke a rule of the consensus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Discord {
    /// A member decided a slot otherwise than a member before it.
    #[error("member {member} decides {slot:?} otherwise than the others")]
    Disagreed {
        /// The member.
        member: NodeId,
        /// The slot.
        slot: Slot,
    },
    /// A member committed other blocks by a slot's leader block than a
    /// member before it, or in another order.
    #[error("member {member} commits other blocks by {slot:?}, or in another order")]
    Disordered {
        /// The member.
        member: NodeId,
        /// The slot.
        slot: Slot,
    },
    /// A member got a certificate that too few members signed, or of a
    /// ledger the members did not commit.
    #[error("member {member} got an unsound certificate of {height}")]
    Miscertified {
        /// The member.
        member: NodeId,
        /// The height the certificate is of.
        height: Height,
    },
    /// A member that follows the rules made two blocks of a round.
    #[error("member {member} made a second block of {round:?}")]
    TwoBlocks {
        /// The member.
        member: NodeId,
        /// The round.
        round: Round,
    },
    /// No committee has this many members.
    #[error("no committee of {0} members")]
    NoCommittee(u64),
}

/// A committee of the DAG consensus on a seeded network.
#[derive(Debug)]
pub struct Assembly {
    rng: Rng,
    weather: Weather,
    seats: Vec<Seat>,
    /// The blocks on their way: when each arrives, in the order sent, and
    /// whom it goes to.
    flights: BTreeMap<(u64, u64), (NodeId, Block)>,
    sent: u64,
    clock: u64,
    /// The members no block goes to or comes from.
    cut: BTreeSet<NodeId>,
    /// The decisions the members that follow the rules gave, in order.
    record: Record,
}

impl Assembly {
    /// Members 1 to `members`, started, on the network `weather` of
    /// `seed`. They make every block they may, with commands to commit
    /// or without.
    ///
    /// # Errors
    ///
    /// When no committee has that many members.
    pub fn new(seed: u64, members: u64, weather: Weather) -> Result<Self, Discord> {
        Self::of(seed, members, weather, Config::restless)
    }

    /// The same committee, of members that rest when they want nothing
    /// more of the DAG, as a shard's do: they make no block until a
    /// client gives one a command.
    ///
    /// # Errors
    ///
    /// When no committee has that many members.
    pub fn resting(seed: u64, members: u64, weather: Weather) -> Result<Self, Discord> {
        Self::of(seed, members, weather, |config| config)
    }

    /// The committee of [`Assembly::new`] in the epoch after one that
    /// committed what `scores` counts: those that scored best lead it.
    ///
    /// # Errors
    ///
    /// When no committee has that many members.
    pub fn led_after(
        seed: u64,
        members: u64,
        weather: Weather,
        scores: &Scores,
    ) -> Result<Self, Discord> {
        Self::of(seed, members, weather, |config| {
            config.restless().led_after(scores)
        })
    }

    /// Members 1 to `members`, each as `conduct` makes it, started, on
    /// the network `weather` of `seed`.
    fn of(
        seed: u64,
        members: u64,
        weather: Weather,
        conduct: impl Fn(Config) -> Config,
    ) -> Result<Self, Discord> {
        let ids: BTreeSet<NodeId> = (1..=members).map(NodeId::new).collect();
        let keys = ids
            .iter()
            .map(|id| (*id, secret(*id).public_key(KeyPurpose::Consensus)))
            .collect();
        let committee = Committee::new(keys).map_err(|_unfit| Discord::NoCommittee(members))?;
        let vouchers = Vouchers::new(committee.clone(), Domain::of(SHARD, &committee));
        let seats: Vec<Seat> = ids
            .iter()
            .map(|id| {
                let key = secret(*id).signing_key(KeyPurpose::Consensus);
                let config = conduct(Config::new(*id, key, vouchers.clone(), Epoch::FIRST));
                let mut others = ids.clone();
                let _own = others.remove(id);
                Seat::new(config, others, vouchers.clone())
            })
            .collect();
        let mut assembly = Self {
            rng: Rng::new(seed),
            weather,
            seats,
            flights: BTreeMap::new(),
            sent: 0,
            clock: 0,
            cut: BTreeSet::new(),
            record: Record::new(),
        };
        for seat in 0..assembly.seats.len() {
            assembly.act(seat, Event::Start)?;
        }
        Ok(assembly)
    }

    /// Makes `member` two members in one: each makes its own blocks, one
    /// shows them to every other of the others and one to the rest, and
    /// both are sent what `member` is.
    ///
    /// # Errors
    ///
    /// When a member that follows the rules breaks one.
    pub fn two_faced(&mut self, member: NodeId) -> Result<(), Discord> {
        let Some(seat) = self.seats.iter_mut().find(|seat| seat.node() == member) else {
            return Ok(());
        };
        let face = seat.split();
        self.seats.push(face);
        self.act(self.seats.len().saturating_sub(1), Event::Start)
    }

    /// Cuts `member` off: no block goes to it or comes from it until
    /// [`Self::heal`].
    pub fn isolate(&mut self, member: NodeId) {
        let _new = self.cut.insert(member);
    }

    /// Joins every member that was cut off to the others again.
    pub fn heal(&mut self) {
        self.cut.clear();
    }

    /// Takes the power from `member`: it starts again with the blocks on
    /// its disk, which are those it held when it made its last. Returns
    /// how many blocks it lost.
    ///
    /// # Errors
    ///
    /// When a member that follows the rules breaks one.
    pub fn power_loss(&mut self, member: NodeId) -> Result<usize, Discord> {
        let mut lost: usize = 0;
        for seat in self.seated(member) {
            if let Some(found) = self.seats.get_mut(seat) {
                lost = lost.saturating_add(found.restart());
            }
            self.act(seat, Event::Start)?;
        }
        Ok(lost)
    }

    /// A client gives `member` a command: its next block with room
    /// carries it, unless it loses power before. Of a member with two
    /// faces, one is given it.
    ///
    /// # Errors
    ///
    /// When a member that follows the rules breaks one.
    pub fn submit(&mut self, member: NodeId, command: Command) -> Result<(), Discord> {
        self.seated(member)
            .first()
            .map_or(Ok(()), |seat| self.act(*seat, Event::Submitted(command)))
    }

    /// The sub-DAGs the members that follow the rules committed, in
    /// order: no two of them committed different ones, or at other
    /// heights or times.
    #[must_use]
    pub fn committed(&self) -> &[Subdag] {
        self.record.committed()
    }

    /// The height of the highest ledger a member that follows the rules
    /// got a certificate of: more than `f` members said they applied it,
    /// each once it had run the commands up to it.
    #[must_use]
    pub fn certified(&self) -> Option<Height> {
        self.seats.iter().filter_map(Seat::certified).max()
    }

    /// The commands of the committed sub-DAGs, in the order they run.
    #[must_use]
    pub fn commands(&self) -> Vec<Command> {
        self.record
            .committed()
            .iter()
            .flat_map(Subdag::blocks)
            .filter_map(|id| self.seats.iter().find_map(|seat| seat.holds(*id)))
            .flat_map(|block| block.batch().commands().iter().cloned())
            .collect()
    }

    /// The rounds `member` made two blocks of, one with each face.
    #[must_use]
    pub fn doubled(&self, member: NodeId) -> usize {
        let mut faces = self.seats.iter().filter(|seat| seat.node() == member);
        match (faces.next(), faces.next()) {
            (Some(one), Some(other)) => one.doubled(other),
            _ => 0,
        }
    }

    /// Lets `ticks` ticks of the clock pass.
    ///
    /// # Errors
    ///
    /// When a member that follows the rules breaks one.
    pub fn run(&mut self, ticks: u64) -> Result<(), Discord> {
        for _ in 0..ticks {
            self.tick()?;
        }
        Ok(())
    }

    /// The round of `member`'s last block.
    #[must_use]
    pub fn round(&self, member: NodeId) -> Option<Round> {
        self.seats
            .iter()
            .find(|seat| seat.node() == member)
            .map(Seat::round)
    }

    /// The decisions the members that follow the rules gave, in order:
    /// no two of them gave different ones.
    #[must_use]
    pub fn decided(&self) -> &[(Slot, Decision)] {
        self.record.given()
    }

    /// How many slots `member` has given the decisions of since it last
    /// started.
    #[must_use]
    pub fn given(&self, member: NodeId) -> Option<usize> {
        self.seats
            .iter()
            .find(|seat| seat.node() == member)
            .map(Seat::given)
    }

    /// The seats of `member`: two when it has two faces.
    fn seated(&self, member: NodeId) -> Vec<usize> {
        self.seats
            .iter()
            .enumerate()
            .filter(|(_, seat)| seat.node() == member)
            .map(|(index, _)| index)
            .collect()
    }

    /// One tick: the blocks due arrive, the timers due run out, and now
    /// and then every member shows its last block and asks for what it
    /// lacks.
    fn tick(&mut self) -> Result<(), Discord> {
        self.clock = self.clock.saturating_add(1);
        // What is sent in this tick arrives in a later one, so the blocks
        // due are those on their way now.
        let later = self.flights.split_off(&(self.clock.saturating_add(1), 0));
        let landing = std::mem::replace(&mut self.flights, later);
        for (to, block) in landing.into_values() {
            self.deliver(to, &block)?;
        }
        for seat in 0..self.seats.len() {
            let due = self
                .seats
                .get_mut(seat)
                .and_then(|found| found.timed_out(self.clock));
            if let Some(round) = due {
                self.act(seat, Event::Expired(round))?;
            }
        }
        if self.clock.is_multiple_of(self.weather.patience) {
            self.gossip();
        }
        Ok(())
    }

    /// Every member sends its last block again, and is sent each block
    /// it lacks by a member that holds it, and the blocks of a round it
    /// asks a member for.
    fn gossip(&mut self) {
        for seat in 0..self.seats.len() {
            let Some(found) = self.seats.get(seat) else {
                continue;
            };
            let node = found.node();
            let audience = found.audience().clone();
            let (last, wanted) = found.reminders();
            if let Some(block) = last {
                self.send(node, &audience, &block);
            }
            for id in wanted {
                self.fetch(node, id);
            }
            let unshown = found_unshown(&self.seats, seat);
            for (author, block) in unshown {
                self.send(author, &BTreeSet::from([node]), &block);
            }
        }
    }

    /// Sends `to` the block `id` from a member that holds it, if one
    /// does.
    fn fetch(&mut self, to: NodeId, id: BlockId) {
        let holders: Vec<(NodeId, Block)> = self
            .seats
            .iter()
            .filter_map(|other| Some((other.node(), other.holds(id)?.clone())))
            .collect();
        if let Some((holder, block)) = self.rng.pick(&holders).cloned() {
            self.send(holder, &BTreeSet::from([to]), &block);
        }
    }

    /// Sends `block` from `from` to each of `audience`, unless one of the
    /// two is cut off or the network loses it.
    fn send(&mut self, from: NodeId, audience: &BTreeSet<NodeId>, block: &Block) {
        if self.cut.contains(&from) {
            return;
        }
        let reached: Vec<NodeId> = audience.difference(&self.cut).copied().collect();
        for to in &reached {
            if self.rng.chance(self.weather.lost) {
                continue;
            }
            let due = self
                .clock
                .saturating_add(1)
                .saturating_add(self.rng.between(0, self.weather.delay));
            self.sent = self.sent.saturating_add(1);
            let _none = self.flights.insert((due, self.sent), (*to, block.clone()));
        }
    }

    /// Hands `block` to the member `to`, or to both its faces.
    fn deliver(&mut self, to: NodeId, block: &Block) -> Result<(), Discord> {
        for seat in self.seated(to) {
            let Some(found) = self.seats.get_mut(seat) else {
                continue;
            };
            let did = found.sent(block, self.clock, self.weather.patience, &mut self.record)?;
            self.carry(seat, did);
        }
        Ok(())
    }

    /// Tells the member in `seat` of `event`.
    fn act(&mut self, seat: usize, event: Event) -> Result<(), Discord> {
        let Some(found) = self.seats.get_mut(seat) else {
            return Ok(());
        };
        let did = found.told(event, self.clock, self.weather.patience, &mut self.record)?;
        self.carry(seat, did);
        Ok(())
    }

    /// Sends the blocks the member in `seat` made, and asks at once for
    /// the blocks it lacks: again with the gossip, while the answer is
    /// lost.
    fn carry(&mut self, seat: usize, (made, asked): (Vec<Block>, Vec<BlockId>)) {
        let Some(found) = self.seats.get(seat) else {
            return;
        };
        let node = found.node();
        let audience = found.audience().clone();
        for block in &made {
            self.send(node, &audience, block);
        }
        for id in asked {
            self.fetch(node, id);
        }
    }
}

/// The blocks the member in `seat` asks others for by their round, each
/// with the member that holds it and is asked.
fn found_unshown(seats: &[Seat], seat: usize) -> Vec<(NodeId, Block)> {
    let Some(asking) = seats.get(seat) else {
        return Vec::new();
    };
    asking
        .unshown()
        .iter()
        .flat_map(|(author, round)| {
            seats
                .iter()
                .filter(|asked| asked.node().eq(author))
                .flat_map(|asked| asked.of_round(*round))
                .map(|block| (*author, block))
        })
        .collect()
}
