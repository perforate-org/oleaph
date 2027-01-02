//! One member's part in the consensus as a deterministic state machine:
//! events in, a [`Step`] out. It reads no clock, opens no socket and
//! writes no file: whoever runs it tells it what came and what time it
//! is, keeps the blocks it makes before sending them on, and sets the
//! timer it asks for.
//!
//! A member takes in the blocks it is sent, once it holds what they refer
//! to, and makes one block a round: after its own of the round before,
//! when it holds a quorum's blocks of that round and the block of each of
//! its leaders, or has waited for the leaders as long as its timer runs.
//! While nothing it holds commits for long it waits as long as that in
//! every round, for the committee to fall in step.
//! What its blocks decide it gives out in order, each slot once.
//!
//! Its blocks carry the commands it is given, as many as travel with a
//! block, and name the commands too long for that, which travel apart
//! ([`Parcel`]): a member takes a block in once it holds the commands
//! the block names. The sub-DAGs its decisions commit it gives out in order too,
//! one with commands a height of the ledger. Its blocks say what ledger
//! its node has applied, and once more than `f` members' blocks say the
//! same it gives out the certificate of that ledger. The member never
//! stops making blocks yet: the rule that lets an idle shard rest comes
//! next.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use oleaph_consensus::{NodeId, Tolerance};
use oleaph_crypto::SigningKey;

use self::blocks::Blocks;
use self::firsts::Firsts;
use self::freight::Freight;
use self::laden::Laden;
use self::rest::{Busy, Drain};
use self::spread::Spread;
use self::waiting::Waiting;
use self::witnesses::Witnesses;
pub use self::witnesses::Words;
use super::{
    Base, BlockId, Cited, Dag, Decider, Decision, Depth, Header, Ledger, Quota, Refusal, Rota,
    Round, Scope, Scores, Slot, Subdag, Turns,
};
use crate::checkpoint::Height;
use crate::committee::{Domain, Endorsement, Vouchers};
use crate::dag::{
    Attested, Batch, Block, BlockHeader, Carried, Claims, Origin, Parcel, Payload, Unsound, Vertex,
};
use crate::dag::{Certificate, Weight};
use crate::order::Docket;
use crate::vertex::{Given, Lane, Laned, Lanes, Load, Post, Posts, Sealed, Section};
use crate::view::{Epoch, Rank, Time};

mod blocks;
mod closing;
mod firsts;
mod freight;
mod handover;
mod journal;
mod laden;
mod propose;
mod rest;
mod spread;
mod waiting;
mod witnesses;

pub use self::closing::{Closing, Nonce, Onward, Presence, Stay};
pub use self::handover::Handover;
pub use self::journal::{Journal, Kept};
pub use self::propose::Proposer;

/// Who a member is, and the committee it sits in.
#[derive(Debug, Clone)]
pub struct Config {
    node: NodeId,
    /// The key it votes with: none unless it is the one the committee
    /// knows the member by.
    key: Option<SigningKey>,
    vouchers: Vouchers,
    rota: Rota,
    rest: Rest,
    quota: Quota,
    depth: Depth,
    keep: Keep,
    cadence: Cadence,
    /// The votes of the epoch before, by which this one's leaders are
    /// picked: none in a shard's first.
    led: Scores,
}

/// Which blocks a member keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// Every block it took in.
    All,
    /// Those of the rounds a block to come may need, and it needs to
    /// start again where its node holds the state: above two floors
    /// under the leader block that committed the last height its node
    /// saved ([`Depth::keeps`]).
    Needed,
}

/// How briefly a member waits for what may come at once, and how long
/// it goes on after its last command before it rests.
///
/// None of it bears on what commits, only on when blocks are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cadence {
    /// How long it waits for the other leaders of a round once it holds
    /// a quorum's blocks of the round and one leader's: none, to wait
    /// for every leader or as long as its timer runs.
    grace: Option<Duration>,
    /// How long it holds a block back that would carry nothing while no
    /// block it holds waits to commit commands: a command given meanwhile
    /// goes with it, not with the block a round later.
    hold: Duration,
    /// How long it goes on making blocks after the last time it held a
    /// command that did not commit, before it rests, if not for
    /// [`LINGERS`](rest::LINGERS) rounds: a command given meanwhile finds
    /// the committee awake.
    linger: Duration,
}

impl Cadence {
    /// Waits for every leader, holds no block back, and rests as soon
    /// as it may.
    pub const STRICT: Self = Self {
        grace: None,
        hold: Duration::ZERO,
        linger: Duration::ZERO,
    };

    /// Waits `grace` for the other leaders once it holds one's block,
    /// holds an empty block back `hold`, and rests `linger` after its
    /// last command.
    #[must_use]
    pub const fn new(grace: Duration, hold: Duration, linger: Duration) -> Self {
        Self {
            grace: Some(grace),
            hold,
            linger,
        }
    }
}

impl Default for Cadence {
    /// A quorum and a leader, then 3 ms for the other leaders; an empty
    /// block held back 1 ms; at rest half a second after the last
    /// command at most.
    fn default() -> Self {
        Self::new(
            Duration::from_millis(3),
            Duration::from_millis(1),
            Duration::from_millis(500),
        )
    }
}

/// How many rounds past its last block the others are when a member
/// makes no block of the rounds between, and starts again abreast of
/// them.
const BEHIND: u64 = 4;

/// How many rounds past those its DAG takes in the blocks a member is
/// sent are when it is [`Standing::Behind`]: it takes in those of long
/// ago, as one that starts again does, and its blocks come too late to
/// hold what it is given.
const LAGGING: u64 = 32;

/// How many rounds behind the others a member's blocks are when it seems to
/// have stopped: what one does alone is not to wait for it. One that is
/// merely far away or slow for a moment is a few rounds behind.
const SILENT: u64 = 8;

/// How many rounds past the last leader block it committed a member goes
/// before it takes the committee to be stuck, and [keeps step].
///
/// Members that hear each other in time commit a leader block two rounds
/// on, and one whose votes split once a leader block three rounds on
/// commits: a turn of the leaders' later at the most.
///
/// [keeps step]: Core::in_step
const STUCK: u64 = 16;

/// Whether a member keeps up with the rounds the others make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Standing {
    /// Its blocks are of the rounds the others make.
    Abreast,
    /// It takes in the blocks of rounds long past, or a state: what it
    /// is given now waits until it catches up.
    Behind,
}

/// Whether a member makes blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Making {
    /// It does, of each round it may.
    #[default]
    Goes,
    /// It makes one, and halts then.
    ///
    /// A member whose node has many heights to apply goes on so, one block
    /// each time its node applied some: the committee goes no faster than
    /// its nodes, and more commands go in a block. Were the member to make
    /// none until its node is done, the others would go on without it, and
    /// its node have the more to apply: whoever gave it commands would
    /// wait for as long as the others have any.
    Once,
    /// It makes none. It takes in the others' blocks as before.
    Halts,
}

/// How many times as long a member holds an empty block back while its node
/// applies what committed. Were its node to apply that before the member
/// went on, the block would wait as long.
const APPLIES: u32 = 64;

/// How many blocks a member makes in a step at most: with more to make
/// it goes on in the next.
const SPURT: usize = 64;

/// Whether a member stops making blocks when it wants nothing more of
/// the DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
    /// It stops, as a shard's members do (`Drains` in
    /// `specs/dag/dag.qnt`).
    Idle,
    /// It makes every block it may.
    Never,
}

impl Config {
    /// Member `node`, which signs with `key`, of the committee of
    /// `vouchers` in `epoch`, whose members lead in turn, one a round.
    /// It paces itself [`Cadence::STRICT`]. If that is not the key the
    /// committee knows it by, it is a [`Config::follower`].
    #[must_use]
    pub fn new(node: NodeId, key: SigningKey, vouchers: Vouchers) -> Self {
        Self::follower(node, vouchers).voting(Some(key))
    }

    /// The same member, which votes with `key`, if that is the key its
    /// committee knows it by, and otherwise makes no block and signs
    /// nothing.
    #[must_use]
    pub(crate) fn voting(mut self, key: Option<SigningKey>) -> Self {
        let known = self.vouchers.committee().key(self.node);
        self.key = key.filter(|key| known.is_some_and(|known| key.verifying_key() == *known));
        self
    }

