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
//!
//! The members send each other what [`oleaph_bft::dag::Message`] says,
//! as a node does: each shows its blocks with what they reach, asks for
//! what it lacks, and says now and then how far it holds blocks. The
//! commands too long for a block go apart, before the block that names
//! them, and a member that lacks them asks the block's author.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::Duration;

use oleaph_bft::dag::{
    Base, Block, BlockId, Cadence, Command, Config, Decision, Depth, Event, Message, Parcel, Quota,
    Round, Scores, Slot, Subdag,
};
use oleaph_bft::{Change, Committee, Domain, Epoch, Height, Milestone, Succession, Vouchers};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{KeyPurpose, SigningKey, VoteSecret};
use oleaph_shard::ShardId;

use self::record::Record;
use self::seat::Seat;
use crate::Rng;
use crate::cluster::{drawn, secret};

mod record;
mod seat;

/// The shard the committee signs for.
const SHARD: ShardId = ShardId::new(41);

/// What the network does with the blocks it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Weather {
    lost: u64,
    delay: u64,
    beat: u64,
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
            beat: delay.saturating_mul(2).saturating_add(2),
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

/// The key member `id` votes with in `epoch`. It signs alike in every run.
fn vote(id: NodeId, epoch: Epoch) -> SigningKey {
    let Ok(secret) = VoteSecret::draw(|bytes| {
        *bytes = drawn(id, epoch.get());
        Ok::<_, Infallible>(())
    });
    secret.signing_key().repeatable()
}

/// A committee of the DAG consensus on a seeded network.
#[derive(Debug)]
pub struct Assembly {
    rng: Rng,
    weather: Weather,
    seats: Vec<Seat>,
    /// The messages on their way: when each arrives, in the order sent,
    /// from whom and to whom.
    flights: BTreeMap<(u64, u64), (NodeId, NodeId, Message)>,
    sent: u64,
    /// How many blocks were sent.
    carried: u64,
    clock: u64,
    /// The members no block goes to or comes from.
    cut: BTreeSet<NodeId>,
    /// The decisions the members that follow the rules gave, in order.
    record: Record,
    /// How many times a member took the state another's node holds.
    leaps: u64,
    /// Who vouches for the shard in the newest epoch a change was made
    /// to.
    vouchers: Vouchers,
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

    /// The committee of [`Assembly::resting`], whose members all lead
    /// every round and pace themselves as a node's do: a tick for the
    /// other leaders once one's block came, a tick an empty block held
    /// back, and at rest thirty ticks after their last command.
    ///
    /// # Errors
    ///
    /// When no committee has that many members.
    pub fn brisk(seed: u64, members: u64, weather: Weather) -> Result<Self, Discord> {
        let tick = Duration::from_nanos(1);
        let cadence = Cadence::new(tick, tick, tick.saturating_mul(30));
        Self::of(seed, members, weather, |config| {
            config.led_by_all().paced(cadence)
        })
    }

    /// The committee of [`Assembly::new`], whose members' commands may
    /// wait for the leaders as `quota` has it.
    ///
    /// # Errors
    ///
    /// When no committee has that many members.
    pub fn rationed(
        seed: u64,
        members: u64,
        weather: Weather,
        quota: Quota,
    ) -> Result<Self, Discord> {
        Self::of(seed, members, weather, |config| {
            config.restless().within(quota)
        })
    }

