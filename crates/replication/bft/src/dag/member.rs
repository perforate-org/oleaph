//! A member of a committee at work: the consensus of its DAG, the
//! journal it keeps and the ledger it applies, as one.
//!
//! A [`Member`] is told what happens to its node ([`Told`]) and says
//! what the node is to do about it ([`Done`]): the messages to send,
//! what became of the commands a height ran, how long to wait for a
//! round's leaders. Nothing here sends or waits.
//!
//! What a step of the consensus made, the member writes down before it
//! says so ([`Journal::keep`]): a [`Done`] holds no block that is not
//! on its disk, and a member that cannot write says nothing.
//!
//! The sub-DAGs the consensus commits that are heights of the ledger
//! ([`Subdag::height`](super::Subdag::height)), the member applies
//! in order, each at the ledger's time there, and tells the consensus
//! the state they left: its next block says so. A member that starts
//! again commits what it kept once more, and applies the heights its
//! ledger does not hold yet: of the last it holds, it tells the
//! consensus again.
//!
//! A member that applied the height that ends its epoch makes no block
//! of that epoch after it. It signs that the epoch ended so, and goes
//! on to the next once a quorum of the committee did ([`Closing`]).
//!
//! Members apply at their own pace, and the last ledger one applied
//! another may have passed without a block to say so. So each also says
//! it applied the ledger at a height all pick alike, the first of each
//! [`Attesting::WINDOW`] of the ledger's time, until the next: more
//! than `f` say the same, and that ledger is certified.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::iter;
use std::path::PathBuf;
use std::time::Duration;

use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::merkle::Twig;
use oleaph_shard::{Ceiling, Reading, Shard, Split};
use oleaph_storage::{Call, Deadline, Fielded, MessageId, OutcallId, Request};
use oleaph_wal::Options;

use super::past::trail::Trail;
use super::past::{Passed, Trailed};
use super::picture::Picture;
use super::sync::{Asked, Namer, Taken, Transfer};
use super::{
    Applied, Attested, Base, Block, BlockId, Closing, Config, Core, Event, Given, Handover,
    Journal, Message, Presence, Reach, Reply, Round, Standing, Step, Subdag, Wait, Waits, Weight,
    Words, asks,
};
use crate::checkpoint::{ChunkHash, Height, Milestone, Part, Succession};
use crate::committee::{Change, ChangeCertificate, Domain, Tenure, Vouchers};
use crate::order::callers::Callers;
use crate::order::{IngressId, Order};
use crate::rejection::{Fault, Rejection};
use crate::replica::{
    Claim as Shown, Depot, Disallowed, Handler, Helping, Ledger, Letter, Listed, Lookup, Posted,
    Proof, Settled, Sitting, Terms, Turn, Unbrought, Unlisted, Written, moment, start,
};
use crate::view::{Epoch, Time};

use self::ahead::Ahead;
pub use self::attesting::Attesting;
pub use self::consents::Consent;
use self::consents::Consents;
pub use self::eras::{Course, OWN_TURNS, Track};
use self::eras::{Eras, Tracks};
pub use self::keyring::{Keyring, Voter};
pub use self::replica::{Host, Replica, Txn};

mod ahead;
mod attesting;
mod consents;
mod eras;
mod keyring;
mod replica;

/// Where a member keeps the blocks it writes down, in its directory.
const BLOCKS: &str = "blocks";

/// Where it keeps the states of its ledger.
const STATES: &str = "states";

/// Where it keeps how the epochs it sat in began.
const ERAS: &str = "eras";

/// How many epochs that ended a member shows one that is behind at once: it
/// asks for more once it took those in.
const ERAS_AT_ONCE: usize = 8;

/// How many times as long as a beat the time since the last one is at
/// most, for a member whose node ran all that time.
const STILL: u32 = 2;

/// How long a member gives the same word that it sits in its epoch before
/// it signs another: whoever asks costs it no more than a signature in as
/// long.
const SAID_FOR: Duration = Duration::from_secs(1);

/// What a member is told of.
#[derive(Debug)]
#[non_exhaustive]
pub enum Told {
    /// Its node starts.
    Start,
    /// Another member sent it a message.
    Heard(NodeId, Message),
    /// It has waited for the leaders of a round as long as it was to.
    Expired(Round),
    /// Clients give it these commands, in this order.
    Given(Vec<Given>),
}

impl Told {
    /// A client gives it `command`.
    #[must_use]
    pub fn given(command: impl Into<Given>) -> Self {
        Self::Given(vec![command.into()])
    }
}

/// A command a height ran, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    command: Vec<u8>,
    settled: Settled,
}

impl Ran {
    /// The command, as its client gave it.
    #[must_use]
    pub fn command(&self) -> &[u8] {
        &self.command
    }

    /// What became of it.
    #[must_use]
    pub const fn settled(&self) -> &Settled {
        &self.settled
    }
}

/// A height a member's ledger went on to, and what came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settling {
    height: Height,
    time: Time,
    epoch: Epoch,
    ran: Vec<Ran>,
    posted: Vec<Posted>,
    kept: Option<Milestone>,
}

impl Settling {
    /// The height.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// Its time on the ledger's clock.
    #[must_use]
    pub const fn time(&self) -> Time {
        self.time
    }

    /// Each command that ran there and what became of it, in the order the
    /// commands ran.
    #[must_use]
    pub fn ran(&self) -> &[Ran] {
        &self.ran
    }

    /// What the shard's apps published there, for the node to hand to
    /// those who listen.
    #[must_use]
    pub fn posted(&self) -> &[Posted] {
        &self.posted
    }

    /// All it takes to apply the height again.
    fn passed(&self) -> Passed {
        let commands = self.ran.iter().map(|ran| ran.command.clone());
        let place = (self.height, self.time, self.epoch);
        Passed::new(place, commands.collect(), self.kept)
    }
}

/// What a member's node is to do about what the member was told.
#[derive(Debug, Default)]
pub struct Done {
    sends: Vec<(NodeId, Message)>,
    settled: Vec<Settling>,
    timer: Option<Wait>,
    certified: Words,
    leapt: Option<Height>,
    succeeded: Option<Epoch>,
}

impl Done {
    /// The messages to send, each to its member, in order: what they
    /// carry of the member's own is on its disk.
    #[must_use]
    pub fn sends(&self) -> &[(NodeId, Message)] {
        &self.sends
    }

    /// The heights the ledger went on to, in order.
    #[must_use]
    pub fn settled(&self) -> &[Settling] {
        &self.settled
    }

    /// How long to wait for the leaders of a round, when the member
    /// begins to: a wait that runs for that round already runs on.
    #[must_use]
    pub const fn timer(&self) -> Option<Wait> {
        self.timer
    }

    /// The highest ledgers enough members say they applied, where the
    /// member learned of higher ones.
    #[must_use]
    pub const fn certified(&self) -> &Words {
        &self.certified
    }

    /// The height the ledger moved on to without applying the heights
    /// up to it, if the member took a state from the others: what
    /// became of the commands that waited, nobody tells.
    #[must_use]
    pub const fn leapt(&self) -> Option<Height> {
        self.leapt
    }

    /// The epoch the shard went on to, if a height the ledger went on
    /// to ended the one before: the member sits in its committee, or
    /// has retired ([`Member::retired`]).
    #[must_use]
    pub const fn succeeded(&self) -> Option<Epoch> {
        self.succeeded
    }