    /// Node `node`, which follows what the committee of `vouchers` decides
    /// in `epoch` and has no key to vote with.
    #[must_use]
    pub fn follower(node: NodeId, vouchers: Vouchers) -> Self {
        let rota = Rota::new(vouchers.committee().members(), Rank::TOP);
        Self {
            node,
            key: None,
            vouchers,
            rota,
            rest: Rest::Idle,
            quota: Quota::default(),
            depth: Depth::default(),
            keep: Keep::Needed,
            cadence: Cadence::STRICT,
            led: Scores::default(),
        }
    }

    /// Its word, at `now`, that it sits in its epoch, if it votes there.
    #[must_use]
    pub fn present(&self, now: Time) -> Option<Presence> {
        let key = self.key.as_ref()?;
        Some(Presence::sign(key, self.vouchers.domain(), now))
    }

    /// The member's word, to one that asked with `nonce`, that it has not
    /// gone on from its epoch, if it votes in it.
    #[must_use]
    pub fn stays(&self, nonce: Nonce) -> Option<Stay> {
        let key = self.key.as_ref()?;
        Some(Stay::sign(key, self.vouchers.domain(), nonce))
    }

    /// The key it votes with, if it is the one the committee knows it by.
    #[must_use]
    pub const fn key(&self) -> Option<&SigningKey> {
        self.key.as_ref()
    }

    /// The same member, which keeps every block it took in.
    ///
    /// A member lets go of the blocks neither a block to come needs nor
    /// it to start again otherwise: those two floors under the leader
    /// block that committed the last height its node saved the state of
    /// ([`Event::Saved`], [`Depth::keeps`]). One more than that behind
    /// the others then finds no one to send it the blocks it lacks, and
    /// catches up by the state of a checkpoint.
    ///
    /// What a [`Step`] gives out a member holds until the next event
    /// either way: the commands of the sub-DAGs committed are read
    /// before that.
    #[must_use]
    pub const fn keeping(mut self) -> Self {
        self.keep = Keep::All;
        self
    }

    /// The same member, in a committee whose members all lead every
    /// round, as many as a round has ranks ([`Rank::COUNT`]): each in
    /// turn at the top. Each block of a leader is then a leader block, and
    /// commits two rounds on.
    #[must_use]
    pub fn led_by_all(mut self) -> Self {
        self.rota = Rota::of_all(self.vouchers.committee().members());
        self
    }

    /// The same member, which paces itself as `cadence` says.
    #[must_use]
    pub const fn paced(mut self, cadence: Cadence) -> Self {
        self.cadence = cadence;
        self
    }

    /// The same member, in a committee whose members' commands may
    /// wait as `quota` has it.
    #[must_use]
    pub const fn within(mut self, quota: Quota) -> Self {
        self.quota = quota;
        self
    }

    /// The same member, in a committee whose blocks have their floors
    /// `depth` under them.
    #[must_use]
    pub const fn reaching(mut self, depth: Depth) -> Self {
        self.depth = depth;
        self
    }

    /// The member.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// The epoch of the committee it sits in.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.vouchers.epoch()
    }

    /// The committee it sits in, and the domain the committee signs in.
    #[must_use]
    pub const fn vouchers(&self) -> &Vouchers {
        &self.vouchers
    }

    /// The member's signature on what `statement` makes of its committee's
    /// domain, if it votes there: its consent to a change, among others.
    #[must_use]
    pub fn sign(&self, statement: impl FnOnce(Domain) -> Vec<u8>) -> Option<Endorsement> {
        let signature = self.key()?.sign(&statement(self.vouchers.domain()));
        Some(Endorsement::new(self.node, signature))
    }

    /// The same member, which makes every block it may, with commands to
    /// commit or without: it never rests.
    #[must_use]
    pub const fn restless(mut self) -> Self {
        self.rest = Rest::Never;
        self
    }

    /// The same member, led as the epoch after the one `scores` counts
    /// is: by the members that helped that epoch's ledger on most, and
    /// not by as many as may be faulty, those that did least
    /// ([`Rota::of_the_best`]). Every member counts the epoch's sub-DAGs
    /// up to its last, and so all hold one order.
    #[must_use]
    pub fn led_after(mut self, scores: &Scores) -> Self {
        let members = self.vouchers.committee().members();
        let score = |member| scores.of(member);
        self.rota = self.rota.of_the_best(members, score, self.tolerance());
        self.led = scores.clone();
        self
    }

    const fn tolerance(&self) -> Tolerance {
        self.vouchers.committee().tolerance()
    }
}

/// What a member is told.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// It starts, or starts again.
    Start,
    /// A block came, from whomever.
    Received(Box<Block>),
    /// It has waited for the leaders of this round as long as its timer
    /// runs.
    Expired(Round),
    /// Its node has applied these ledgers: its next blocks say so.
    Applied(Attested),
    /// It is to go on making blocks, or to wait.
    Makes(Making),
    /// Clients gave it these commands, in this order: its next blocks with
    /// room carry them, as their lanes' turns come, or name those too long
    /// to travel with a block.
    Given(Vec<Laned>),
    /// These are the orders its committee changes itself or its shard by
    /// that no height holds yet: its blocks offer them, now and again,
    /// until it is told that they are others, or none.
    Posts(Vec<Post>),
    /// A parcel came, from this member.
    Delivered(NodeId, Parcel),
    /// Its node holds the state of this height for good, and starts
    /// again there at the earliest: a member that lets old blocks go
    /// (any but one of [`Config::keeping`]) starts again from the
    /// sub-DAG that committed the height ([`Step::base`]).
    Saved(Height),
}

impl Event {
    /// Its node gave it `command`.
    #[must_use]
    pub fn given(command: impl Into<Given>) -> Self {
        Self::Given(vec![Laned::new(Lane::Node, command)])
    }
}

/// Why a member took no notice of a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unfit {
    /// It is of another epoch's committee.
    #[error("a block of {0}, not of this committee's epoch")]
    OtherEpoch(Epoch),
    /// It is not its author's, or not its header's.
    #[error(transparent)]
    Unsound(#[from] Unsound),
    /// It breaks the rules of the blocks.
    #[error(transparent)]
    Refused(#[from] Refusal),
}

/// A wait for the leaders of a round, or a brief one before the block
/// after them.
///
/// A wait for leaders that runs out makes the next one longer: leaders
/// that are slow, not silent, are then waited for long enough, and
/// their slots commit again. A slot that commits makes the waits that
/// ran out before it count no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wait {
    round: Round,
    /// How many waits ran out for rounds after the last a slot of
    /// which committed.
    lapses: u32,
    patience: Patience,
}

/// How long a [`Wait`] lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Patience {
    /// As long as its node waits for leaders.
    Leaders,
    /// This long, whatever its node's wait for leaders: for the last of
    /// a round's leaders once a quorum's blocks and one leader's came,
    /// or for a command to go with a block that would carry none
    /// ([`Cadence`]).
    Brief(Duration),
}

impl Wait {
    /// The round whose leaders it is for, or after which the block is
    /// held back.
    #[must_use]
    pub const fn round(self) -> Round {
        self.round
    }

    /// How long it lasts, in kind.
    #[must_use]
    pub const fn patience(self) -> Patience {
        self.patience
    }

    /// Whether a timer is to be set for it, with `running` the wait a
    /// timer runs for: unless that is this wait, for the same round and
    /// in the same way. The timer runs on then: one set again each step
    /// that names the wait would never run out.
    #[must_use]
    pub fn starts(self, running: Option<Self>) -> bool {
        running
            .is_none_or(|running| (self.round, self.patience) != (running.round, running.patience))
    }

    /// How long it lasts: a brief wait as long as it says, and one for
    /// leaders `first`, twice as long for each wait that ran out for a
    /// round after the last a slot of which committed, and `most` at
    /// most.
    #[must_use]
    pub fn lasts(self, first: Duration, most: Duration) -> Duration {
        match self.patience {
            Patience::Brief(brief) => brief,
            Patience::Leaders => {
                let times = 1_u32.checked_shl(self.lapses).unwrap_or(u32::MAX);
                first.saturating_mul(times).min(most)
            }
        }
    }
}

/// What a member does about an event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Step {
    sealed: Sealed,
    late: Vec<Given>,
    made: Vec<Block>,
    taken: Vec<BlockId>,
    wanted: BTreeSet<Cited>,
    unshown: BTreeSet<(NodeId, Round)>,
    lacking: BTreeSet<(NodeId, Carried)>,
    decided: Vec<(Slot, Decision)>,
    committed: Vec<Subdag>,
    certified: Words,
    base: Option<Base>,
    timer: Option<Wait>,
    unfit: Option<Unfit>,
}