    /// The committee of [`Assembly::new`], whose blocks have their
    /// floors `depth` under them: its members let go of the blocks no
    /// block to come needs that much sooner.
    ///
    /// # Errors
    ///
    /// When no committee has that many members.
    pub fn reaching(
        seed: u64,
        members: u64,
        weather: Weather,
        depth: Depth,
    ) -> Result<Self, Discord> {
        Self::of(seed, members, weather, |config| {
            config.restless().reaching(depth)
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
            .map(|id| (*id, vote(*id, Epoch::FIRST).verifying_key()))
            .collect();
        let committee = Committee::new(keys).map_err(|_unfit| Discord::NoCommittee(members))?;
        let vouchers = Vouchers::new(
            Epoch::FIRST,
            committee.clone(),
            Domain::of(SHARD, &committee),
        );
        let seats: Vec<Seat> = ids
            .iter()
            .map(|id| {
                let key = vote(*id, Epoch::FIRST);
                let config = conduct(Config::new(*id, key, vouchers.clone()));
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
            carried: 0,
            clock: 0,
            cut: BTreeSet::new(),
            record: Record::new(),
            leaps: 0,
            vouchers,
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
                lost = lost.saturating_add(found.restart(&self.record));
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
            .map_or(Ok(()), |seat| self.act(*seat, Event::given(command)))
    }

    /// The committee is to go on in the next epoch, under new keys, and
    /// a client gives `member` the command that ends this one,
    /// `command`: the height that runs it is the epoch's last, and what
    /// the committee commits after it is no height. The members then
    /// start in the next epoch, led by those that voted most in this
    /// one. A member with two faces stays behind. Whoever ends the epoch
    /// has the whole committee's word for it at once: the wait for a
    /// quorum's is the node's, and `Member`'s tests have it.
    ///
    /// # Errors
    ///
    /// When a member that follows the rules breaks one.
    pub fn end_epoch(&mut self, member: NodeId, command: Command) -> Result<(), Discord> {
        let members: Vec<NodeId> = self.vouchers.committee().members().collect();
        let listens = |id: &NodeId| {
            let port = u16::try_from(id.get()).unwrap_or(u16::MAX);
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            (
                *id,
                Peer::new(addr, secret(*id).public_key(KeyPurpose::Transport)),
            )
        };
        let peers = members.iter().map(listens).collect();
        let now = Epoch::new(u64::try_from(self.record.newest()).unwrap_or(u64::MAX));
        let next = now.next().unwrap_or(now);
        let renewed = members
            .iter()
            .map(|id| (*id, vote(*id, next).verifying_key()));
        let Ok(committee) = Committee::new(renewed.collect()) else {
            return Ok(());
        };
        let Some(change) = Change::new(next, committee, peers) else {
            return Ok(());
        };
        let keys: Vec<SigningKey> = members.iter().map(|id| vote(*id, now)).collect();
        let signers = members.iter().copied().zip(&keys);
        let succession = Succession::sign(change, Milestone::NONE, self.vouchers.domain(), signers);
        if let Ok(vouchers) = succession.follow(&self.vouchers) {
            self.vouchers = vouchers;
        }
        self.record.ends(command.clone(), succession);
        self.submit(member, command)
    }

    /// The epoch `member` sits in.
    #[must_use]
    pub fn epoch(&self, member: NodeId) -> Option<Epoch> {
        self.seats
            .iter()
            .find(|seat| seat.node() == member)
            .map(Seat::epoch)
    }

    /// A client gives `member` commands too long to travel with a
    /// block: its next block with room names them, after the commands
    /// it was given before, unless it loses power before. Of a member
    /// with two faces, one is given them.
    ///
    /// # Errors
    ///
    /// When a member that follows the rules breaks one.
    pub fn consign(&mut self, member: NodeId, parcel: Parcel) -> Result<(), Discord> {
        self.seated(member)
            .first()
            .map_or(Ok(()), |seat| self.act(*seat, Event::given(parcel)))
    }

    /// The sub-DAGs the members that follow the rules committed, in
    /// order, those of an epoch up to the one that ended it: no two of
    /// them committed different ones, or at other heights or times.
    #[must_use]
    pub fn committed(&self) -> Vec<Subdag> {
        self.record.run().cloned().collect()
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
        self.carried_by(|_| true)
    }

    /// As [`Assembly::commands`], those in the blocks of members with
    /// one face alone. What a client gave one with two each face may put
    /// in blocks of its own, and again when it finds the other's in its
    /// place.
    #[must_use]
    pub fn commands_told_once(&self) -> Vec<Command> {
        self.carried_by(|author| self.seated(author).len() == 1)
    }

    /// The commands of the committed blocks whose author is one of
    /// `whose`, in the order they run.
    fn carried_by(&self, whose: impl Fn(NodeId) -> bool) -> Vec<Command> {
        self.record
            .run()
            .flat_map(Subdag::blocks)
            .filter_map(|id| self.seats.iter().find_map(|seat| seat.holds(*id)))
            .filter(|block| whose(block.header().author()))
            .flat_map(|block| block.batch().commands().cloned())
            .collect()
    }

    /// The parcels the blocks of the committed sub-DAGs name, in the
    /// order they run.
    #[must_use]
    pub fn parcels(&self) -> Vec<Parcel> {
        let blocks = self.record.run().flat_map(Subdag::blocks);
        blocks
            .filter_map(|id| self.seats.iter().find_map(|seat| seat.holds(*id)))
            .filter_map(|block| block.header().payload().apart())
            .filter_map(|named| self.seats.iter().find_map(|seat| seat.parcel(named)))
            .cloned()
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

    /// How many blocks the members sent each other, each counted as
    /// often as it was sent.
    #[must_use]
    pub const fn carried(&self) -> u64 {
        self.carried
    }

    /// How many times a member that lacked blocks the others let go
    /// took the state another's node holds, and started again there.
    #[must_use]
    pub const fn leaps(&self) -> u64 {
        self.leaps
    }

    /// The round of `member`'s last block.
    #[must_use]
    pub fn round(&self, member: NodeId) -> Option<Round> {
        self.seats
            .iter()
            .find(|seat| seat.node() == member)
            .map(Seat::round)
    }

    /// How many blocks of `round` `member` holds.
    #[must_use]
    pub fn holds(&self, member: NodeId, round: Round) -> usize {
        self.seats
            .iter()
            .find(|seat| seat.node() == member)
            .map_or(0, |seat| seat.count(round))
    }

    /// The decisions the members that follow the rules gave in the
    /// newest epoch one of them sits in, in order: no two of them gave
    /// different ones.
    #[must_use]
    pub fn decided(&self) -> &[(Slot, Decision)] {
        self.record.given(self.record.newest())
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

    /// One tick: the nodes say what they applied since the last, the
    /// messages due arrive, the timers due run out, the
    /// members ask for the blocks that should have come, and now and
    /// then for what they still lack, and say how far they hold blocks.
    fn tick(&mut self) -> Result<(), Discord> {
        self.clock = self.clock.saturating_add(1);
        for seat in 0..self.seats.len() {
            self.catch_up(seat)?;
        }
        // What is sent in this tick arrives in a later one, so the
        // messages due are those on their way now.
        let later = self.flights.split_off(&(self.clock.saturating_add(1), 0));
        let landing = std::mem::replace(&mut self.flights, later);
        for (from, to, message) in landing.into_values() {
            self.deliver(from, to, &message)?;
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
        let beat = self.clock.is_multiple_of(self.weather.beat);
        let say = self.clock.is_multiple_of(self.weather.patience);
        for seat in 0..self.seats.len() {
            self.wait(seat);
            if beat {
                self.gossip(seat);
            }
            if say {
                self.say(seat);
            }
        }
        Ok(())
    }

    /// The member in `seat` asks the authors of the blocks of a round
    /// that did not come with the others for them.
    fn wait(&mut self, seat: usize) {
        let next = self.clock.saturating_add(self.weather.beat);
        let Some(found) = self.seats.get_mut(seat) else {
            return;
        };
        let node = found.node();
        for (author, round) in found.late(self.clock, next) {
            self.send(node, &[author], &Message::Round(author, round));
        }
    }

    /// The member in `seat` asks another again for the blocks it lacks
    /// by name, and the members whose blocks of a round or whose parcel
    /// it lacks for those.
    fn gossip(&mut self, seat: usize) {
        let Some(found) = self.seats.get_mut(seat) else {
            return;
        };
        let node = found.node();
        let (wanted, asks) = found.lacks();
        self.ask(node, None, wanted);
        for (whom, ask) in asks {
            self.send(node, &[whom], &ask);
        }
    }

    /// The member in `seat` tells the others how far it holds each
    /// member's blocks, to be sent what it missed.
    fn say(&mut self, seat: usize) {
        let Some(found) = self.seats.get(seat) else {
            return;
        };
        let (audience, said) = found.says();
        self.send(found.node(), &audience, &said);
    }

    /// Has `node` ask `whom`, or else any other member it reaches, for
    /// the blocks `names`: a node knows which of the others it has no
    /// connection to.
    fn ask(&mut self, node: NodeId, whom: Option<NodeId>, names: Vec<BlockId>) {
        let others: Vec<NodeId> = self
            .seats
            .iter()
            .map(Seat::node)
            .filter(|other| other.ne(&node))
            .filter(|other| !self.cut.contains(other))
            .collect();
        let Some(to) = whom.or_else(|| self.rng.pick(&others).copied()) else {
            return;
        };
        for want in Message::wants(names) {
            self.send(node, &[to], &want);
        }
    }

    /// Sends `message` from `from` to each of `audience`, unless one of
    /// the two is cut off or the network loses it.
    fn send(&mut self, from: NodeId, audience: &[NodeId], message: &Message) {
        if self.cut.contains(&from) {
            return;
        }
        for to in audience.iter().filter(|to| !self.cut.contains(to)) {
            if self.rng.chance(self.weather.lost) {
                continue;
            }
            let due = self
                .clock
                .saturating_add(1)
                .saturating_add(self.rng.between(0, self.weather.delay));
            self.sent = self.sent.saturating_add(1);
            self.carried = self.carried.saturating_add(blocks(message));
            let flight = (from, *to, message.clone());
            let _none = self.flights.insert((due, self.sent), flight);
        }
    }

    /// Hands `message` from `from` to the member `to`, or to both its
    /// faces: each answers what it asks, and takes in the blocks or
    /// the parcel it carries.
    fn deliver(&mut self, from: NodeId, to: NodeId, message: &Message) -> Result<(), Discord> {
        for seat in self.seated(to) {
            // One that lacks blocks this one let go takes the state its
            // node holds: the parts of the state travel as no block does,
            // and here they come at once.
            let offer = self.seats.get(seat).and_then(|found| found.offers(message));
            if let Some(base) = offer {
                self.leap(from, &base);
            }
            // One that says so from the epoch before takes the state
            // too, and goes on to this one.
            if matches!(message, Message::Holds(..)) {
                self.cross(from, seat)?;
            }
            let found = self.seats.get_mut(seat);
            let reply = found.and_then(|found| found.answers(from, message));
            if let Some(reply) = reply {
                self.send(to, &[from], &reply);
            }
            self.take(seat, from, message)?;
        }
        Ok(())
    }

    /// Has `member` start again at `base`, the ledger as of a state
    /// another member's node holds, if that is further than its own.
    fn leap(&mut self, member: NodeId, base: &Base) {
        for seat in self.seated(member) {
            let leapt = self
                .seats
                .get_mut(seat)
                .is_some_and(|found| found.leaps(base, &self.record));
            self.leaps = self.leaps.saturating_add(u64::from(leapt));
        }
    }

    /// Has `member` go on to the epoch the member in the seat `ahead`
    /// sits in, by the ledger as of the state that one's node holds, if
    /// `member` sits in the epoch before.
    fn cross(&mut self, member: NodeId, ahead: usize) -> Result<(), Discord> {
        let Some(succession) = self.record.ending().map(|(_, ending)| ending.clone()) else {
            return Ok(());
        };
        let base = self.seats.get(ahead).and_then(Seat::succession);
        let Some(base) = base.cloned() else {
            return Ok(());
        };
        for seat in self.seated(member) {
            let found = self.seats.get_mut(seat);
            if found.is_some_and(|found| found.crosses(&succession, &base, &self.record)) {
                self.leaps = self.leaps.saturating_add(1);
                self.act(seat, Event::Start)?;
            }
        }
        Ok(())
    }

    /// Hands the member in `seat` the blocks or the parcel `message`
    /// carries, which `from` sent.
    fn take(&mut self, seat: usize, from: NodeId, message: &Message) -> Result<(), Discord> {
        if let Message::Parcel(parcel) = message {
            return self.told(seat, from, Event::Delivered(from, parcel.clone()));
        }
        let Message::Blocks(blocks) = message else {
            return Ok(());
        };
        if let Some(found) = self.seats.get_mut(seat) {
            found.burst(from, blocks);
        }
        blocks
            .iter()
            .try_for_each(|block| self.hand(seat, from, block))?;
        let Some(found) = self.seats.get_mut(seat) else {
            return Ok(());
        };
        let own = found.node();
        for (peer, more) in found.onward() {
            self.send(own, &[peer], &more);
        }
        Ok(())
    }

    /// Tells the member in `seat` of `event`, which `from` brought it.
    fn told(&mut self, seat: usize, from: NodeId, event: Event) -> Result<(), Discord> {
        let Some(found) = self.seats.get_mut(seat) else {
            return Ok(());
        };
        let did = found.told(event, self.clock, self.weather.patience, &mut self.record)?;
        self.carry(seat, Some(from), did);
        Ok(())
    }

    /// Hands the member in `seat` the block `block` that `from` sent.
    fn hand(&mut self, seat: usize, from: NodeId, block: &Block) -> Result<(), Discord> {
        let Some(found) = self.seats.get_mut(seat) else {
            return Ok(());
        };
        let patience = self.weather.patience;
        let did = found.sent(block, self.clock, patience, &mut self.record)?;
        found.heard(from, block, self.clock.saturating_add(self.weather.beat));
        self.carry(seat, Some(from), did);
        Ok(())
    }

    /// Tells the member in `seat` what its node applied, if it did anything
    /// since the last event: else nothing happens, and chance is not asked.
    fn catch_up(&mut self, seat: usize) -> Result<(), Discord> {
        let Some(found) = self.seats.get_mut(seat) else {
            return Ok(());
        };
        let did = found.caught_up(self.clock, self.weather.patience, &mut self.record)?;
        if let Some(did) = did {
            self.carry(seat, None, did);
        }
        Ok(())
    }

    /// Tells the member in `seat` of `event`.
    fn act(&mut self, seat: usize, event: Event) -> Result<(), Discord> {
        let Some(found) = self.seats.get_mut(seat) else {
            return Ok(());
        };
        let did = found.told(event, self.clock, self.weather.patience, &mut self.record)?;
        self.carry(seat, None, did);
        Ok(())
    }

    /// Shows the others the blocks the member in `seat` made, and asks
    /// at once for the blocks it lacks, the member `from` whose block
    /// named them if one did: again with the gossip, while the answer is
    /// lost.
    fn carry(&mut self, seat: usize, from: Option<NodeId>, (made, asked): seat::Did) {
        let Some(found) = self.seats.get_mut(seat) else {
            return;
        };
        let node = found.node();
        let shown: Vec<(NodeId, Message)> =
            made.iter().flat_map(|block| found.shows(block)).collect();
        for (to, message) in shown {
            self.send(node, &[to], &message);
        }
        self.ask(node, from, asked);
    }
}

/// How many blocks `message` carries.
fn blocks(message: &Message) -> u64 {
    let Message::Blocks(blocks) = message else {
        return 0;
    };
    u64::try_from(blocks.len()).unwrap_or(u64::MAX)
}