    /// Adds `shown`, messages and the member they go to.
    fn shows(&mut self, (whom, shown): (NodeId, Vec<Message>)) {
        self.sends
            .extend(shown.into_iter().map(|shown| (whom, shown)));
    }
}

/// A member of a committee: its consensus, its journal and its ledger.
#[derive(Debug)]
pub struct Member {
    /// The domain of the shard's first epoch.
    founded: Domain,
    /// Who it is, in the committee of the epoch it sits in.
    config: Config,
    core: Core,
    journal: Journal,
    ledger: Ledger,
    /// The states of the ledger it keeps at checkpoints.
    depot: Depot,
    /// What shows the one it settled on to whoever lags.
    shown: Option<Message>,
    vouchers: Vouchers,
    /// The other members, which its blocks go to.
    others: Vec<NodeId>,
    /// What it knows each of them to hold.
    reach: Reach,
    /// The rounds it was sent a block of and may lack others of.
    waits: Waits,
    /// The ledger it applied that every member says it applied, at
    /// whatever height each is: none since it started with a ledger.
    pinned: Applied,
    /// How long an answer takes to come at most, as far as it knows.
    beat: Duration,
    /// When the last beat was, unless it came long after the one before.
    beaten: Option<Time>,
    /// Which of the others it asks next for what any of them holds.
    turn: usize,
    /// What it asked each of the others for since its last beat.
    asked: Asked,
    /// What the consensus is to learn of before anything else: of the
    /// ledger it started again with, and of the states written since.
    due: VecDeque<Event>,
    /// What it shows one that is behind, and the state it takes when
    /// it is behind itself.
    transfer: Transfer,
    /// The latest time its node's clock told it.
    now: Time,
    /// The epoch whose committee leaves it out, once the shard went on
    /// to that one.
    retired: Option<Epoch>,
    /// How the epoch it sits in began, if it is not the first it knew
    /// of: what shows a member still in the one before who decides now.
    handover: Option<Handover>,
    /// How the epoch it sits in ended, and each after it, as members of
    /// later ones showed it.
    ahead: Ahead,
    /// How the epoch it sits in ended, once it applied its last height:
    /// it waits for a quorum to say so, and makes no block meanwhile.
    closing: Option<Closing>,
    /// What it said last of the epoch it sits in, to whoever asked
    /// whether it does.
    said: Option<(Epoch, Presence)>,
    /// What the heights of its epoch hold of the members' consent to a
    /// change of the committee, and to a split of the shard.
    consents: Consents,
    /// The keys it votes with, now and next.
    keyring: Keyring,
    /// How the epochs it sat in began.
    eras: Eras,
    /// How each member keeps up in the sub-DAGs of its epoch.
    tracks: Tracks,
    /// The heights it applied lately, if its node keeps a record of them.
    trail: Option<Trail>,
}

impl Member {
    /// The member `voter`, which keeps what it writes down in `dir`,
    /// which it creates when there is none, with `ledger`, the state
    /// before the first height or one the member's node kept: it starts
    /// again with the blocks it wrote down, and with the state it kept
    /// at its last checkpoint. It asks again for what does not come within `beat`.
    ///
    /// # Errors
    ///
    /// As [`Journal::open`], or when the state it kept cannot be read, or
    /// the keys cannot be written.
    pub fn open(
        dir: impl Into<PathBuf>,
        options: Options,
        voter: Voter,
        ledger: Ledger,
        beat: Duration,
    ) -> oleaph_wal::Result<Self> {
        let dir = dir.into();
        let founded = voter.domain();
        let eras = Eras::open(dir.join(ERAS))?;
        let (journal, kept) = Journal::open(dir.join(BLOCKS), options)?;
        // The epoch it sat in when it stopped is the one it sits in.
        let (config, keyring) = voter.enter(kept.handover())?;
        let mut depot = Depot::open(dir.join(STATES))?;
        let found = depot.find(|framed, shown| reached(config.epoch(), framed, shown))?;
        let mut kept = kept;
        let mut shown = None;
        let (ledger, consents) = match found {
            Some(found) => {
                if let Some((framed, shows)) = found.settled() {
                    let base = begins(framed).filter(|base| base.epoch() == config.epoch());
                    kept = match base {
                        Some(base) => kept.reaching(base),
                        None => kept,
                    };
                    shown = Some(Message::decode(shows).map_err(io::Error::other)?);
                }
                let newest = found.newest();
                let consents = Consents::kept(newest.framed());
                (ledger.resume(newest)?, consents)
            }
            None => (ledger.housed(&depot.keys())?, Consents::default()),
        };
        // The consensus learns of the ledger it starts again with: it
        // may commit no height again that would tell it.
        let said = Applied::new(ledger.height(), ledger.attested());
        let due = (ledger.height() > Height::ZERO)
            .then(|| Event::Applied(Attested::new(said, Applied::NONE)));
        let vouchers = config.vouchers().clone();
        let left = |handover: &Handover| !handover.seats(config.node());
        let retired = kept.handover().filter(|handover| left(handover));
        let retired = retired.map(Handover::epoch);
        let handover = kept.handover().cloned();
        let closing = kept.closing().cloned();
        let core = kept.clone().recover(config.clone());
        let node = core.node();
        let others = vouchers.committee().members();
        let others: Vec<NodeId> = others.filter(|other| other.ne(&node)).collect();
        // A member holds its own blocks and all they reach: what this
        // one kept of each of the others, it need not show that one.
        let mut reach = Reach::default();
        let held = core.holds().into_iter();
        let last = held.filter_map(|(author, round)| core.made(author, round).next());
        for (_, block) in last.filter(|(_, block)| others.contains(&block.header().author())) {
            reach.heard(&core, block.header().author(), block);
        }
        let mut member = Self {
            founded,
            others,
            core,
            journal,
            ledger,
            depot,
            shown,
            vouchers,
            reach,
            waits: Waits::default(),
            pinned: Applied::NONE,
            beat,
            beaten: None,
            turn: 0,
            asked: Asked::default(),
            due: due.into_iter().collect(),
            transfer: Transfer::default(),
            now: Time::ZERO,
            retired,
            handover,
            ahead: Ahead::default(),
            closing,
            said: None,
            consents,
            keyring,
            eras,
            tracks: Tracks::default(),
            trail: None,
            config,
        };
        // It may have stopped once it went on to the epoch, before it
        // settled on the state that starts from.
        let began = member.handover.as_ref().map(Handover::succession);
        let began = began.filter(|began| member.ledger.keeping() == Some(began.state()));
        if let Some(began) = began {
            member.settle(&Message::Succeeded(Box::new(began)))?;
        }
        Ok(member)
    }

    /// The same member, which holds the heights it applies, up to `bytes`
    /// of them, until its node has a record of them
    /// ([`Replica::trailed`]).
    #[must_use]
    pub fn trailing(self, bytes: u64) -> Self {
        let (height, time) = (self.ledger.height(), self.ledger.now());
        Self {
            trail: Some(Trail::new(bytes, height, time)),
            ..self
        }
    }

    /// What its trail holds past `after` ([`Replica::trailed`]).
    pub(super) fn trailed(&mut self, after: Height, shown: Height, bytes: u64) -> Option<Trailed> {
        Some(self.trail.as_mut()?.past(after, shown, bytes))
    }