impl Step {
    /// The sections of the batches of the blocks it made that it sealed only
    /// now, in order: to send to every member before those blocks. They
    /// promise nothing, so none need be kept.
    #[must_use]
    pub fn laden(&self) -> &[Section] {
        self.sealed.laden()
    }

    /// The sections it sealed for blocks yet to be made, in order: to send to
    /// every member after the blocks it made. Before them, as many as a block
    /// carries would hold up what the others wait for.
    #[must_use]
    pub fn sealed(&self) -> &[Section] {
        self.sealed.next()
    }

    /// The commands it was given that waited for so long that they are of no
    /// use any more ([`Laned::until`]): none of its blocks carries them.
    #[must_use]
    pub fn late(&self) -> &[Given] {
        &self.late
    }

    /// The blocks it made, in order: to keep, so that a restart finds
    /// them, and only then to send to every member.
    #[must_use]
    pub fn made(&self) -> &[Block] {
        &self.made
    }

    /// The blocks it took in, of those it was sent, in order: to keep
    /// with the blocks it made, which come after them.
    #[must_use]
    pub fn taken(&self) -> &[BlockId] {
        &self.taken
    }

    /// The blocks it lacks that a block it was sent refers to: to ask
    /// for.
    #[must_use]
    pub const fn wanted(&self) -> &BTreeSet<Cited> {
        &self.wanted
    }

    /// The members whose blocks claim what this member does not see,
    /// each with the round whose blocks show it: to ask that member for
    /// the blocks of that round it holds. Nothing this member holds
    /// names them, and a member at rest sends no block that would.
    #[must_use]
    pub const fn unshown(&self) -> &BTreeSet<(NodeId, Round)> {
        &self.unshown
    }

    /// The parcels it lacks that blocks it was sent name, each with the
    /// author of such a block: to ask that member for, or any other
    /// that took the block in.
    #[must_use]
    pub const fn lacking(&self) -> &BTreeSet<(NodeId, Carried)> {
        &self.lacking
    }

    /// The slots its blocks newly decide, in order.
    #[must_use]
    pub fn decided(&self) -> &[(Slot, Decision)] {
        &self.decided
    }

    /// The sub-DAGs those decisions commit, in order: the blocks whose
    /// commands run, in the order they run.
    #[must_use]
    pub fn committed(&self) -> &[Subdag] {
        &self.committed
    }

    /// The highest ledgers that more than `f` members' blocks newly say
    /// they applied, and that a quorum's do, with their headers: the
    /// shard's state at that height, for whoever reads it.
    #[must_use]
    pub const fn certified(&self) -> &Words {
        &self.certified
    }

    /// Where the member starts again from now on, when this step moved
    /// that: to keep, with the blocks it holds that it starts again
    /// with ([`Core::held`]), in place of all kept before.
    #[must_use]
    pub const fn base(&self) -> Option<&Base> {
        self.base.as_ref()
    }

    /// The wait for a round's leaders it starts: to tell it
    /// [`Event::Expired`] of the round, once it has waited as long as
    /// the wait lasts.
    #[must_use]
    pub const fn timer(&self) -> Option<Wait> {
        self.timer
    }

    /// Why it took no notice of a block it was sent: the last such.
    #[must_use]
    pub const fn unfit(&self) -> Option<Unfit> {
        self.unfit
    }
}

/// What a member knows of a block it takes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Known {
    /// What it says of itself: that is to be checked.
    Told,
    /// That it is sound: the member checked it before it kept it.
    Kept,
}

/// Whether a member need wait no more for a round's leaders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Led {
    Yes,
    /// Not until it has waited this long more.
    After(Duration),
    No,
}

/// Whether a member has made a block since it started or last rested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    Rested,
    Awake,
}

/// One member's part in the consensus.
#[derive(Debug)]
pub struct Core {
    config: Config,
    dag: Dag,
    /// Every block taken in.
    blocks: Blocks,
    /// The blocks that wait for others: what they refer to, or a quorum's
    /// blocks of the round before them.
    waiting: Waiting,
    /// Of those, the ones that claim what it does not see: each with
    /// its author and the round whose blocks would show the claim.
    claims: BTreeMap<BlockId, (NodeId, Round)>,
    /// Of the blocks an author made in one round, the one taken in first.
    first: Firsts,
    /// Its own last block.
    own: BlockId,
    /// The round of its last block that a commit took in.
    taken: Round,
    /// The rounds up to this one have waited for their leaders long
    /// enough.
    expired: Round,
    /// The rounds whose leaders it waited for in vain, after the last
    /// round a slot of which committed.
    lapsed: BTreeSet<Round>,
    /// The rounds it waits briefly after, before its next block.
    brief: BTreeSet<Round>,
    /// The rounds up to this one it has waited briefly after.
    hurried: Round,
    /// How long it waits for a round's last leaders.
    spread: Spread,
    /// When it last held a command that did not commit.
    busy: Busy,
    /// The first round with a slot it has not given the decision of,
    /// and how many of that round's slots it has given.
    open: (Round, usize),
    /// The blocks the decisions it gave commit.
    ledger: Ledger,
    /// Where it starts again: the ledger as of the last height its node
    /// saved, if it lets old blocks go and its node saved one.
    base: Option<Base>,
    /// The sub-DAGs committed since its node last said it saved a state.
    owed: VecDeque<Subdag>,
    /// Who says it has applied which ledger.
    witnesses: Witnesses,
    /// What keeps it from resting.
    drain: Drain,
    /// Whether it has made a block since it last rested.
    wake: Wake,
    /// The commands it was given that none of its blocks carries yet.
    pending: Lanes,
    /// Its own blocks whose commands no leader block has taken in yet.
    laden: Laden,
    /// What its blocks offer until a height holds it.
    posts: Posts,
    /// The parcels it holds and waits for.
    freight: Freight,
    /// What its next blocks say it has applied.
    attested: Attested,
    /// Whether it makes blocks.
    making: Making,
    /// The latest time its node's clock told it.
    now: Time,
}

impl Core {
    /// A member that starts with the committee.
    #[must_use]
    pub fn new(config: Config) -> Self {
        let domain = config.vouchers.domain();
        let first: Vec<(BlockId, NodeId)> = config
            .vouchers
            .committee()
            .members()
            .map(|member| (BlockId::genesis(domain, config.epoch(), member), member))
            .collect();
        let turns = Turns::new(config.vouchers.committee().members(), domain);
        let ledger = Ledger::new(turns, config.tolerance()).of(config.epoch(), config.led.clone());
        let witnesses = Witnesses::new(config.tolerance());
        let members = config.vouchers.committee().members();
        let drain = Drain::new(members, config.tolerance());
        Self {
            own: BlockId::genesis(domain, config.epoch(), config.node),
            taken: Round::FIRST,
            dag: Dag::founded(first)
                .within(config.quota)
                .reaching(config.depth),
            config,
            blocks: Blocks::default(),
            waiting: Waiting::default(),
            claims: BTreeMap::new(),
            first: Firsts::default(),
            expired: Round::FIRST,
            lapsed: BTreeSet::new(),
            brief: BTreeSet::new(),
            hurried: Round::FIRST,
            spread: Spread::default(),
            busy: Busy::at(Time::ZERO, Round::FIRST),
            open: (Round::new(1), 0),
            ledger,
            base: None,
            owed: VecDeque::new(),
            witnesses,
            drain,
            wake: Wake::Rested,
            pending: Lanes::default(),
            laden: Laden::default(),
            posts: Posts::default(),
            freight: Freight::default(),
            attested: Attested::NONE,
            making: Making::default(),
            now: Time::ZERO,
        }
    }

    /// A member that starts again with the blocks it kept, its own among
    /// them, and the parcels they name: it makes no second block of a
    /// round it made one of. It has given the decisions of no slot yet.
    #[must_use]
    pub fn recover(
        config: Config,
        kept: impl IntoIterator<Item = Block>,
        parcels: impl IntoIterator<Item = Parcel>,
    ) -> Self {
        Self::new(config).restarted(kept, parcels)
    }

    /// A member that starts again where `base` has the ledger, with the
    /// blocks it kept for that ([`Core::held`]) and since, and the
    /// parcels they name: it makes no second block of a round it made
    /// one of. Others among `kept`, of rounds it keeps no blocks of,
    /// it passes over. It has given the decisions of no slot after the base's
    /// yet.
    #[must_use]
    pub fn resume(
        config: Config,
        base: Base,
        kept: impl IntoIterator<Item = Block>,
        parcels: impl IntoIterator<Item = Parcel>,
    ) -> Self {
        let mut core = Self::new(config);
        core.found(base);
        let keeps = core.kept();
        let kept: Vec<Block> = kept.into_iter().collect();
        let own = kept
            .iter()
            .map(Block::header)
            .filter(|header| header.author() == core.config.node)
            .map(BlockHeader::round)
            .max();
        let kept = kept.into_iter().filter(|block| {
            let header = block.header();
            let last = header.author() == core.config.node && Some(header.round()) == own;
            keeps(header.round()) || last
        });
        let kept: Vec<Block> = kept.collect();
        let named = kept.iter().map(|block| block.header().payload().apart());
        let named: BTreeSet<Carried> = named.flatten().collect();
        let parcels = parcels.into_iter();
        let parcels = parcels.filter(|parcel| named.contains(&parcel.named()));
        core.restarted(kept, parcels)
    }

    /// The same member with the blocks `kept` and the `parcels` they
    /// name taken in again.
    fn restarted(
        self,
        kept: impl IntoIterator<Item = Block>,
        parcels: impl IntoIterator<Item = Parcel>,
    ) -> Self {
        let mut core = self;
        for parcel in parcels {
            core.freight.keep(parcel);
        }
        let mut kept: Vec<Block> = kept.into_iter().collect();
        kept.sort_by_key(|block| block.header().round());
        let mut step = Step::default();
        for block in kept {
            core.retake(block, &mut step);
        }
        // A block it took in because of a leader block it had committed
        // waits until it finds that one committed again.
        core.settled(&mut step);
        let held = core.blocks.iter().map(|(id, _)| id);
        let done: Vec<BlockId> = held.filter(|id| core.ledger.holds(*id)).collect();
        core.drain.settled(&done);
        core
    }

    /// The members that lead its epoch's rounds in turn.
    pub fn leading(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.config.rota.members()
    }

    /// When its epoch began, as [`Ledger::since`] tells it.
    #[must_use]
    pub fn opened(&self) -> Option<Time> {
        self.ledger.since()
    }

    /// The votes `member` gave in its epoch so far ([`Ledger::votes`]).
    #[must_use]
    pub fn votes(&self, member: NodeId) -> u64 {
        self.ledger.votes(member)
    }

    /// Starts where `base` has the ledger: the slots up to its own are
    /// decided, and the blocks it names committed.
    fn found(&mut self, base: Base) {
        let slot = base.slot();
        let given = self
            .config
            .rota
            .ranks()
            .take_while(|rank| *rank <= slot.rank())
            .count();
        self.open = (slot.round(), given);
        self.dag.commit(slot.round());
        let turns = Turns::new(
            self.config.vouchers.committee().members(),
            self.config.vouchers.domain(),
        );
        let ledger = Ledger::new(turns, self.config.tolerance());
        let ledger = ledger.of(self.config.epoch(), self.config.led.clone());
        self.ledger = ledger.resumed(&base);
        self.base = Some(base);
    }

    /// Takes `block` in again, which it kept: as one that came, or its
    /// own last as it is, if that is of a round it keeps no blocks of.
    ///
    /// It keeps none but those it took in or made, and its journal knows a
    /// record that is not as it was written: none is checked again. A
    /// member checks some 5,000 signatures a second, and one that starts
    /// again has as many blocks as the committee made in minutes.
    fn retake(&mut self, block: Block, step: &mut Step) {
        let header = block.rules();
        let own = header.author() == self.config.node && !self.dag.keeps(header.round());
        if own {
            let id = block.header().id();
            self.dag.hold(id, header.clone());
            self.keep(id, block, &header);
        } else {
            let _unfit = self.receive(block, step, Known::Kept);
        }
    }

    /// Notes the last leader block the DAG commits, and takes in the
    /// blocks that waited for that, until none does.
    ///
    /// It decides each slot once, and not from the first again for each
    /// block that waits: a member that starts again has as many of both as
    /// its node saved no state of.
    fn settled(&mut self, step: &mut Step) {
        let (mut from, _) = self.open;
        loop {
            let decided = Decider::new(&self.dag, &self.config.rota, self.config.tolerance())
                .from(from)
                .decided(self.round());
            let commits = decided
                .iter()
                .filter(|(_, decision)| matches!(decision, Decision::Commit(_)));
            let Some(led) = commits.map(|(slot, _)| slot.round()).max() else {
                return;
            };
            self.dag.commit(led);
            let taken = self.pass();
            if taken.is_empty() {
                return;
            }
            self.sweep(taken, step);
            from = led;
        }
    }