    /// How many bytes its trail holds ([`Replica::unrecorded`]).
    pub(super) fn unrecorded(&self) -> u64 {
        self.trail.as_ref().map_or(0, Trail::bytes)
    }

    /// The state the member settled on last: when the shard kept it, and what
    /// it is made of, if it holds a trail that goes on from there.
    pub(super) fn picture(&self) -> Option<Picture> {
        let height = self.depot.settled()?;
        let time = self.trail.as_ref()?.kept(height)?;
        Some(Picture::new((height, time), self.depot.whole(height)?))
    }

    /// The member.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.core.node()
    }

    /// The domain of the shard's first epoch, which no other shard has.
    #[must_use]
    pub const fn founded(&self) -> Domain {
        self.founded
    }

    /// The ledger, as far as the member applied it.
    #[must_use]
    pub const fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The height its ledger is at.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.ledger.height()
    }

    /// The last moment that nothing its ledger is yet to run is of: every
    /// height is later than the one before, if by less than a moment.
    pub(super) const fn closed(&self) -> Deadline {
        moment(self.ledger.now()).before()
    }

    /// The ledger it is at, as its blocks say it: the height, and the
    /// attested root of the state there.
    #[must_use]
    pub fn applied(&self) -> Applied {
        Applied::new(self.ledger.height(), self.ledger.attested())
    }

    /// A proof of `claim` against the attested root of the ledger at
    /// `height`: [`Member::applied`], or one of the last few heights it
    /// applied, for a claim of keys alone.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove(&self, height: Height, claim: &Shown) -> Result<Option<Proof>, Fault> {
        self.ledger.prove_back(height, claim)
    }

    /// What `read` makes of the state its ledger holds, its keys and its graph.
    pub fn read<R>(&self, read: impl FnOnce(Reading<'_, Fielded>) -> R) -> R {
        read(self.ledger.reading())
    }

    /// The first moment a height would do something the shard's apps
    /// asked for at.
    pub(super) fn errand(&self) -> Option<Deadline> {
        self.ledger.errand(self.vouchers.committee())
    }

    /// What `does` makes of its seat in the committee, as it hears the others.
    fn at_seat<T>(&self, does: impl FnOnce(Sitting<'_>) -> T) -> T {
        let silent = self.core.silent();
        does(Sitting::new(
            self.node(),
            self.vouchers.committee(),
            &silent,
        ))
    }

    /// The messages of the shard's apps it is to carry to other shards.
    pub(super) fn letters(&self) -> Vec<Letter> {
        self.at_seat(|sitting| self.ledger.letters(sitting))
    }

    /// The handlers of the shard's apps it is to run across shards.
    pub(super) fn handlers(&self) -> Vec<Handler> {
        self.at_seat(|sitting| self.ledger.handlers(sitting))
    }

    /// Which of the messages `ids`, sent to apps of the shard, came to
    /// something here.
    pub(super) fn took(&self, ids: &BTreeSet<MessageId>) -> BTreeSet<MessageId> {
        self.ledger.came_to(ids).map(|(id, _)| id).collect()
    }

    /// Whether the shard would take `carried` now, a proof from another.
    pub(super) fn takes(&self, carried: &[u8]) -> Result<(), Unbrought> {
        self.ledger.takes(carried)
    }

    /// The requests to the web it is to send for the shard's apps.
    pub(super) fn requests(&self) -> Vec<(OutcallId, Request, Turn)> {
        self.at_seat(|sitting| self.ledger.requests(sitting))
    }

    /// Whether it checked the block `id` already ([`Core::knows`]).
    #[must_use]
    pub fn knows(&self, id: BlockId) -> bool {
        self.core.knows(id)
    }

    /// Who decides its epoch: the committee, in the epoch's domain.
    #[must_use]
    pub const fn vouchers(&self) -> &Vouchers {
        &self.vouchers
    }

    /// Each member's last turns in its epoch: a turn for each sub-DAG
    /// this member saw commit since it started, kept by those that
    /// made a block of it.
    #[must_use]
    pub const fn tracks(&self) -> &BTreeMap<NodeId, Track> {
        self.tracks.each()
    }

    /// The members that lead its epoch's rounds in turn: all of the
    /// committee in the first epoch, and after it those that helped the
    /// epoch before on most.
    #[must_use]
    pub fn leading(&self) -> BTreeSet<NodeId> {
        self.core.leading().collect()
    }

    /// How its epoch goes at `now`.
    #[must_use]
    pub fn course(&self, now: Time) -> Course {
        let since = self.core.opened().unwrap_or(now);
        Course::new(self.epoch(), self.tracks().clone())
            .led_by(self.leading())
            .lasting(Duration::from_nanos(now.get().saturating_sub(since.get())))
    }

    /// How each epoch after `epoch` began, in order, as far as the
    /// member knows, `most` of them at the most.
    ///
    /// # Errors
    ///
    /// When what it wrote down of them cannot be read.
    pub fn successions(&self, epoch: Epoch, most: usize) -> io::Result<Vec<Succession>> {
        self.eras.since(epoch, most)
    }

    /// Its word that it sits in the epoch it follows, said at most a
    /// second before `now`; or `None` when its committee leaves it out, or
    /// it knows that the epoch ended.
    pub fn presence(&mut self, now: Time) -> Option<Presence> {
        if self.closing.is_some() || !self.ahead.is_empty() {
            return None;
        }
        let epoch = self.config.epoch();
        let lately =
            |(of, word): &&(Epoch, Presence)| *of == epoch && word.is_within(SAID_FOR, now);
        if let Some((_, word)) = self.said.as_ref().filter(lately) {
            return Some(word.clone());
        }
        let word = self.config.present(now)?;
        self.said = Some((epoch, word.clone()));
        Some(word)
    }

    /// The members of the committee of its epoch.
    pub fn members(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.vouchers.committee().members()
    }

    /// Checks at `now` that whoever `call` names as its caller signed the
    /// request it carries.
    pub(crate) fn vouches(&self, call: &Call, now: Time) -> Result<(), Disallowed> {
        let kv = self.ledger.kv();
        self.ledger.credence().vouches(kv, call, moment(now))
    }

    /// What it checks its callers' chains of delegations with.
    pub(crate) const fn trust(&self) -> &oleaph_crypto::Trust {
        self.ledger.trusted()
    }

    /// The chains of keys its ledger's writers sent lately.
    pub(crate) const fn callers(&self) -> &Callers {
        self.ledger.callers()
    }

    /// The shard its ledger is of.
    #[must_use]
    pub fn shard(&self) -> Shard {
        self.ledger.shard().clone()
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last height it applied.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.ledger.status(id, expiry)
    }

    /// The terms the shard decides its parts of transactions across
    /// shards on, as of the last height it applied.
    #[must_use]
    pub fn terms(&self) -> Terms {
        self.ledger.terms().clone()
    }

    /// The registry's version the shard would take from `listed`, as
    /// of the last height it applied: one later than its terms follow.
    ///
    /// # Errors
    ///
    /// Why the ledger would not take it now.
    pub fn listing(&self, listed: &Listed) -> Result<u64, Unlisted> {
        self.ledger.listing(listed)
    }

    /// The splits of the shard's span that `listed` proves its
    /// registry records, earliest first.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn splits(&self, listed: &Listed) -> Result<Vec<Split>, Unlisted> {
        self.ledger.splits(listed)
    }

    /// Where the members of the committee of its epoch are, as the
    /// change that began the epoch says, if it is not the first the
    /// member knew of.
    pub fn peers(&self) -> impl Iterator<Item = (NodeId, Peer)> + '_ {
        self.handover.iter().flat_map(Handover::peers)
    }

    /// The key to split the shard at, as its ledger has it, if an
    /// import's sender asked for a split or the state is above
    /// `ceiling`: the key the sender asked, or else the key that halves
    /// the state.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn split_point(&self, ceiling: Ceiling) -> Result<Option<Vec<u8>>, Fault> {
        match self.ledger.asked() {
            Some(asked) => Ok(Some(asked.to_vec())),
            None => Ok(ceiling.split_point(self.ledger.reading())?),
        }
    }

    /// What it consents to, and what the heights it applied in its
    /// epoch hold of the committee's consent.
    #[must_use]
    pub const fn consent(&self) -> Consent<'_> {
        self.consents.of(&self.config)
    }

    /// The epoch it follows.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.config.epoch()
    }

    /// The order that posts the key it votes with in `tenure`, the same
    /// until then: once a height holds one member's, each of the
    /// others posts its own.
    ///
    /// # Errors
    ///
    /// When it cannot draw or keep the key. [`Rejection::Stranger`] when
    /// it does not vote in its epoch.
    pub fn renewal(&mut self, tenure: Tenure) -> io::Result<Result<Order, Rejection>> {
        let next = consents::renewal(&self.config, tenure, &mut self.keyring)?;
        Ok(next
            .map(Order::Next)
            .ok_or_else(|| Rejection::Stranger(self.config.node())))
    }

    /// Whether the committee of the epoch it follows holds it, by a key it
    /// has: one it does not hold follows what the committee commits, and makes no
    /// block, so no command given to it runs. No committee holds a
    /// member that retired.
    #[must_use]
    pub const fn seated(&self) -> bool {
        self.config.key().is_some()
    }

    /// Whether a command it was given waits for its next block
    /// ([`Core::loaded`]).
    #[must_use]
    pub fn loaded(&self) -> bool {
        self.core.loaded()
    }

    /// Whether it awaits the state of its shard, as a ledger of
    /// [`Ledger::awaiting`] does: it asks the others for the last state
    /// they hold whole, and takes in nothing else until it has one.
    #[must_use]
    pub const fn awaits(&self) -> bool {
        self.ledger.awaits()
    }

    /// Whether it keeps up with the rounds the others make: not while
    /// it awaits a state, nor while it takes in blocks of rounds long
    /// past, by the blocks it was sent and what the others said they
    /// hold ([`Core::standing`]).
    #[must_use]
    pub fn standing(&self) -> Standing {
        if self.awaits() {
            Standing::Behind
        } else {
            self.core.standing(self.reach.said())
        }
    }

    /// The epoch whose committee leaves the member out, once the shard
    /// went on to it: the member does nothing from then on.
    #[must_use]
    pub const fn retired(&self) -> Option<Epoch> {
        self.retired
    }

    /// Stops the member, and returns its ledger: what its node starts
    /// it with again.
    #[must_use]
    pub fn stop(self) -> Ledger {
        self.ledger
    }

    /// What the member does about `told`, at `now` by its node's clock.
    ///
    /// # Errors
    ///
    /// As [`Journal::keep`]: nothing is to be sent then, and the member
    /// is to stop.
    pub fn handle(&mut self, now: Time, told: Told) -> oleaph_wal::Result<Done> {
        let mut done = Done::default();
        if self.retired.is_some() {
            // It does nothing more, but shows who decides now, and hands
            // over the state it left them with: none of them may have it.
            let shown = match told {
                Told::Heard(from, Message::Sits(epoch)) => (from, self.ended(epoch)?),
                Told::Heard(from, Message::Succeeded(told)) => (from, self.whole(&told)?),
                Told::Heard(from, Message::Awaits) => (from, self.shown.iter().cloned().collect()),
                Told::Heard(from, Message::Part(height, part)) => {
                    (from, self.part(height, part).into_iter().collect())
                }
                Told::Start | Told::Expired(_) | Told::Given(_) | Told::Heard(..) => {
                    return Ok(done);
                }
            };
            done.shows(shown);
            return Ok(done);
        }
        self.tick(now);
        // One that awaits the state of its shard takes that and no more.
        let taking = matches!(
            told,
            Told::Heard(
                _,
                Message::State(_)
                    | Message::Manifest(..)
                    | Message::Chunk(..)
                    | Message::Twigs(..)
                    | Message::Leaves(..)
                    | Message::Succeeded(_)
            )
        );
        if self.ledger.awaits() && !taking {
            return Ok(done);
        }
        match told {
            Told::Start if self.closing.is_some() => {
                self.leave(&mut done)?;
                self.catch_up(None, &mut done)?;
            }
            Told::Start => self.tell(Event::Start, None, &mut done)?,
            Told::Expired(round) => self.tell(Event::Expired(round), None, &mut done)?,
            Told::Given(commands) => self.tell(Event::Given(commands), None, &mut done)?,
            Told::Heard(from, Message::Blocks(blocks)) => {
                for block in blocks {
                    self.hear(from, &block, &mut done)?;
                }
            }
            Told::Heard(from, Message::Parcel(parcel)) => {
                self.tell(Event::Delivered(from, parcel), Some(from), &mut done)?;
            }
            Told::Heard(
                from,
                asked @ (Message::Want(_)
                | Message::Round(..)
                | Message::All(_)
                | Message::Holds(_)
                | Message::Need(_)),
            ) => {
                let shown = self.shows(&asked);
                done.sends.extend(shown.map(|shown| (from, shown)));
                let answer = self.reach.answers(&self.core, from, &asked);
                let answer = self.filled(answer)?;
                done.sends.extend(answer.map(|answer| (from, answer)));
            }
            Told::Heard(from, Message::Part(height, part)) => {
                let answer = self.part(height, part);
                done.sends.extend(answer.map(|answer| (from, answer)));
            }
            Told::Heard(
                _,
                heard @ (Message::State(_)
                | Message::Manifest(..)
                | Message::Chunk(..)
                | Message::Twigs(..)
                | Message::Leaves(..)),
            ) => {
                let (depot, ledger) = (&self.depot, &self.ledger);
                let own = (
                    |hash: &ChunkHash| depot.held(hash),
                    |twig: &Twig| ledger.holds(twig),
                );
                // Once its epoch ended, the committee of the next names
                // the state to take, and holds it.
                let member = (self.ledger.height(), &*self.naming());
                let asks = self.transfer.hear(heard, member, own);
                done.sends.extend(asks);
                self.take(now, &mut done)?;
            }
            Told::Heard(from, Message::Awaits) => {
                let state = self.shown.iter().cloned();
                done.sends.extend(state.map(|state| (from, state)));
            }
            Told::Heard(from, Message::Sits(epoch)) => {
                done.shows((from, self.ended(epoch)?));
            }
            Told::Heard(from, Message::Succeeded(succession)) => {
                self.learn(from, &succession, &mut done)?;
            }
        }
        Ok(done)
    }

    /// `part` of the state kept at `height`, if it settled on that.
    fn part(&self, height: Height, part: Part) -> Option<Message> {
        match part {
            Part::Chunk(index) => {
                let chunk = self.depot.chunk(height, index);
                chunk.map(|bytes| Message::Chunk(height, index, bytes))
            }
            Part::Manifest => {
                let manifest = self.depot.manifest(height);
                manifest.map(|manifest| Message::Manifest(height, manifest))
            }
            Part::Keys(way) => {
                let helping = self.depot.help(height, &way);
                helping.map(|helping| match helping {
                    Helping::Twigs(twigs) => Message::Twigs(height, way, twigs),
                    Helping::Leaves(leaves) => Message::Leaves(height, way, leaves),
                })
            }
        }
    }

    /// Learns of `block`, which `from` sent.
    fn hear(&mut self, from: NodeId, block: &Block, done: &mut Done) -> oleaph_wal::Result<()> {
        // One the consensus took in tells it nothing, and a member that
        // is behind is sent many of those.
        if self.core.vertex(block.header().id()).is_none() {
            let received = Event::Received(Box::new(block.clone()));
            self.tell(received, Some(from), done)?;
        }
        self.reach.heard(&self.core, from, block.vertex());
        let due = self.now.after(self.beat);
        self.waits.heard(block.header().round(), due);
        Ok(())
    }

    /// The committees on whose word it takes a state: its own, then
    /// that of the last epoch it was shown the shard went on to.
    fn naming(&self) -> Vec<Namer> {
        let node = self.core.node();
        let own = (self.epoch(), &self.vouchers);
        let named = iter::once(own).chain(self.ahead.last());
        let named = named.map(|(epoch, vouchers)| Namer::new(epoch, vouchers.clone(), node));
        named.collect()
    }

    /// Learns from `from` how an epoch ended. Of its own, a member that
    /// closed it too takes in who else did, and shows `from` those it
    /// lacks; one that has yet to takes the word of a quorum, also of how
    /// the epochs after that ended, and the state the last of them ended
    /// with. Of the one before its own, it shows `from` the whole.
    fn learn(
        &mut self,
        from: NodeId,
        succession: &Succession,
        done: &mut Done,
    ) -> oleaph_wal::Result<()> {
        if succession.epoch() == self.epoch() {
            done.shows((from, self.whole(succession)?));
            return Ok(());
        }
        let Some(closing) = &mut self.closing else {
            if let Some(next) = self.ahead.learn(&self.config, succession) {
                let next = Namer::after(succession, next, self.core.node());
                let own = self.ledger.height();
                done.sends
                    .extend(self.transfer.follow(next, succession, own));
            }
            return Ok(());
        };
        closing.hear(&self.config, succession);
        if !succession.covers(closing.succession()) {
            let shown = Message::Succeeded(Box::new(closing.succession().clone()));
            done.sends.push((from, shown));
        }
        self.go_on(done)?;
        self.catch_up(None, done)
    }

    /// What shows one that brought `told`, how this member's epoch began,
    /// the whole of it, if that has fewer closings than the member knows
    /// of.
    ///
    /// # Errors
    ///
    /// As [`Member::successions`].
    fn whole(&self, told: &Succession) -> io::Result<Vec<Message>> {
        let known = self.handover.as_ref().map(Handover::succession);
        let known = known.filter(|known| known.epoch() == told.epoch() && told.fewer(known));
        let before = known.and_then(|known| known.epoch().get().checked_sub(1));
        let before = before.map(Epoch::new);
        before.map_or(Ok(Vec::new()), |before| self.ended(before))
    }

    /// Closes the epoch the member sits in, which `change` ended at the
    /// height its ledger reached: it writes down that it did, and shows
    /// the others.
    fn close(&mut self, change: Change, done: &mut Done) -> oleaph_wal::Result<()> {
        let ended = self.core.base(self.ledger.height());
        let ended =
            ended.ok_or_else(|| io::Error::other("no base at the height just committed"))?;
        let state = self.ledger.keeping();
        let state = state.filter(|state| state.height() == self.ledger.height());
        let state =
            state.ok_or_else(|| io::Error::other("no state at the height that ended an epoch"))?;
        let mut closing = Closing::new(&self.config, change, state, &ended);
        self.journal.close(&closing)?;
        for ahead in self.ahead.until(closing.succession().epoch()) {
            closing.hear(&self.config, &ahead);
        }
        self.closing = Some(closing);
        done.timer = None;
        self.leave(done)
    }

    /// Shows the others of the committee whose epoch the member closed
    /// who did, as far as it knows, and goes on if they are a quorum.
    fn leave(&mut self, done: &mut Done) -> oleaph_wal::Result<()> {
        if let Some(closing) = &self.closing {
            let shown = Message::Succeeded(Box::new(closing.succession().clone()));
            let others = self.others.iter();
            done.sends
                .extend(others.map(|other| (*other, shown.clone())));
        }
        self.go_on(done)
    }

    /// Goes on to the next epoch, if a quorum closed this one with the
    /// member, and shows the members of both who decides now.
    fn go_on(&mut self, done: &mut Done) -> oleaph_wal::Result<()> {
        let Some(closing) = &self.closing else {
            return Ok(());
        };
        let Some(handover) = closing.handover(&self.config) else {
            return Ok(());
        };
        let opening = closing.opening().clone();
        let before = self.others.clone();
        let shown = succeeded(&handover);
        self.enter(handover, (&opening, &shown), done)?;
        let whom: BTreeSet<NodeId> = before.iter().chain(&self.others).copied().collect();
        done.sends
            .extend(whom.into_iter().map(|other| (other, shown.clone())));
        Ok(())
    }

    /// What shows a member that sits in `epoch` that it ended, if it is
    /// one before this member's: how it did, and each after it, a few at a
    /// time, and what shows the state this member settled on. If it is this
    /// member's own, and the member closed it, who did.
    ///
    /// # Errors
    ///
    /// As [`Member::successions`].
    fn ended(&self, epoch: Epoch) -> io::Result<Vec<Message>> {
        if let Some(closing) = self.closing.iter().find(|_| epoch == self.config.epoch()) {
            let shown = closing.succession().clone();
            return Ok(vec![Message::Succeeded(Box::new(shown))]);
        }
        let since = self.eras.since(epoch, ERAS_AT_ONCE)?;
        let began = self.handover.as_ref().filter(|_| !since.is_empty());
        let began = began.map(|began| began.succession().state());
        let settled = self.depot.settled();
        let later = began.is_some_and(|began| Some(began.height()) < settled);
        let state = self.shown.iter().filter(|_| later).cloned();
        let eras = since.into_iter();
        let eras = eras.map(|era| Message::Succeeded(Box::new(era)));
        Ok(eras.chain(state).collect())
    }

    /// Learns that its node's clock reads `now`.
    fn tick(&mut self, now: Time) {
        self.now = self.now.max(now);
        self.core.tick(now);
    }

    /// What shows the member that sent `asked` the state to take, if
    /// it says how far it holds blocks and lacks those this member let
    /// go: what shows the state this member settled on.
    fn shows(&self, asked: &Message) -> Option<Message> {
        let Message::Holds(held) = asked else {
            return None;
        };
        let last = held.values().copied().max().unwrap_or(Round::FIRST);
        if !self.core.left(last) {
            return None;
        }
        self.shown.clone()
    }

    /// Moves on to the state it takes from the others, once it has
    /// every part of it, and starts again there at `now`.
    ///
    /// # Errors
    ///
    /// When the state or the journal cannot be written.
    fn take(&mut self, now: Time, done: &mut Done) -> oleaph_wal::Result<()> {
        let ledger = &self.ledger;
        let Some(taken) = self.transfer.taken(|twig| ledger.holds(twig)) else {
            return Ok(());
        };
        let (state, haul) = (taken.state(), taken.haul());
        // A state that is not what the committee's word names, or no
        // further than its own: it goes on with its blocks.
        let Some(base) = based(state, haul.framed()) else {
            return Ok(());
        };
        if taken.epoch() != self.epoch() {
            return self.cross(&taken, base, done);
        }
        if !self.leap(&taken)? {
            return Ok(());
        }
        self.consents = Consents::kept(haul.framed());
        self.core.leap(base.clone());
        self.core.tick(now);
        self.journal.rebase(&self.core, &base)?;
        self.settle(taken.shown())?;
        self.pinned = Applied::NONE;
        self.waits = Waits::default();
        let said = Applied::new(self.ledger.height(), self.ledger.attested());
        self.due.clear();
        self.due
            .push_back(Event::Applied(Attested::new(said, Applied::NONE)));
        if let Some(trail) = &mut self.trail {
            trail.leap(state.height(), self.ledger.now());
        }
        done.leapt = Some(state.height());
        done.sends.extend(self.says());
        Ok(())
    }

    /// Moves the ledger on to the state `taken`, and keeps it. Says whether
    /// it did: it stays as it is when that is not the state named, or no
    /// further than its own. It settles on the state once it wrote down
    /// that it starts again there.
    fn leap(&mut self, taken: &Taken) -> io::Result<bool> {
        let saved = self.saved()?;
        self.due.extend(saved.map(Event::Saved));
        let Ok(snapshot) = self.ledger.leap(taken.state(), taken.haul()) else {
            return Ok(false);
        };
        let shown = written(taken.shown())?;
        let written = self.depot.take(snapshot, Some(&shown))?;
        self.kept(&written)?;
        Ok(true)
    }

    /// Waits for the state that is being written, if one is, and settles on
    /// the newest it has once a quorum's word shows that to others: whoever
    /// lags takes the blocks after the one before until then. Returns the
    /// height that state was kept at.
    fn saved(&mut self) -> io::Result<Option<Height>> {
        if let Some(written) = self.depot.finish()? {
            self.kept(&written)?;
        }
        let Some(height) = self.depot.unsettled() else {
            return Ok(None);
        };
        let Some(shown) = self.transfer.shows(height) else {
            return Ok(None);
        };
        self.settle(&shown)?;
        Ok(Some(height))
    }

    /// Settles on the newest state it has, which `shown` shows to others.
    fn settle(&mut self, shown: &Message) -> io::Result<()> {
        self.depot.settle(&written(shown)?)?;
        self.shown = Some(shown.clone());
        self.ledger.clear(&self.depot.shelves())
    }

    /// Has the ledger go by the files its keys were written into, once they
    /// are, and more written if they are due.
    fn gather(&mut self) -> io::Result<()> {
        if let Some(gathered) = self.depot.gathered()? {
            self.ledger.gathered(&gathered)?;
        }
        if !self.depot.is_gathering()
            && let Some(gathering) = self.ledger.gathering()?
        {
            self.depot.gather(gathering)?;
        }
        Ok(())
    }

    /// Has the ledger keep later states by `written`, one of its own, and
    /// lets go of the files that no state needs anymore.
    fn kept(&mut self, written: &Written) -> io::Result<()> {
        self.ledger.shelved(written.shelved());
        self.ledger.clear(&self.depot.shelves())
    }

    /// Moves on to the state `taken`, which the committee of a later epoch
    /// holds, and into that epoch: the state where the epoch before it
    /// ended, or one that committee kept since, whose `base` says by which
    /// votes its leaders are picked.
    fn cross(&mut self, taken: &Taken, base: Base, done: &mut Done) -> oleaph_wal::Result<()> {
        let (state, epoch) = (taken.state(), taken.epoch());
        let (votes, start) = if base.epoch().next() == Some(epoch) {
            (base.scores().clone(), base.opening(epoch))
        } else if base.epoch() == epoch {
            (base.led_by().clone(), base)
        } else {
            return Ok(());
        };
        let chain = self.ahead.until(epoch);
        let Some((succession, between)) = chain.split_last() else {
            return Ok(());
        };
        let Ok(handover) = Handover::after(&self.config, between, succession, votes) else {
            return Ok(());
        };
        if !self.leap(taken)? {
            return Ok(());
        }
        for era in between {
            self.eras.entered(era)?;
        }
        self.enter(handover, (&start, taken.shown()), done)?;
        // What the committee consented to up to the state.
        self.consents = Consents::kept(taken.haul().framed());
        if let Some(trail) = &mut self.trail {
            trail.leap(state.height(), self.ledger.now());
        }
        done.leapt = Some(state.height());
        done.sends.extend(self.says());
        Ok(())
    }

    /// What the member asks for again at `now`, having waited a beat
    /// for what did not come: the blocks it lacks, of the others in
    /// turn, and what only one member can show it, of that member. Then
    /// it says how far it holds blocks ([`Member::says`]).
    ///
    /// A beat that comes long after the one before finds a member whose
    /// node stood still. What it lacks waits to be read then, or is on
    /// its way: it asks for nothing until the next beat.
    ///
    /// # Errors
    ///
    /// As [`Member::handle`].
    pub fn beat(&mut self, now: Time) -> oleaph_wal::Result<Done> {
        let mut done = Done::default();
        if self.retired.is_some() {
            return Ok(done);
        }
        self.tick(now);
        let stood = self.beaten.replace(now);
        if stood.is_some_and(|last| last.after(self.beat.saturating_mul(STILL)).lt(&now)) {
            // The next beat asks, however late it is.
            self.beaten = None;
            return Ok(done);
        }
        if self.ledger.awaits() {
            let parts = self.transfer.beat(self.ledger.height());
            done.sends.extend(parts);
            done.sends.extend(self.says());
            return Ok(done);
        }
        if self.closing.is_some() {
            // Whoever knows better how the epoch ended says so.
            done.sends.extend(self.says());
            return Ok(done);
        }
        // Starting is looking at all that waits: it names what lacks.
        let step = self.core.handle(Event::Start);
        self.journal.keep(&self.core, &step)?;
        self.asked.beat();
        let next = self.next();
        let again = asks(&step)
            .into_iter()
            .filter_map(|(whom, ask)| Some((whom.or(next)?, ask)));
        done.sends.extend(again);
        let late = self.waits.late(&self.core, now, now.after(self.beat));
        done.sends.extend(late);
        // Its own blocks may have brought it as far as the state it
        // takes; else it asks again for the parts that did not come.
        let parts = self.transfer.beat(self.ledger.height());
        done.sends.extend(parts);
        let applied = self.absorb(&step, &mut done)?;
        self.due.extend(applied);
        self.catch_up(None, &mut done)?;
        done.sends.extend(self.says());
        Ok(done)
    }

    /// What the member tells the others now and then: how far it holds
    /// each member's blocks, to be sent what it missed.
    #[must_use]
    pub fn says(&self) -> Vec<(NodeId, Message)> {
        let ahead = self.ahead.last();
        // It asks how the last epoch it knows of ended.
        let sits = Message::Sits(ahead.map_or_else(|| self.config.epoch(), |(epoch, _)| epoch));
        // One that closed its epoch lacks no block of it, and one that
        // awaits its state takes none.
        let blocks = self.closing.is_none() && !self.ledger.awaits();
        let holds = blocks.then(|| Message::holds(&self.core));
        let awaits = self.ledger.awaits() || ahead.is_some();
        let awaits = awaits.then_some(Message::Awaits);
        let said: Vec<Message> = holds.into_iter().chain(awaits).chain([sits]).collect();
        let to = |other: &NodeId| {
            let other = *other;
            said.clone()
                .into_iter()
                .map(move |message| (other, message))
        };
        let others: BTreeSet<NodeId> = self.others.iter().copied().collect();
        let next = ahead.into_iter();
        let next = next.flat_map(|(_, vouchers)| vouchers.committee().members());
        let next = next.filter(|other| *other != self.node() && !others.contains(other));
        let whom: Vec<NodeId> = self.others.iter().copied().chain(next).collect();
        whom.iter().flat_map(to).collect()
    }

    /// Tells the consensus of `event`, which `from` brought if a member
    /// did, and of the ledgers the member then applies, and adds what
    /// there is to do to `done`: each step is written down first.
    fn tell(
        &mut self,
        event: Event,
        from: Option<NodeId>,
        done: &mut Done,
    ) -> oleaph_wal::Result<()> {
        self.due.push_back(event);
        self.catch_up(from, done)
    }

    /// Tells the consensus of all it is due to learn, as [`Member::tell`]
    /// does. Once the member closed its epoch it tells it of nothing, so
    /// that it makes no block: what clients gave meanwhile is lost with
    /// what waited for a block of the epoch, and they give it again.
    fn catch_up(&mut self, from: Option<NodeId>, done: &mut Done) -> oleaph_wal::Result<()> {
        let mut events = std::mem::take(&mut self.due);
        while let Some(next) = events.pop_front() {
            if self.closing.is_some() {
                self.due.clear();
                return Ok(());
            }
            let step = self.core.handle(next);
            self.journal.keep(&self.core, &step)?;
            // The blocks a new one refers to, the member that sent it
            // holds.
            let wanted = step.wanted();
            let whom = wanted.first().and_then(|_| from.or_else(|| self.next()));
            if let Some(holder) = whom {
                let asks = self.asked.of(holder, wanted);
                done.sends.extend(iter::repeat(holder).zip(asks));
            }
            let epoch = self.epoch();
            let applied = self.absorb(&step, done)?;
            if self.epoch() != epoch {
                // What was left to learn was of the epoch that ended.
                events.clear();
            }
            events.extend(applied);
            events.append(&mut self.due);
        }
        Ok(())
    }

    /// Adds to `done` what `step`, which is written down, leaves to do,
    /// applies the heights it commits, and returns what the consensus
    /// is to learn of those.
    ///
    /// # Errors
    ///
    /// When the state at a checkpoint cannot be kept.
    fn absorb(&mut self, step: &Step, done: &mut Done) -> oleaph_wal::Result<Vec<Event>> {
        for block in step.made() {
            self.show(block, done)?;
        }
        done.timer = step.timer().or(done.timer);
        done.certified.learn(step.certified());
        let settled = step.certified().of(Weight::Quorum);
        if let Some(certificate) = settled {
            self.transfer.certified(certificate);
        }
        // Whoever reads the record may do so long after the epoch.
        if let Some((certificate, trail)) = settled.zip(self.trail.as_mut()) {
            let version = self.ledger.kv().version();
            trail.word(certificate, self.ledger.height(), version);
        }
        let named = self.named(step.committed());
        let mut applied = Vec::new();
        for subdag in step.committed() {
            let members = self.vouchers.committee().members();
            self.tracks.count(members, self.core.authors(subdag));
            let Some((height, time)) = subdag.height().zip(subdag.time()) else {
                continue;
            };
            if let Some(change) = self.ends(subdag, height) {
                self.close(change, done)?;
                return Ok(Vec::new());
            }
            // What it kept it commits again when it starts: the ledger
            // may hold those heights.
            if height <= self.ledger.height() {
                continue;
            }
            let (ran, ended) = self.run(subdag, time, &named)?;
            let settling = Settling {
                height,
                time,
                epoch: self.config.epoch(),
                ran,
                posted: self.ledger.take_posted(),
                kept: self.ledger.keeping(),
            };
            if let Some(trail) = &mut self.trail {
                trail.pass(settling.passed());
                trail.reach(height, self.ledger.kv().version());
            }
            done.settled.push(settling);
            // The heights the committee commits after the one that ends
            // its epoch are no heights: the next committee goes on.
            if let Some(change) = ended {
                self.close(change, done)?;
                return Ok(Vec::new());
            }
            if !named.contains(&height) {
                continue;
            }
            self.transfer.applied(height, self.ledger.outline());
            let latest = Applied::new(height, self.ledger.attested());
            applied.push(Event::Applied(Attested::new(latest, self.pinned)));
        }
        // The journal holds the blocks, and their commands ran.
        self.core.bare();
        Ok(applied)
    }

    /// Which of the heights that `subdags`, committed together, are the
    /// member names the state at: the last, and the last it pins. To
    /// hash what the others changed apart would name states no block of
    /// its says it applied. A member that catches up commits hundreds
    /// together.
    fn named(&self, subdags: &[Subdag]) -> BTreeSet<Height> {
        let reached = self.ledger.height();
        let heights = subdags
            .iter()
            .filter_map(|subdag| subdag.height().zip(subdag.time()))
            .filter(|(height, _)| height.gt(&reached));
        let mut prior = self.ledger.now();
        let mut last = None;
        let mut pinned = None;
        for (height, time) in heights {
            if Attesting::after(prior, time) == Attesting::Now {
                pinned = Some(height);
            }
            prior = time;
            last = Some(height);
        }
        last.into_iter().chain(pinned).collect()
    }

    /// Starts in the committee of the epoch of `handover`, where `base`
    /// has that committee's ledger, which is the member's own, with
    /// none of that committee's blocks; or retires, if the committee
    /// leaves it out. It settles on the state there, which `shown` shows to
    /// others: all of the epoch before goes. The key it voted with then is
    /// gone first: were it to stop here, it would find that epoch ended
    /// again, and sign nothing of it.
    fn enter(
        &mut self,
        handover: Handover,
        (base, shown): (&Base, &Message),
        done: &mut Done,
    ) -> oleaph_wal::Result<()> {
        self.eras.entered(&handover.succession())?;
        let known = handover.key(self.config.node());
        let key = self.keyring.enter(handover.epoch(), known)?;
        self.config = handover.seat(self.config.clone(), key);
        self.vouchers = self.config.vouchers().clone();
        self.core = Core::resume(self.config.clone(), base.clone(), [], []);
        self.core.tick(self.now);
        let epoch = handover.epoch();
        let seated = handover.seats(self.core.node());
        self.journal.succeed(handover.clone(), &self.core, base)?;
        self.settle(shown)?;
        self.handover = Some(handover);
        self.ahead = Ahead::default();
        self.closing = None;
        self.consents = Consents::default();
        self.tracks = Tracks::default();
        let node = self.core.node();
        let others = self.vouchers.committee().members();
        self.others = others.filter(|other| other.ne(&node)).collect();
        self.reach = Reach::default();
        self.waits = Waits::default();
        self.transfer = Transfer::default();
        self.pinned = Applied::NONE;
        self.turn = 0;
        self.asked = Asked::default();
        done.timer = None;
        done.succeeded = Some(epoch);
        self.due.clear();
        if seated {
            let said = Applied::new(self.ledger.height(), self.ledger.attested());
            let said = Event::Applied(Attested::new(said, Applied::NONE));
            self.due.extend([said, Event::Start]);
        } else {
            self.retired = Some(epoch);
        }
        Ok(())
    }

    /// Applies the commands of `subdag`, the ledger's next height, whose
    /// time is `time`, and returns each with what became of it. The state
    /// there it names if the height is one of `named`, or ends the epoch.
    /// The first height of a window it says it applied until the next.
    ///
    /// The first change among them that the committee made ends its
    /// epoch at this height: the state there is kept, whenever the
    /// last was, for the next committee starts from it.
    fn run(
        &mut self,
        subdag: &Subdag,
        time: Time,
        named: &BTreeSet<Height>,
    ) -> io::Result<(Vec<Ran>, Option<Change>)> {
        let prior = self.ledger.now();
        let commands: Vec<Cow<'_, [u8]>> = self.core.commands(subdag).collect();
        let advanced = commands.iter().map(Cow::as_ref);
        let mut settled = self.ledger.pass(time, advanced, &self.vouchers)?;
        let mut ended = None;
        let changes = commands.iter().zip(&mut settled);
        for (command, became) in changes.filter(|(_, became)| matches!(became, Settled::Change(_)))
        {
            *became = match Order::decode(command) {
                Ok(Order::Change(change)) => match self.made(&change, ended.as_ref()) {
                    Ok(made) => {
                        ended = Some(made);
                        continue;
                    }
                    Err(rejection) => Settled::Refused(rejection),
                },
                _ => Settled::Garbled,
            };
        }
        for (command, became) in commands.iter().zip(&settled) {
            if *became == Settled::Endorsed {
                self.consents.note(&self.config, command);
            }
        }
        if ended.is_none() {
            let urged = self.consents.urge(&self.config);
            self.due.extend(urged);
            let span = self.ledger.shard().epoch();
            let renewed = self.consents.renew(&self.config, span, &mut self.keyring)?;
            self.due.extend(renewed);
        }
        let ran = commands.iter().zip(settled);
        let ran = ran.map(|(command, became)| Ran {
            command: command.to_vec(),
            settled: became,
        });
        let ran: Vec<Ran> = ran.collect();
        let named = named.contains(&self.ledger.height());
        if named || ended.is_some() {
            self.ledger.name()?;
        }
        if named && Attesting::after(prior, time) == Attesting::Now {
            self.pinned = Applied::new(self.ledger.height(), self.ledger.attested());
        }
        self.gather()?;
        let saved = if self.ledger.falls() || ended.is_some() {
            let base = self.core.base(self.ledger.height());
            let base =
                base.ok_or_else(|| io::Error::other("no base at the height just committed"))?;
            let mut start = Vec::new();
            base.encode(&mut start)?;
            // The epoch after one that ended starts with no consent.
            let consents = match ended {
                Some(_) => Consents::default(),
                None => self.consents.clone(),
            };
            let before = self.saved()?;
            let snapshot = consents.snapshot(&mut self.ledger, &start)?;
            if ended.is_some() {
                // The member closes the epoch with this state next: it is
                // whole on disk before that.
                let written = self.depot.take(snapshot, None)?;
                self.kept(&written)?;
                None
            } else {
                self.depot.keep(snapshot)?;
                before
            }
        } else {
            None
        };
        self.due.extend(saved.map(Event::Saved));
        Ok((ran, ended))
    }

    /// The change that ended the epoch at `height`, that of `subdag`, if
    /// one did and that is the last the ledger holds: the member applied
    /// it, and stopped before it wrote down that it closed the epoch.
    fn ends(&self, subdag: &Subdag, height: Height) -> Option<Change> {
        if height != self.ledger.height() {
            return None;
        }
        self.core
            .commands(subdag)
            .find_map(|command| match Order::decode(&command) {
                Ok(Order::Change(change)) => self.made(&change, None).ok(),
                _ => None,
            })
    }

    /// The change that `change` certifies, if the committee can make it
    /// and no other `ended` the epoch before it.
    fn made(
        &self,
        change: &ChangeCertificate,
        ended: Option<&Change>,
    ) -> Result<Change, Rejection> {
        if ended.is_some() {
            return Err(Rejection::Ended(self.config.epoch()));
        }
        self.consent().admits(change)?;
        Ok(change.change().clone())
    }

    /// Adds to `done` the messages that show `block`, its own, to each
    /// of the others: the block with those it made before that the other
    /// is not known to hold, after the parcel it names.
    ///
    /// # Errors
    ///
    /// As [`Journal::block`].
    fn show(&mut self, block: &Block, done: &mut Done) -> oleaph_wal::Result<()> {
        let name = block.header().id();
        let apart = Message::parcel(&self.core, block);
        for other in &self.others {
            let shown = self.reach.show(&self.core, *other, name);
            let Some(blocks) = self.filled(shown)? else {
                continue;
            };
            done.sends
                .extend(apart.iter().cloned().map(|apart| (*other, apart)));
            done.sends.push((*other, blocks));
        }
        Ok(())
    }

    /// The message `reply` makes, with the blocks its consensus holds no
    /// longer whole read from its journal.
    fn filled(&self, reply: Option<Reply>) -> oleaph_wal::Result<Option<Message>> {
        let written = |id| self.journal.block(id);
        let message = reply.map(|reply| reply.message(&self.core, written));
        Ok(message.transpose()?.flatten())
    }

    /// The member it asks next for what any of the others holds: each
    /// in turn.
    fn next(&mut self) -> Option<NodeId> {
        let place = self.turn.checked_rem(self.others.len())?;
        self.turn = self.turn.wrapping_add(1);
        self.others.get(place).copied()
    }
}