    /// The member.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.config.node
    }

    /// The members of its committee, in order.
    pub fn members(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.config.vouchers.committee().members()
    }

    /// Whether the others are [`BEHIND`] rounds or more past its last
    /// block: the DAG holds a quorum's blocks of a round that far on.
    fn behind(&self) -> bool {
        let abreast = self.dag.quorate(self.config.tolerance());
        let own = self.round().get().saturating_add(BEHIND);
        abreast.is_some_and(|round| round.get() >= own)
    }

    /// Whether it takes in blocks of long ago: those that wait show that as
    /// many members as include one honest one are [`BEHIND`] rounds or more
    /// past those its DAG takes in ([`Dag::reach`]).
    ///
    /// The DAG reaches the rounds between one after another, and a block of
    /// each would come too late for any leader: it costs a signature and a
    /// write each, and holds up what it takes in.
    pub(super) fn catches_up(&self) -> bool {
        self.is_passed(BEHIND)
    }

    /// Whether it is so far behind that the blocks it is sent of now are of
    /// no use to it yet: as [`Core::catches_up`], 32 rounds (`LAGGING`) or
    /// more.
    pub(super) fn lags(&self) -> bool {
        self.is_passed(LAGGING)
    }

    /// Whether the blocks that wait show that as many members as include one
    /// honest one are `rounds` or more past those its DAG takes in.
    fn is_passed(&self, rounds: u64) -> bool {
        let far = Round::new(self.reach().get().saturating_add(rounds));
        let honest = self.config.tolerance().one_honest();
        self.waiting.authors_from(far).take(honest).count() == honest
    }

    /// The last round its DAG takes blocks in of ([`Dag::reach`]).
    pub(super) fn reach(&self) -> Round {
        self.dag.reach()
    }

    /// Whether it keeps up with the rounds the others make, when each
    /// of `said` is a member and the round to which it said it holds
    /// its own blocks. It is behind while its last block is 32 rounds
    /// (`LAGGING`) or more past the last of its blocks a commit took in,
    /// and while as many members as include one honest one are that far
    /// past the rounds its DAG takes in ([`Dag::reach`]), by the blocks
    /// of theirs that wait or by what they said.
    ///
    /// A member far behind is shown the earliest of the blocks it lacks
    /// and not the new ones, and what the others say comes after them:
    /// it may take itself to be abreast while what it hears is old. The
    /// commands its blocks carry then would commit late or never: only
    /// once the others take its blocks in is it abreast.
    #[must_use]
    pub fn standing(&self, said: impl IntoIterator<Item = (NodeId, Round)>) -> Standing {
        let far = Round::new(self.dag.reach().get().saturating_add(LAGGING));
        let mut ahead: BTreeSet<NodeId> = self.waiting.authors_from(far).collect();
        ahead.extend(
            said.into_iter()
                .filter(|(_, round)| round.ge(&far))
                .map(|(member, _)| member),
        );
        let untaken = self.round().get() > self.taken.get().saturating_add(LAGGING);
        // A faulty member may send a block of any round, or say it holds
        // one: it takes as many as one honest member does to say the
        // others are that far.
        if untaken || ahead.len() >= self.config.tolerance().one_honest() {
            Standing::Behind
        } else {
            Standing::Abreast
        }
    }

    /// The round of its last block.
    #[must_use]
    pub fn round(&self) -> Round {
        self.dag.get(self.own).map_or(Round::FIRST, Header::round)
    }

    /// Whether this member took the block `id` in, or keeps it until
    /// it can: either way it checked the block already.
    #[must_use]
    pub fn knows(&self, id: BlockId) -> bool {
        self.blocks.contains(id) || self.waiting.contains(id)
    }

    /// The block `id` as it came, if this member took it in and holds it
    /// whole yet ([`Core::bare`]).
    #[must_use]
    pub fn block(&self, id: BlockId) -> Option<&Block> {
        self.blocks.whole(id)
    }

    /// What the consensus reads of the block `id`, if this member took
    /// it in.
    #[must_use]
    pub fn vertex(&self, id: BlockId) -> Option<&Vertex> {
        self.blocks.vertex(id)
    }

    /// Lets go of the commands and the signatures of the blocks that no
    /// leader block to come takes in: those two floors under the last
    /// one committed, all but its own last. Its node calls this once it
    /// ran the commands of the sub-DAGs committed, and only if it has the
    /// blocks elsewhere, as its journal does: the others may ask for
    /// them yet.
    pub fn bare(&mut self) {
        if self.config.keep == Keep::Needed {
            let bared = self.blocks.bare(self.dag.first_kept(), self.own);
            self.witnesses.forget(&bared);
        }
    }

    /// The parcel `named`, if this member holds it: one that a block it
    /// took in names, or one of its own.
    #[must_use]
    pub fn parcel(&self, named: Carried) -> Option<&Parcel> {
        self.freight.get(named)
    }

    /// The commands that the blocks of `subdag` carry, in the order they
    /// run: a block's own, or the parcel it names, as one command. Those
    /// of the blocks and parcels this member holds, which are all of them
    /// for a sub-DAG it committed: one that lets old blocks go (any but
    /// one of [`Config::keeping`]) holds them until the event after the
    /// one that committed the sub-DAG, or [`Core::bare`].
    pub fn commands(&self, subdag: &Subdag) -> impl Iterator<Item = Docket> {
        let blocks = subdag.blocks().iter().filter_map(|id| self.block(*id));
        blocks.flat_map(|block| {
            let apart = block.header().payload().apart();
            let parcel = apart.and_then(|named| self.parcel(named));
            let own = block.batch().commands();
            let own = own.map(|command| command.docket().clone());
            own.chain(parcel.map(|parcel| Docket::new(parcel.bytes())))
        })
    }

    /// The leader blocks it holds of the slots not decided yet, up to the
    /// first slot whose leader made none that is here, or two.
    #[must_use]
    pub fn leaders(&self) -> Vec<(Slot, BlockId)> {
        let (open, given) = self.open;
        let rounds = std::iter::successors(Some(open.max(Round::new(1))), |round| round.next());
        let ranks = |round| {
            let ranks = self.config.rota.ranks();
            ranks.map(move |rank| Slot::new(round, rank))
        };
        let leaders = rounds.flat_map(ranks).skip(given).map_while(|slot| {
            let made = self.dag.candidates(slot, &self.config.rota, Scope::All);
            let [leader] = made.into_iter().collect::<Vec<_>>()[..] else {
                return None;
            };
            Some((slot, leader))
        });
        leaders.collect()
    }

    /// The sub-DAGs it is likely to commit next, in order, before any slot of
    /// theirs is decided: those of `leaders`, what [`Core::leaders`] gives.
    /// It holds all that their blocks carry.
    ///
    /// While the members hear each other in time, every leader block
    /// commits, and they are the ones it commits.
    #[must_use]
    pub fn foreseen(&self, leaders: &[(Slot, BlockId)]) -> Vec<Subdag> {
        let leaders = leaders.iter().copied();
        let mut ahead = self.ledger.foresee(&self.dag, &self.blocks, leaders);
        // It took none in without the parcel the block names.
        let whole = |subdag: &&Subdag| subdag.blocks().iter().all(|id| self.block(*id).is_some());
        let held = ahead.iter().take_while(whole).count();
        ahead.truncate(held);
        ahead
    }

    /// The members that made the blocks of `subdag`, of those blocks
    /// this member holds: all of them, as for [`Core::commands`].
    #[must_use]
    pub fn authors(&self, subdag: &Subdag) -> BTreeSet<NodeId> {
        let blocks = subdag.blocks().iter().filter_map(|id| self.vertex(*id));
        blocks.map(|block| block.header().author()).collect()
    }

    /// The blocks `author` made in `round` that this member took in:
    /// more than one if the author made two of a round.
    pub fn made(&self, author: NodeId, round: Round) -> impl Iterator<Item = (BlockId, &Vertex)> {
        self.of(round)
            .filter(move |(_, block)| block.header().author().eq(&author))
    }

    /// The blocks of `round` that this member took in, whoever made
    /// them.
    pub fn of(&self, round: Round) -> impl Iterator<Item = (BlockId, &Vertex)> {
        self.blocks.of(round)
    }

    /// The other members it was sent no block of in `round`.
    pub fn absent(&self, round: Round) -> impl Iterator<Item = NodeId> {
        let members = self.config.vouchers.committee().members();
        let waits = self.waiting.authors_of(round);
        members.into_iter().filter(move |member| {
            let came = self.first.holds(round, *member) || waits.contains(member);
            member.ne(&self.config.node) && !came
        })
    }

    /// How far it holds each author's blocks: the round of the last it
    /// took in, of each author it took a block of. A block refers to
    /// its author's one before, so it holds the author's up to there.
    #[must_use]
    pub fn holds(&self) -> BTreeMap<NodeId, Round> {
        self.first.last().clone()
    }

    /// The first round it keeps blocks of: it takes none of an earlier one
    /// in.
    #[must_use]
    pub const fn first_kept(&self) -> Round {
        self.dag.first_kept()
    }

    /// The members that seem to have stopped: those whose last block it took
    /// in is 8 rounds (`SILENT`) or more before the last of all.
    #[must_use]
    pub fn silent(&self) -> BTreeSet<NodeId> {
        self.first.behind(SILENT, self.members()).collect()
    }

    /// The blocks of the rounds after `round` it took in, the earliest
    /// first: of those an author made in one round, the one that came
    /// first.
    pub fn since(&self, round: Round) -> impl Iterator<Item = (BlockId, &Vertex)> {
        let after = round.next().into_iter();
        after
            .flat_map(|from| self.first.since(from))
            .filter_map(|name| Some((name, self.blocks.vertex(name)?)))
    }

    /// Learns that its node's clock reads `now`: it dates the blocks it
    /// makes by it. A clock that runs back changes nothing.
    pub fn tick(&mut self, now: Time) {
        self.now = self.now.max(now);
    }

    /// What the member does about `event`.
    pub fn handle(&mut self, event: Event) -> Step {
        self.handle_all([event])
    }

    /// What the member does about `events`, which it learned of at once:
    /// it takes all of them in, and only then commits what it can and
    /// makes its next blocks.
    ///
    /// So a member that catches up makes no block of a round it already
    /// holds the others' later ones of, and a block it makes refers to
    /// all that came with the one that let it.
    pub fn handle_all(&mut self, events: impl IntoIterator<Item = Event>) -> Step {
        // What the step before gave out, its node has read by now: the
        // commands of the sub-DAGs it committed, and the blocks of its
        // certificate.
        if self.config.keep == Keep::Needed {
            self.shed();
        }
        let mut step = Step::default();
        for event in events {
            self.learn(event, &mut step);
        }
        // What one block lacked may have come with a later one.
        let mut wanted = std::mem::take(&mut step.wanted);
        wanted.retain(|to| !self.knows(to.id()));
        step.wanted = wanted;
        // What it commits first it need not wait for: its next block
        // holds back only when nothing waits to commit.
        self.decide(&mut step);
        self.advance(&mut step);
        // What goes with a later block goes ahead of it.
        (step.sealed, step.late) = self.pending.seal();
        if !self.unladen() {
            self.busy = Busy::at(self.now, self.round());
        }
        step.unshown = self.claims.values().copied().collect();
        step.lacking = self.freight.lacking().collect();
        // A slot that this step commits makes the wait the first again.
        if let Some(wait) = &mut step.timer {
            wait.lapses = self.lapses();
        }
        step.certified = Words::new(self.word(Weight::OneHonest), self.word(Weight::Quorum));
        step
    }

    /// Learns of `event`, and adds what it took in and what it lacks to
    /// `step`.
    fn learn(&mut self, event: Event, step: &mut Step) {
        match event {
            // What it kept may refer to blocks it did not keep.
            Event::Start => {
                let lacked: Vec<Cited> = self
                    .waiting
                    .headers()
                    .flat_map(|header| self.lacked(header))
                    .collect();
                step.wanted.extend(lacked);
            }
            Event::Received(block) => step.unfit = self.take(*block, step).err().or(step.unfit),
            Event::Expired(round) => {
                // A brief wait that ran out is no lapse of the leaders.
                if self.brief.remove(&round) {
                    self.hurried = self.hurried.max(round);
                } else if self.expired.lt(&round) {
                    self.expired = round;
                    let _new = self.lapsed.insert(round);
                }
            }
            Event::Applied(attested) => self.attested = attested,
            Event::Makes(making) => self.making = making,
            Event::Given(commands) => {
                for command in commands {
                    self.pending.give(command);
                }
            }
            Event::Posts(posts) => self.posts.renew(posts, self.round()),
            // The blocks that waited for it are offered with the rest.
            Event::Delivered(from, parcel) => {
                if self.freight.came(from, parcel) {
                    let taken = self.pass();
                    self.sweep(taken, step);
                }
            }
            Event::Saved(height) => step.base = self.rebase(height).or_else(|| step.base.take()),
        }
    }

    /// The word of as many members as `weight` asks for, if their blocks
    /// give it newly.
    fn word(&mut self, weight: Weight) -> Option<Certificate> {
        let (applied, blocks) = self.witnesses.ripe(weight)?;
        let blocks = blocks.iter().filter_map(|id| self.blocks.whole(*id));
        Some(Certificate::of(applied, blocks))
    }

    /// Takes `block`, which another member sent or this one made, in
    /// ([`Core::receive`]).
    fn take(&mut self, block: Block, step: &mut Step) -> Result<(), Unfit> {
        self.receive(block, step, Known::Told)
    }

    /// Takes `block`, `known` as it is, in, or keeps it until it holds what
    /// the block waits for, and then the blocks that waited for it.
    fn receive(&mut self, block: Block, step: &mut Step, known: Known) -> Result<(), Unfit> {
        let epoch = block.header().epoch();
        if epoch != self.config.epoch() {
            return Err(Unfit::OtherEpoch(epoch));
        }
        // A block it holds is nothing new, however often it comes.
        let id = block.header().id();
        if self.blocks.contains(id) {
            return Ok(());
        }
        // One that waits was found sound when it first came: it is not
        // checked again, only asked what it still waits for.
        if !self.waiting.contains(id) {
            let (sound, header) = match known {
                Known::Kept => (id, block.rules()),
                Known::Told => block.verify(
                    self.config.vouchers.committee(),
                    self.config.vouchers.domain(),
                )?,
            };
            self.waiting.insert(sound, block, header);
        }
        let fit = self.settle(id, step);
        if fit.is_err() {
            let _unfit = self.waiting.remove(id);
            let _claim = self.claims.remove(&id);
        }
        fit
    }

    /// Takes the block `new` in if the DAG does, and then every block
    /// that waited for it; else names what `new` still lacks.
    ///
    /// A block that the DAG does not take changes nothing for those
    /// that wait, so they are offered again only once one is taken.
    fn settle(&mut self, new: BlockId, step: &mut Step) -> Result<(), Unfit> {
        let taken = self.offer(new, step)?;
        self.sweep(taken, step);
        Ok(())
    }

    /// Notes the blocks `taken`, which the DAG took in, and then offers
    /// it those that wait, until it takes no more: all it took go to
    /// `step`.
    fn sweep(&mut self, mut taken: Vec<BlockId>, step: &mut Step) {
        while !taken.is_empty() {
            // What the DAG took waits no longer, so each pass has fewer
            // blocks to try.
            let kept: Vec<_> = taken
                .into_iter()
                .filter_map(|id| Some((id, self.waiting.remove(id)?)))
                .collect();
            for (id, (block, header)) in kept {
                let _shown = self.claims.remove(&id);
                self.keep(id, block, &header);
                step.taken.push(id);
            }
            taken = self.pass();
        }
    }

    /// Offers the DAG the block `new`, which waits: itself if the DAG
    /// took it in, and else what it lacks goes to `step`.
    fn offer(&mut self, new: BlockId, step: &mut Step) -> Result<Vec<BlockId>, Unfit> {
        let Some((block, header)) = self.waiting.get(new) else {
            return Ok(Vec::new());
        };
        // It votes for no block whose commands it could not run: the
        // block waits for the parcel it names, and meanwhile for the
        // blocks it refers to.
        if let Some(named) = block.header().payload().apart()
            && self.freight.awaits(new, header.author(), named)
        {
            step.wanted.extend(self.lacked(header));
            return Ok(Vec::new());
        }
        let tolerance = self.config.tolerance();
        let fit = self
            .dag
            .insert(new, header.clone(), &self.config.rota, tolerance);
        match fit {
            Ok(()) => return Ok(vec![new]),
            // It asks for every block the new one refers to that has
            // not come, not for the first alone: the others may be what
            // a block that waits needs.
            Err(Refusal::Unknown(_)) => step.wanted.extend(self.lacked(header)),
            // It waits for the blocks that show what it claims, the
            // votes of the round after the slot's, which its author
            // held and this member may not yet.
            Err(Refusal::Unshown(slot)) => {
                let votes = slot.round().next();
                self.claims
                    .extend(votes.map(|round| (new, (header.author(), round))));
            }
            // It waits for a quorum's blocks of the round before it.
            Err(Refusal::Early { .. }) => {}
            // It is too old to be committed, whatever it is: it is let
            // go, and its author is none the worse for it.
            Err(Refusal::Gone) => {
                let _old = self.waiting.remove(new);
            }
            Err(refusal) => return Err(refusal.into()),
        }
        Ok(Vec::new())
    }

    /// Offers the DAG each block that waits, once: those it took in. A
    /// block that waited was sound when it came, and waits on.
    fn pass(&mut self) -> Vec<BlockId> {
        let tolerance = self.config.tolerance();
        let mut taken = Vec::new();
        // The DAG takes no block of a round beyond its reach, so those
        // are not tried.
        let ready = self
            .waiting
            .within(self.dag.reach())
            .filter(|(id, _)| !self.freight.waits(*id));
        for (id, header) in ready {
            let fit = self
                .dag
                .insert(id, header.clone(), &self.config.rota, tolerance);
            match fit {
                Ok(()) => taken.push(id),
                Err(Refusal::Unshown(slot)) => {
                    let votes = slot.round().next();
                    self.claims
                        .extend(votes.map(|round| (id, (header.author(), round))));
                }
                Err(_) => {}
            }
        }
        taken
    }

    /// The blocks `header` refers to that the DAG needs and that have
    /// not come.
    fn lacked<'a>(&'a self, header: &'a Header) -> impl Iterator<Item = Cited> + 'a {
        header
            .cited()
            .filter(|to| self.dag.needs(header, *to))
            .filter(|to| self.dag.get(to.id()).is_none() && !self.waiting.contains(to.id()))
    }

    /// Notes the block `id`, which the DAG took in.
    fn keep(&mut self, id: BlockId, block: Block, header: &Header) {
        if !self.first.holds(header.round(), header.author()) {
            self.spread.came(header.round(), self.now);
        }
        self.first.note(header.round(), header.author(), id);
        // Its own block, which it kept or which a member sent it back:
        // it makes no other of that round.
        if header.author() == self.config.node && header.round() > self.round() {
            self.own = id;
        }
        self.witnesses.note(id, block.header());
        self.drain.note(id, block.header());
        // One committed before the state it started again from comes
        // after: its commands wait for no leader block.
        if self.ledger.holds(id) {
            self.drain.settled(&[id]);
        } else if header.author() == self.config.node
            && block.header().payload() != Payload::Empty
            // Of a round it keeps no blocks of, it knows not whether the
            // block is committed.
            && self.dag.keeps(header.round())
            && !self.posts.offered(header.round())
        {
            self.laden.note(header.round(), id);
        }
        self.blocks.insert(id, block);
    }

    /// Whether it need wait no more for the leaders of `round`: it holds
    /// a block of each, or has waited long enough, or holds one's and
    /// waits only briefly; or how briefly it waits yet.
    fn led(&self, round: Round) -> Led {
        let rota = &self.config.rota;
        let leaders = rota
            .ranks()
            .filter_map(|rank| rota.leader(Slot::new(round, rank)));
        let (held, lacked): (Vec<NodeId>, Vec<NodeId>) =
            leaders.partition(|leader| self.first.holds(round, *leader));

        if round == Round::FIRST
            || self.expired >= round
            || self.hurried >= round
            || lacked.is_empty()
        {
            return Led::Yes;
        }
        match self.config.cadence.grace {
            // A leader with no block of the rounds just before is not
            // waited for briefly: it is down, or too far behind.
            Some(_)
                if !held.is_empty()
                    && !lacked.iter().any(|leader| self.made_before(round, *leader)) =>
            {
                Led::Yes
            }
            Some(grace) if !held.is_empty() => Led::After(grace),
            _ => Led::No,
        }
    }

    /// Whether no leader block commits for too long: the last it committed
    /// is of [`STUCK`] rounds before `round` or more. The slots since wait
    /// to be decided, or each was skipped, which commits nothing either.
    const fn stuck(&self, round: Round) -> bool {
        self.dag.committed().get().saturating_add(STUCK) <= round.get()
    }

    /// Whether, stuck, it may go on past `round`: once its timer ran out,
    /// whoever's blocks came before, or a quorum went on already.
    ///
    /// Then the members keep step. Each makes its block of a round about
    /// when the others do, and none its next before the blocks of all that
    /// follow the rules came, however late the slowest of them are: all of
    /// them vote for a leader's block, all claim that they did, and every
    /// leader's block reaches the votes of all. So the slots of three
    /// leaders on end that follow the rules commit, and settle every slot
    /// before them.
    ///
    /// Otherwise a member goes on once it holds a quorum's blocks and the
    /// leaders'. Faulty members' may be among a quorum's, and those of
    /// honest ones that are far away not: with them the votes for a slot
    /// may stay short of deciding it, round after round, for ever.
    fn in_step(&self, round: Round) -> Led {
        let quorate = self.dag.quorate(self.config.tolerance());
        if round == Round::FIRST || self.expired >= round || quorate > Some(round) {
            Led::Yes
        } else {
            Led::No
        }
    }

    /// Whether it holds a block of `leader` of one of the two rounds
    /// before `round`.
    fn made_before(&self, round: Round, leader: NodeId) -> bool {
        let before = round.before();
        let earlier = before.and_then(Round::before);
        [before, earlier]
            .into_iter()
            .flatten()
            .any(|of| self.first.holds(of, leader))
    }

    /// Whether a command its node gave it waits for its next block.
    #[must_use]
    pub fn loaded(&self) -> bool {
        self.pending.holds(Lane::Node)
    }

    /// Whether it holds no command, and no block it holds waits to
    /// commit any.
    fn unladen(&self) -> bool {
        self.pending.is_empty() && self.drain.unladen()
    }

    /// What its last block says it has applied: nothing, its first.
    fn said(&self) -> Attested {
        self.blocks
            .vertex(self.own)
            .map_or(Attested::NONE, |own| own.header().attested())
    }

    /// How long it holds back the block after `round`, which would carry
    /// nothing, for a command to go with it: not if it was at rest, as
    /// its first block after carries none anyway, nor if the block says
    /// a ledger its last did not, which makes a certificate. It holds it
    /// back longer while its node applies what committed, for the next
    /// block to say so: those between would say nothing. Not once enough
    /// others said it: whoever waited for that may have more to run.
    fn held_back(&self, round: Round) -> Option<Duration> {
        let committed = self.ledger.height();
        let applies = self.said().latest().height() < committed && !self.drain.vouched(committed);
        let times = if applies { APPLIES } else { 1 };
        let hold = self.config.cadence.hold.saturating_mul(times);
        let empty = self.wake == Wake::Awake && self.unladen() && self.said() == self.attested;
        (!hold.is_zero() && self.hurried < round && empty).then_some(hold)
    }

    /// Waits briefly after `round`, for `brief`.
    fn wait_briefly(&mut self, round: Round, brief: Duration, step: &mut Step) {
        let _new = self.brief.insert(round);
        step.timer = Some(Wait {
            round,
            lapses: self.lapses(),
            patience: Patience::Brief(brief),
        });
    }

    /// How many waits ran out for rounds after the last a slot of which
    /// committed.
    fn lapses(&self) -> u32 {
        u32::try_from(self.lapsed.len()).unwrap_or(u32::MAX)
    }

    /// Whether it rests: it wants nothing more of the DAG, and its own
    /// last block says so (`idle` in `specs/dag/dag.qnt`). It holds no
    /// command that is not committed and has nothing to offer, it has
    /// applied all that is committed, its
    /// last block and a quorum's say they applied that ledger, and it
    /// holds no block of a later round than its last. And the committee
    /// of an epoch after the first has made a height. Without its own
    /// word a member could stop on that of a faulty one whose block
    /// others lack, and they would miss its word for theirs.
    fn idle(&self) -> bool {
        let said = self.said();
        let ledger = said.latest();
        self.config.rest == Rest::Idle
            && self
                .busy
                .over(self.config.cadence.linger, self.now, self.round())
            && !self.ledger.opens()
            && self.pending.is_empty()
            && self.posts.is_empty()
            && said == self.attested
            && ledger.height() == self.ledger.height()
            && self.drain.drained(ledger, self.round())
    }

    /// Makes its next blocks, as far as the blocks it holds let it, and
    /// while it does not rest: no more than [`SPURT`] in a step, and none
    /// while its [`Making`] halts or it catches up.
    fn advance(&mut self, step: &mut Step) {
        if self.making == Making::Halts || self.catches_up() {
            return;
        }
        let tolerance = self.config.tolerance();
        for _ in 0..SPURT {
            if self.idle() {
                self.wake = Wake::Rested;
                return;
            }
            let (first, dag) = (&self.first, &self.dag);
            let choose = |ids: &BTreeSet<BlockId>| {
                let taken = ids
                    .iter()
                    .find(|id| dag.cite(**id).is_some_and(|cited| first.is_first(cited)));
                taken.or_else(|| ids.first()).copied()
            };
            let proposer = Proposer::new(&self.dag, &self.config.rota, tolerance);
            // Far enough behind the others, it starts again abreast of
            // them: the blocks of the rounds between would reach no
            // leader in time, and under the floor it could make none.
            let next = if self.behind() {
                proposer.abreast(self.own, choose)
            } else {
                proposer.after(self.own, choose)
            };
            let Some(rules) = next else { return };
            let Some(before) = rules.round().before() else {
                return;
            };
            let led = if self.stuck(before) {
                self.in_step(before)
            } else {
                self.led(before)
            };
            match led {
                Led::Yes => {}
                Led::After(least) => {
                    let grace = self.spread.wait(before, self.now, least);
                    self.wait_briefly(before, grace, step);
                    return;
                }
                Led::No => {
                    step.timer = Some(Wait {
                        round: before,
                        lapses: self.lapses(),
                        patience: Patience::Leaders,
                    });
                    return;
                }
            }
            if let Some(hold) = self.held_back(before) {
                self.wait_briefly(before, hold, step);
                return;
            }
            self.brief = self.brief.split_off(&rules.round());
            let Some(block) = self.sign(&rules) else {
                return;
            };
            let read = block.rules();
            let id = block.header().id();
            if self
                .dag
                .insert(id, read.clone(), &self.config.rota, tolerance)
                .is_err()
            {
                // Its own rules refuse no block they made: were they to,
                // the member makes none.
                return;
            }
            self.keep(id, block.clone(), &read);
            step.made.push(block);
            if self.making == Making::Once {
                self.making = Making::Halts;
                return;
            }
            if self.own != id {
                // The block it made is its last, or it makes no more.
                return;
            }
            // The blocks of a committee of one are a quorum's each: it
            // would make them without end. Once those it made commit
            // all it holds, it waits for its node to apply that.
            if tolerance.quorum() == 1 && self.spent(step) {
                return;
            }
        }
    }

    /// Decides, and tells whether the blocks it holds leave nothing to
    /// commit: no command waits, none it holds is not committed, and
    /// its committee has made the first height of its epoch.
    fn spent(&mut self, step: &mut Step) -> bool {
        self.decide(step);
        self.unladen() && !self.ledger.opens()
    }

    /// The block of `rules`, dated and signed, with the commands that
    /// wait, as many as a block carries.
    ///
    /// It carries none while too many of its member's wait for a leader
    /// block that commits to reach them: the others would not take it
    /// in.
    fn sign(&mut self, rules: &Header) -> Option<Block> {
        let _votes = self.config.key()?;
        // No earlier than its last: a member's blocks are dated in order.
        let last = self
            .blocks
            .vertex(self.own)
            .map_or(Time::ZERO, |own| own.header().proposed_at());
        let refs: BTreeSet<Cited> = rules.cited().collect();
        // Its first block after a rest carries none. A height's time is
        // that of the blocks its leader refers to, of the round before:
        // those of members at rest are as old as the rest is long, and
        // would date the commands so.
        let (batch, payload) = match std::mem::replace(&mut self.wake, Wake::Awake) {
            Wake::Awake => self.lade(rules),
            Wake::Rested => (Batch::EMPTY, Payload::Empty),
        };
        let header = BlockHeader::new(
            Origin::new(
                self.config.node,
                self.config.epoch(),
                rules.round(),
                self.now.max(last),
            ),
            &refs,
            Claims::new(rules.claims()),
            payload,
            self.attested,
        );
        let (key, domain) = (self.config.key()?, self.config.vouchers.domain());
        Some(Block::sign(key, domain, header, refs).carrying(batch))
    }

    /// The commands that go with the block of `rules`, and what its header
    /// says of them: what it is to offer again, or else those that wait. It
    /// holds the parcel the block names, if any, from then on.
    fn lade(&mut self, rules: &Header) -> (Batch, Payload) {
        let room = self.dag.room(rules);
        let offers = self.posts.lade(rules.round(), self.dag.depth(), room);
        if let Some(Load::Along(batch)) = &offers {
            self.pending.send(batch);
        }
        let load = offers.unwrap_or_else(|| {
            let room = if self.posts.is_empty() {
                room
            } else {
                self.dag.spare_room(rules)
            };
            self.pending.lade(room, self.now)
        });
        match load {
            Load::Along(batch) => {
                let payload = batch.payload();
                (batch, payload)
            }
            Load::Apart(parcel) => {
                let payload = parcel.payload();
                self.freight.keep(parcel);
                (Batch::EMPTY, payload)
            }
        }
    }

    /// Gives out the decisions of the slots it has not given yet, and
    /// then takes in the blocks that waited for one of their author's
    /// that it needs no more, past the leader blocks it committed: what
    /// those decide it gives out with the next event.
    fn decide(&mut self, step: &mut Step) {
        let (open, given) = self.open;
        // The slots of the rounds before are decided for good, and no
        // decision of a later slot looks back at them.
        // As far as the blocks it holds go: one that makes none, a node
        // the committee does not hold, decides what the others do.
        let top = self.first.top().unwrap_or(Round::FIRST);
        let decided = Decider::new(&self.dag, &self.config.rota, self.config.tolerance())
            .from(open)
            .decided(top.max(self.round()));
        let fresh = decided.get(given..).unwrap_or_default();
        // The waits that ran out before a slot that commits count no
        // more: the leaders are heard again.
        let led = fresh
            .iter()
            .filter(|(_, decision)| matches!(decision, Decision::Commit(_)))
            .map(|(slot, _)| slot.round())
            .max();
        if let Some(after) = led.and_then(Round::next) {
            self.lapsed = self.lapsed.split_off(&after);
        }
        step.decided.extend(fresh);
        let committed = self.ledger.commit(&self.dag, &self.blocks, fresh);
        for subdag in &committed {
            self.drain.settled(subdag.blocks());
            let own = subdag
                .blocks()
                .iter()
                .filter_map(|id| self.dag.get(*id))
                .filter(|header| header.author() == self.config.node)
                .map(Header::round);
            for round in own {
                self.taken = self.taken.max(round);
                self.laden.settled(round);
            }
        }
        self.owed.extend(committed.iter().cloned());
        step.committed.extend(committed);
        // It decides next from the round of the last slot decided, whose
        // other slots may be open yet.
        if let Some((last, _)) = decided.last() {
            let of_round = decided
                .iter()
                .filter(|(slot, _)| slot.round() == last.round())
                .count();
            self.open = (last.round(), of_round);
        }
        if let Some(led) = led {
            self.dag.commit(led);
            self.reload(led);
            let taken = self.pass();
            self.sweep(taken, step);
        }
    }

    /// Gives up on the blocks that no leader block will take in, now
    /// that one of round `led` is committed: the commands of its own go
    /// with its next blocks, before those it was given since. What it
    /// offered it offers again as it is.
    fn reload(&mut self, led: Round) {
        let depth = self.dag.depth();
        self.drain.sunk(depth, led);
        let sunk = self.laden.sunk(depth, led);
        let sunk = sunk.filter_map(|id| self.blocks.whole(id));
        for block in sunk {
            let named = block.header().payload().apart();
            let parcel = named.and_then(|named| self.freight.get(named));
            self.pending
                .restore(block.batch().commands(), parcel.cloned());
        }
    }

    /// Starts again at `base`, the ledger as of a state its node took
    /// from the others, with the blocks it holds of the rounds kept
    /// from there and its own last: what it was given and made no block
    /// of is lost, as when it loses power.
    pub fn leap(&mut self, base: Base) {
        self.base = Some(base.clone());
        let blocks: Vec<Block> = self.held().cloned().collect();
        let named = blocks
            .iter()
            .filter_map(|block| block.header().payload().apart());
        let parcels: Vec<Parcel> = named
            .filter_map(|named| self.parcel(named).cloned())
            .collect();
        *self = Self::resume(self.config.clone(), base, blocks, parcels);
    }

    /// Whether one that holds no block after `round` lacks blocks this
    /// member let go: no blocks bring that one up from here.
    #[must_use]
    pub fn left(&self, round: Round) -> bool {
        let next = round.next().unwrap_or(round);
        self.config.keep == Keep::Needed && !self.kept()(next)
    }

    /// The ledger as it was once `height` was committed, if it was
    /// committed since the node last said it saved a state
    /// ([`Event::Saved`]): where a member that holds the state of that
    /// height starts again, the same for every member.
    #[must_use]
    pub fn base(&self, height: Height) -> Option<Base> {
        let mut since = self
            .owed
            .iter()
            .skip_while(|subdag| subdag.height() != Some(height));
        let of = since.next()?;
        self.ledger.base(&self.dag, of, since)
    }

    /// Starts again, from now on, from the sub-DAG that committed
    /// `height`, if it has committed that height since it last moved
    /// where it starts: the ledger as of it, which it gives if it lets
    /// old blocks go.
    fn rebase(&mut self, height: Height) -> Option<Base> {
        let base = self.base(height)?;
        let after = self
            .owed
            .iter()
            .position(|subdag| subdag.height() == Some(height))?;
        self.owed.drain(..=after).for_each(drop);
        if self.config.keep == Keep::All {
            return None;
        }
        self.base = Some(base.clone());
        Some(base)
    }

    /// The blocks it starts again with, in the order to take them in:
    /// those of the rounds it keeps blocks of from where it starts
    /// again, with its own last, each round's after those of the rounds
    /// before, and of an author's of a round the one it took in first
    /// before the others. Those it holds whole: all of them, where it
    /// starts again no earlier than it committed.
    pub fn held(&self) -> impl Iterator<Item = &Block> {
        let kept = self.kept();
        let mut held: Vec<(Round, usize, &Block)> = self
            .blocks
            .wholes()
            .filter_map(|(id, block)| {
                let header = block.header();
                let round = header.round();
                let first = self.first.is_first(Cited::new(round, header.author(), id));
                (kept(round) || id == self.own).then_some((round, usize::from(!first), block))
            })
            .collect();
        held.sort_by_key(|(round, later, _)| (*round, *later));
        held.into_iter().map(|(.., block)| block)
    }

    /// Whether it keeps the blocks of a round: every round's, until it
    /// starts again from a later sub-DAG than the first.
    fn kept(&self) -> impl Fn(Round) -> bool + use<> {
        let depth = self.config.depth;
        let from = self.base.as_ref().map(|base| base.slot().round());
        move |round| from.is_none_or(|from| depth.keeps(from, round))
    }

    /// Lets go of what it holds of the rounds it keeps no blocks of:
    /// the blocks, that they are committed, the parcels they name, and
    /// those that wait under what the DAG takes in, which no block to
    /// come needs.
    fn shed(&mut self) {
        let Some(from) = self.base.as_ref().map(|base| base.slot().round()) else {
            return;
        };
        let old = self.dag.forget(from, self.own);
        self.ledger.forget(&old);
        self.drain.settled(&old);
        self.witnesses.forget(&old.iter().copied().collect());
        let gone = old.iter().filter_map(|id| self.blocks.remove(*id));
        let mut gone: Vec<Vertex> = gone.collect();
        let dag = &self.dag;
        let waited = self.waiting.shed(|round| dag.keeps(round));
        gone.extend(waited.into_iter().map(|block| block.vertex().clone()));
        for id in gone.iter().map(|block| block.header().id()) {
            let _claim = self.claims.remove(&id);
            self.freight.settled(id);
        }
        let named = gone.iter();
        let named = named.filter_map(|block| block.header().payload().apart());
        let named: BTreeSet<Carried> = named.collect();
        if !named.is_empty() {
            // A later block may name the same parcel.
            let kept = self.blocks.iter().map(|(_, block)| block);
            let kept = kept.chain(self.waiting.blocks().map(Block::vertex));
            let still = kept.filter_map(|block| block.header().payload().apart());
            let still: BTreeSet<Carried> = still.collect();
            for unnamed in named.difference(&still) {
                self.freight.forget(*unnamed);
            }
        }
        // The rounds it keeps are those from the first it keeps on: the
        // others are the earliest.
        let floor = self.config.depth.first_kept(from);
        self.first.forget(floor);
    }
}

#[cfg(test)]
mod tests;