/// What shows whoever sits in the epoch before that of `handover` who
/// decides now.
fn succeeded(handover: &Handover) -> Message {
    Message::Succeeded(Box::new(handover.succession()))
}

/// Where the consensus starts again at `encoded`, the state kept at
/// `state`, as the state holds it.
fn based(state: Milestone, encoded: &[u8]) -> Option<Base> {
    begins(encoded).filter(|base| base.height() == state.height())
}

/// Where the consensus starts again at `encoded`, a state its shard kept,
/// as the state holds it.
fn begins(encoded: &[u8]) -> Option<Base> {
    let mut reader = oleaph_codec::Reader::new(start(encoded).ok()?);
    let base = Base::decode(&mut reader).ok()?;
    reader.finish().ok()?;
    Some(base)
}

/// Whether a member that starts again in `epoch` had gone on to the state
/// `framed` holds, which `shown` shows to others: not if that is of a later
/// epoch, or the one that `epoch` ended with, which others handed it.
fn reached(epoch: Epoch, framed: &[u8], shown: Option<&[u8]>) -> bool {
    let is_later = begins(framed).is_some_and(|base| base.epoch() > epoch);
    let shown = shown.and_then(|shown| Message::decode(shown).ok());
    let is_next = matches!(shown, Some(Message::Succeeded(next)) if next.epoch() > epoch);
    !is_later && !is_next
}

/// `shown` as bytes.
fn written(shown: &Message) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    shown.encode(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
