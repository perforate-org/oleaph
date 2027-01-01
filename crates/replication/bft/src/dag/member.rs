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
//! consensus again. It may apply them while its consensus goes on
//! ([`Applying`]).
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

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::iter;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::Trust;
use oleaph_feed::Recorder;
use oleaph_hands::Patience;
use oleaph_shard::Shard;
use oleaph_storage::Deadline;
use oleaph_wal::Options;

use super::past::trail::Trail;
use super::past::{Passed, Trailed};
use super::picture::Picture;
use super::sync::{Arrivals, Asked, Holders, Lack, Namer, Overdue, Stash, Supply, Taken, Transfer};
use super::{
    Applied, Attested, Base, Block, BlockId, Closing, Config, Core, Event, Given, Handover,
    Journal, Lane, Laned, Lean, Message, Presence, Reach, Reply, Round, Standing, Stay, Step,
    Subdag, Wait, Waits, Weight, Words, asks,
};
use crate::checkpoint::{ChunkHash, Height, Milestone, Succession};
use crate::committee::{Change, Domain, Tenure, Vouchers};
use crate::order::callers::Callers;
use crate::order::{Addressee, Docket, Order};
use crate::rejection::Rejection;
use crate::replica::{
    Course as Checkpoints, Depot, Ledger, Logged, Posted, Settled, moment, start,
};
use crate::vertex::Section;
use crate::view::{Epoch, Time};

pub use self::apart::Applying;
use self::apart::{Applier, Audience, Nobody, Until};
pub use self::archive::Attesting;
use self::archive::{Archive, Lending, Offered, Word};
pub use self::consents::Consent;
use self::consents::Consents;
use self::eras::{Ahead, Eras, Tracks};
pub use self::eras::{Course, OWN_TURNS, Track};
pub use self::holding::Holding;
pub use self::keyring::{Keyring, Voter};
use self::posts::Posts;
pub use self::replica::{Foreseen, Hears, Host, Parting, Replica, Txn};
use self::runner::{Due, Leap, Load, Naming, Reached, Runner, Went};
pub use self::staying::CHECKED_FOR;
use self::staying::Staying;

mod apart;
mod archive;
mod consents;
mod eras;
mod holding;
mod keyring;
mod posts;
mod replica;
mod runner;
mod staying;

/// Where a member keeps the blocks it writes down, in its directory.
const BLOCKS: &str = "blocks";

/// Where it keeps the states of its ledger.
const STATES: &str = "states";

/// Where in its directory it keeps what each version changed.
const CHANGES: &str = "changes";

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
    /// Other members sent it these blocks and parcels, which came at once,
    /// in this order: it takes all of them in before it makes a block.
    Supplied(Vec<(NodeId, Supply)>),
    /// Some of the heights it applies apart from its consensus ran
    /// ([`Applying`]).
    Applied,
    /// It has waited for the leaders of a round as long as it was to.
    Expired(Round),
    /// Clients give it these commands, in this order.
    Given(Vec<Laned>),
}

impl Told {
    /// Its node gives it `command`.
    #[must_use]
    pub fn given(command: impl Into<Given>) -> Self {
        Self::Given(vec![Laned::new(Lane::Node, command)])
    }
}

/// A command a height ran, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    command: Docket,
    settled: Settled,
}

impl Ran {
    /// The command, as its client gave it.
    #[must_use]
    pub fn command(&self) -> &[u8] {
        self.command.as_bytes()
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
    ran: Arc<[Ran]>,
    posted: Vec<Posted>,
    logged: Vec<Logged>,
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

    /// The same as [`Settling::ran`], to keep.
    fn all_ran(&self) -> Arc<[Ran]> {
        Arc::clone(&self.ran)
    }

    /// What the shard's apps published there, for the node to hand to
    /// those who listen.
    #[must_use]
    pub fn posted(&self) -> &[Posted] {
        &self.posted
    }

    /// What the shard's apps logged there, for the node to keep.
    pub(crate) fn logged(&self) -> &[Logged] {
        &self.logged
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
    late: Vec<Given>,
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

    /// The commands the member was given that no block of its carries, as
    /// they waited for too long.
    #[must_use]
    pub fn late(&self) -> &[Given] {
        &self.late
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

/// What came of the heights the member learned the end of.
enum Gathered {
    /// Its epoch goes on, and the consensus is to learn of these.
    On(Vec<Event>),
    /// The last of them ended the epoch.
    Ended,
}

impl Gathered {
    /// What the consensus is to learn: that of an epoch that ended learns
    /// nothing more.
    fn events(self) -> Vec<Event> {
        match self {
            Self::On(events) => events,
            Self::Ended => Vec::new(),
        }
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
    /// Its ledger, with what goes along with it.
    holding: Holding,
    /// What applies the heights its consensus commits to that.
    applier: Applier,
    /// Where the ledger's state comes from, and when it is kept.
    course: Checkpoints,
    /// The last height it handed over to be applied, and its time.
    handed: (Height, Time),
    /// Where the ledger stood after the last height it learned the end of.
    reached: Reached,
    /// The last height it handed over whose state is kept, until it handed
    /// over what shows that to others.
    unshown: Option<Height>,
    /// The states of the ledger it hands over: the one it settled on first.
    lending: Lending,
    /// What it checks its callers' chains of delegations with.
    trust: Trust,
    vouchers: Vouchers,
    /// The other members, which its blocks go to.
    others: Vec<NodeId>,
    /// What it knows each of them to hold.
    reach: Reach,
    /// The sections of blocks to come that they sent.
    stash: Stash,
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
    /// What it lacks, and may find among what came to its node.
    overdue: Overdue,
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
    /// Whether its committee decides its epoch still.
    staying: Staying,
    /// The orders by which its committee changes itself or its shard that
    /// it offers until a height holds them.
    posts: Posts,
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
        let (course, reached) = (ledger.course(), Reached::by(&ledger));
        let (trust, keeping) = (ledger.trusted().clone(), ledger.keeping());
        let archive = Archive::new(depot, shown);
        let lending = Lending::new(archive.offered().cloned());
        let runner = Runner::new(ledger, archive, consents, config.clone());
        let holding = Holding::new(runner, Recorder::at(dir.join(CHANGES)));
        let at_once = (Applying::AtOnce, config.node());
        let applier = Applier::new(at_once, holding.clone(), Arc::new(Nobody));
        let mut member = Self {
            founded,
            others,
            core,
            journal,
            course,
            handed: (reached.applied().height(), reached.time()),
            reached,
            unshown: None,
            lending,
            trust,
            applier,
            holding,
            vouchers,
            reach,
            stash: Stash::default(),
            waits: Waits::default(),
            pinned: Applied::NONE,
            beat,
            beaten: None,
            turn: 0,
            asked: Asked::default(),
            overdue: Overdue::default(),
            due: due.into_iter().collect(),
            transfer: Transfer::new(dir.join(STATES)),
            now: Time::ZERO,
            retired,
            handover,
            ahead: Ahead::default(),
            closing,
            said: None,
            staying: Staying::default(),
            posts: Posts::default(),
            keyring,
            eras,
            tracks: Tracks::default(),
            trail: None,
            config,
        };
        // It may have stopped once it went on to the epoch, before it
        // settled on the state that starts from.
        let began = member.handover.as_ref().map(Handover::succession);
        let began = began.filter(|began| keeping == Some(began.state()));
        if let Some(began) = began {
            member.settle(Message::Succeeded(Box::new(began)))?;
        }
        Ok(member)
    }

    /// The same member, which waits at each checkpoint until the state of the one
    /// before is on disk, however long that takes: so that a simulation of it
    /// goes alike each time.
    #[must_use]
    pub fn waiting(self) -> Self {
        self.holding.wait();
        self
    }

    /// The same member, which holds the heights it applies until its node has a
    /// record of them ([`Replica::trailed`]): up to `bytes` of them, and those
    /// after the state it settled on last.
    #[must_use]
    pub fn trailing(self, bytes: u64) -> Self {
        let (height, time) = self.handed;
        Self {
            trail: Some(Trail::new(bytes, height, time)),
            ..self
        }
    }

    /// The same member, which applies the heights its consensus commits
    /// when `applying` says, and tells `audience` of each as it ran.
    fn applying(self, applying: Applying, audience: Arc<dyn Audience>) -> Self {
        let when = (applying, self.config.node());
        let applier = Applier::new(when, self.holding.clone(), audience);
        Self { applier, ..self }
    }

    /// The same member, before it is [`Member::applying`]: whoever reads what
    /// it holds waits with `patience`.
    fn read_with(self, patience: Patience) -> Self {
        let holding = self.holding.with(patience);
        Self { holding, ..self }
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
        let whole = self.lending.whole()?;
        let time = self.trail.as_ref()?.kept(whole.height())?;
        Some(Picture::new((whole.height(), time), whole.clone().parts()?))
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

    /// The ledger as far as the member applied it, to read while the member
    /// goes on.
    #[must_use]
    pub const fn holding(&self) -> &Holding {
        &self.holding
    }

    /// The height its ledger was at, as it last learned.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.applied().height()
    }

    /// The last moment that nothing its ledger is yet to run is of: every
    /// height is later than the one before, if by less than a moment.
    pub(super) const fn closed(&self) -> Deadline {
        moment(self.reached.time()).before()
    }

    /// The ledger it was at as it last learned, as its blocks say it: the
    /// height, and the attested root of the state there.
    #[must_use]
    pub const fn applied(&self) -> Applied {
        self.reached.applied()
    }

    /// The members that seem to have stopped ([`Core::silent`]).
    pub(super) fn silent(&self) -> BTreeSet<NodeId> {
        self.core.silent()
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

    /// What it checks its callers' chains of delegations with.
    pub(crate) const fn trust(&self) -> &Trust {
        &self.trust
    }

    /// The name of the shard's space, if it has one.
    pub(super) const fn name(&self) -> Option<&Arc<str>> {
        self.reached.name()
    }

    /// The chains of keys its ledger's writers sent lately.
    pub(crate) const fn callers(&self) -> &Callers {
        self.reached.callers()
    }

    /// The shard its ledger is of.
    #[must_use]
    pub fn shard(&self) -> Shard {
        self.reached.shard().clone()
    }

    /// Whom a client that believes what this member does signs an ingress for.
    #[must_use]
    pub fn addressee(&self) -> Addressee {
        Addressee::new(self.reached.shard(), &self.vouchers)
    }

    /// Where the members of the committee of its epoch are, as the
    /// change that began the epoch says, if it is not the first the
    /// member knew of.
    pub fn peers(&self) -> impl Iterator<Item = (NodeId, Peer)> + '_ {
        self.handover.iter().flat_map(Handover::peers)
    }

    /// When its epoch began, by the time that the heights tell
    /// ([`Core::opened`]).
    #[must_use]
    pub fn opened(&self) -> Option<Time> {
        self.core.opened()
    }

    /// The votes `member` gave in the epoch so far ([`Core::votes`]).
    #[must_use]
    pub fn votes(&self, member: NodeId) -> u64 {
        self.core.votes(member)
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
        let next = self.keyring.renewal(&self.config, tenure)?;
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

    /// Whether a command its node gave it waits for its next block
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
        self.course.awaits()
    }

    /// Whether it keeps up with the rounds the others make: not while
    /// it awaits a state or has many heights to apply yet, nor while it
    /// takes in blocks of rounds long past, by the blocks it was sent and
    /// what the others said they hold ([`Core::standing`]).
    #[must_use]
    pub fn standing(&self) -> Standing {
        if self.awaits() {
            return Standing::Behind;
        }
        match self.applier.standing() {
            Standing::Behind => Standing::Behind,
            Standing::Abreast => self.core.standing(self.reach.said()),
        }
    }

    /// The epoch whose committee leaves the member out, once the shard
    /// went on to it: the member does nothing from then on.
    #[must_use]
    pub const fn retired(&self) -> Option<Epoch> {
        self.retired
    }

    /// Stops the member, and returns its ledger, with every height the
    /// consensus committed applied: what its node starts it with again.
    #[must_use]
    pub fn stop(self) -> Ledger {
        let Self {
            holding, applier, ..
        } = self;
        drop(applier);
        holding.into_ledger()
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
            self.outlives(told, &mut done)?;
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
                    | Message::Portions(..)
                    | Message::Succeeded(_)
                    | Message::Asks(..)
                    | Message::Stays(_)
            )
        );
        if matches!(told, Told::Start) {
            self.inquire(&mut done)?;
        }
        if self.awaits() && !taking {
            return Ok(done);
        }
        match told {
            Told::Start if self.closing.is_some() => {
                self.leave(&mut done)?;
                self.catch_up(&Holders::default(), &mut done)?;
            }
            Told::Start => {
                self.tell(Event::Start, &mut done)?;
                // Nobody is to read of a state older than the one it had when
                // it stopped: with a few that start again at once, more than
                // may lie would tell of it alike.
                self.collect(Until::All, &mut done)?;
            }
            Told::Applied => self.collect(Until::Told, &mut done)?,
            Told::Expired(round) => self.tell(Event::Expired(round), &mut done)?,
            Told::Given(commands) => self.given(commands, &mut done)?,
            Told::Heard(from, Message::Post(order)) => self.hear(from, &order, &mut done)?,
            Told::Heard(from, Message::Blocks(blocks)) => {
                self.take_in(vec![(from, Supply::Blocks(blocks))], &mut done)?;
            }
            Told::Heard(from, Message::Parcel(parcel)) => {
                self.take_in(vec![(from, Supply::Parcel(parcel))], &mut done)?;
            }
            Told::Heard(from, Message::Section(section)) => {
                self.take_in(vec![(from, Supply::Section(section))], &mut done)?;
            }
            Told::Heard(from, Message::Lean(lean)) => {
                self.take_in(vec![(from, Supply::Lean(lean))], &mut done)?;
            }
            Told::Supplied(brought) => self.take_in(brought, &mut done)?,
            Told::Heard(
                from,
                asked @ (Message::Want(_)
                | Message::Round(..)
                | Message::All(_)
                | Message::Holds(..)
                | Message::More(..)
                | Message::Need(_)),
            ) => {
                let shown = self.shows(&asked);
                done.sends.extend(shown.map(|shown| (from, shown)));
                let answer = self.reach.answers(&self.core, from, &asked);
                let answer = self.filled(answer)?;
                done.sends.extend(answer.map(|answer| (from, answer)));
            }
            Told::Heard(from, Message::Part(height, part)) => {
                let answer = self.lending.part(height, part, now);
                done.sends.extend(answer.map(|answer| (from, answer)));
            }
            Told::Heard(
                _,
                heard @ (Message::State(_)
                | Message::Manifest(..)
                | Message::Chunk(..)
                | Message::Portions(..)),
            ) => {
                self.hand_over(heard, now, &mut done)?;
            }
            Told::Heard(from, Message::Awaits) => {
                let state = self.shown();
                done.sends.extend(state.map(|state| (from, state)));
            }
            Told::Heard(from, Message::Sits(epoch)) => {
                done.shows((from, self.ended(epoch)?));
            }
            Told::Heard(from, Message::Succeeded(succession)) => {
                self.learn(from, &succession, &mut done)?;
            }
            Told::Heard(from, Message::Asks(epoch, nonce)) => {
                self.staying.asked(from, epoch, nonce);
                self.assure(from, epoch, &mut done);
            }
            Told::Heard(from, Message::Stays(stay)) => self.assured(from, &stay, &mut done)?,
        }
        self.chase(&mut done);
        Ok(done)
    }

    /// Answers those that ask whether its committee decides still, and asks
    /// `from`, which asks so of `epoch`, for its answer too if that lacks.
    fn assure(&mut self, from: NodeId, epoch: Epoch, done: &mut Done) {
        done.sends.extend(self.staying.answers(&self.config));
        let own = self.epoch();
        if epoch == own && self.others.contains(&from) {
            done.sends.extend(self.staying.returning(own, from));
        }
    }

    /// Learns of the `commands` its node gave it: to put them in its blocks,
    /// and to offer those of the committee until a height holds them.
    fn given(&mut self, commands: Vec<Laned>, done: &mut Done) -> oleaph_wal::Result<()> {
        let offers = self.offers(commands.iter().filter_map(Laned::of_committee));
        self.due.extend(offers);
        self.tell(Event::Given(commands), done)
    }

    /// Learns of the `order` sent by `from`, its own, to offer it too until a
    /// height holds it: not once its epoch ended.
    fn hear(&mut self, from: NodeId, order: &[u8], done: &mut Done) -> oleaph_wal::Result<()> {
        let posts = &mut self.posts;
        let news = |consent: Consent<'_>| posts.hear(from, order, consent);
        if self.closing.is_none() && self.holding.consent(news) {
            self.tell(self.posts.offers(), done)?;
        }
        Ok(())
    }

    /// Learns `heard`, of a state that another holds, at `now`: asks for what
    /// it lacks of that, or moves on to it.
    fn hand_over(&mut self, heard: Message, now: Time, done: &mut Done) -> oleaph_wal::Result<()> {
        if self.needs_none() {
            return Ok(());
        }
        // The state it takes goes on from the last height it
        // committed.
        let learned = self.gather(Until::All, done)?.events();
        self.due.extend(learned);
        let naming = self.naming();
        let transfer = &mut self.transfer;
        let asks = self.holding.look(|runner| {
            let ledger = runner.ledger();
            let own = (|hash: &ChunkHash| runner.archive().held(hash), ledger);
            // Once its epoch ended, the committee of the next names
            // the state to take, and holds it.
            transfer.hear(heard, (ledger.height(), &*naming), own)
        });
        done.sends.extend(asks);
        self.take(now, done)
    }

    /// What a retired member does about `told`: it shows who decides now, and
    /// hands over the state it left them with, for none of them may have it.
    fn outlives(&mut self, told: Told, done: &mut Done) -> io::Result<()> {
        let shown = match told {
            Told::Heard(from, Message::Sits(epoch)) => (from, self.ended(epoch)?),
            Told::Heard(from, Message::Succeeded(told)) => (from, self.whole(&told)?),
            Told::Heard(from, Message::Awaits) => (from, self.shown().into_iter().collect()),
            Told::Heard(from, Message::Part(height, part)) => {
                let part = self.lending.part(height, part, self.now);
                (from, part.into_iter().collect())
            }
            Told::Start
            | Told::Applied
            | Told::Expired(_)
            | Told::Given(_)
            | Told::Supplied(_)
            | Told::Heard(..) => {
                return Ok(());
            }
        };
        done.shows(shown);
        Ok(())
    }

    /// What shows the state the member settled on, if it did.
    fn shown(&self) -> Option<Message> {
        self.lending.shown_after(None)
    }

    /// Asks the others of its committee whether they went on, and answers
    /// what they asked.
    ///
    /// # Errors
    ///
    /// When there is no randomness to ask with.
    fn inquire(&mut self, done: &mut Done) -> io::Result<()> {
        if self.staying.is_due(self.now) {
            let nonce = self.keyring.nonce()?;
            self.staying.ask(&self.config, nonce, self.now);
        }
        let asks = self.staying.asking(self.epoch(), &self.others);
        done.sends.extend(asks);
        done.sends.extend(self.staying.answers(&self.config));
        Ok(())
    }

    /// Learns that `from` said `stay`. Once it knows that its committee
    /// decides still, it takes in what it held back until then, and says how
    /// far it holds blocks: what it dropped comes again.
    fn assured(&mut self, from: NodeId, stay: &Stay, done: &mut Done) -> oleaph_wal::Result<()> {
        let checked = self.staying.is_checked(self.now);
        self.staying.hear(&self.config, from, stay);
        if checked || !self.staying.is_checked(self.now) {
            return Ok(());
        }
        let held = self.staying.release();
        if self.closing.is_none() && !self.awaits() {
            self.take_in(held, done)?;
            done.sends.extend(self.says());
        }
        Ok(())
    }

    /// Learns of all that was `brought`, each by the member it is with: once
    /// it knows that its committee decides still.
    fn take_in(
        &mut self,
        brought: Vec<(NodeId, Supply)>,
        done: &mut Done,
    ) -> oleaph_wal::Result<()> {
        if !self.staying.is_checked(self.now) {
            self.staying.hold(brought);
            return Ok(());
        }
        let mut holders = Holders::default();
        let mut shown = Vec::new();
        for (from, load) in brought {
            let blocks = match load {
                Supply::Blocks(blocks) => blocks,
                Supply::Section(section) => {
                    self.stash.keep(&self.others, from, section);
                    continue;
                }
                Supply::Lean(lean) => {
                    holders.note(from, lean.vertex());
                    shown.push((from, lean.vertex().clone()));
                    done.sends.extend(self.complete(from, *lean));
                    continue;
                }
                Supply::Parcel(parcel) => {
                    self.due.push_back(Event::Delivered(from, parcel));
                    continue;
                }
            };
            self.reach.sent(from, &blocks);
            for block in &blocks {
                holders.note(from, block.vertex());
                shown.push((from, block.vertex().clone()));
            }
            // One the consensus took in tells it nothing, and a member that
            // is behind is sent many of those.
            let new = |block: &Block| self.core.vertex(block.header().id()).is_none();
            let new = blocks.into_iter().filter(new);
            self.due
                .extend(new.map(|block| Event::Received(Box::new(block))));
        }
        self.catch_up(&holders, done)?;
        let due = self.now.after(self.beat);
        for (from, vertex) in shown {
            self.reach.heard(&self.core, from, &vertex);
            self.waits.heard(from, vertex.header(), due);
        }
        done.sends.extend(self.reach.onward(&self.core));
        Ok(())
    }

    /// Has the consensus learn of the block that `from` showed as `lean`, or
    /// asks for it whole if some of it did not come.
    fn complete(&mut self, from: NodeId, lean: Lean) -> Vec<(NodeId, Message)> {
        let name = lean.header().id();
        if self.core.knows(name) {
            return Vec::new();
        }
        if let Some(block) = self.stash.whole(from, lean) {
            self.due.push_back(Event::Received(Box::new(block)));
            return Vec::new();
        }
        let asks = self.asked.of(from, &BTreeSet::from([name]));
        asks.into_iter().map(|ask| (from, ask)).collect()
    }

    /// The committees on whose word it takes a state: its own, then
    /// that of the last epoch it was shown the shard went on to.
    fn naming(&self) -> Vec<Namer> {
        let node = self.core.node();
        let named = iter::once(&self.vouchers).chain(self.ahead.last());
        let named = named.map(|vouchers| Namer::new(vouchers.clone(), node));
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
                let ledger = self.holding.ledger();
                let own = (self.handed.0, &*ledger);
                let sends = self.transfer.follow(next, succession, own);
                drop(ledger);
                done.sends.extend(sends);
            }
            return Ok(());
        };
        closing.hear(&self.config, succession);
        if !succession.covers(closing.succession()) {
            let shown = Message::Succeeded(Box::new(closing.succession().clone()));
            done.sends.push((from, shown));
        }
        self.go_on(done)?;
        self.catch_up(&Holders::default(), done)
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
        let ended = self.core.base(self.height());
        let ended =
            ended.ok_or_else(|| io::Error::other("no base at the height just committed"))?;
        let state = self.holding.ledger().keeping();
        let state = state.filter(|state| state.height() == self.height());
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
        // The epoch after one that ended starts with no consent.
        let starts = (&opening, Consents::default(), &shown);
        self.enter(handover, starts, done)?;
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
        let state = began.and_then(|began| self.lending.shown_after(Some(began.height())));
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
        let Message::Holds(_, held) = asked else {
            return None;
        };
        let last = held.values().copied().max().unwrap_or(Round::FIRST);
        if !self.core.left(last) {
            return None;
        }
        self.shown()
    }

    /// Whether it needs no state of the others for now: the blocks they send
    /// bring it on. A state would only bring it to where they do soon, and to
    /// look what it has of it holds up what it does with them.
    fn needs_none(&self) -> bool {
        !self.awaits() && self.ahead.last().is_none() && self.waits.is_brought_on(&self.core)
    }

    /// What to ask for again of the state it takes, if it takes one.
    fn take_on(&mut self) -> Vec<(NodeId, Message)> {
        self.transfer.reached(self.handed.0);
        if self.needs_none() {
            return Vec::new();
        }
        let ledger = self.holding.ledger();
        self.transfer.beat(&*ledger)
    }

    /// Moves on to the state it takes from the others, once it has
    /// every part of it, and starts again there at `now`.
    ///
    /// # Errors
    ///
    /// When the state or the journal cannot be written.
    fn take(&mut self, now: Time, done: &mut Done) -> oleaph_wal::Result<()> {
        let ledger = self.holding.ledger();
        let taken = self.transfer.taken(&*ledger);
        drop(ledger);
        let Some(taken) = taken else {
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
        let consents = Consents::kept(haul.framed());
        self.holding.enter(self.config.clone(), consents);
        let _held = self.holding.consent(|consent| self.posts.settle(consent));
        self.core.leap(base.clone());
        self.core.tick(now);
        self.journal.rebase(&self.core, &base)?;
        self.settle(taken.shown().clone())?;
        self.pinned = Applied::NONE;
        self.waits = Waits::leapt();
        self.due.clear();
        self.due
            .push_back(Event::Applied(Attested::new(self.applied(), Applied::NONE)));
        self.due.push_back(self.posts.offers());
        if let Some(trail) = &mut self.trail {
            trail.leap(state.height(), self.reached.time());
        }
        done.leapt = Some(state.height());
        done.sends.extend(self.resumes());
        Ok(())
    }

    /// Hands over `offered`, the state it settled on, from now on: to whoever
    /// lags, and to the record of the shard.
    fn lend(&mut self, offered: Option<Offered>) {
        self.lending.settle(offered, self.now);
        if let Some((trail, whole)) = self.trail.as_mut().zip(self.lending.whole()) {
            trail.settle(whole.height());
        }
    }

    /// Moves the ledger on to the state `taken`, and keeps it: nothing it
    /// handed over is yet to be applied. Says whether it did: it stays as it
    /// is when that is not the state named, or no further than its own. It
    /// settles on the state once it wrote down that it starts again there.
    fn leap(&mut self, taken: &Taken) -> io::Result<bool> {
        let (leap, reached) = self.holding.leap(taken)?;
        self.lend(self.holding.offered());
        if let Leap::Stayed(saved) = leap {
            let passed = self.lending.passes(saved);
            self.due.extend(passed.map(Event::Saved));
            return Ok(false);
        }
        self.course = self.holding.ledger().course();
        self.handed = (reached.applied().height(), reached.time());
        self.unshown = None;
        self.applier.restart(self.handed.0);
        self.reached = reached;
        Ok(true)
    }

    /// Settles on the newest state it has, which `shown` shows to others:
    /// nothing it handed over is yet to be applied.
    fn settle(&mut self, shown: Message) -> io::Result<()> {
        self.holding.settle(shown)?;
        self.lend(self.holding.offered());
        Ok(())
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
        // What the committee consented to up to the state.
        let consents = Consents::kept(taken.haul().framed());
        self.enter(handover, (&start, consents, taken.shown()), done)?;
        if let Some(trail) = &mut self.trail {
            trail.leap(state.height(), self.reached.time());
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
        self.lending.look(now);
        self.due.extend(self.lending.passes(None).map(Event::Saved));
        let stood = self.beaten.replace(now);
        if stood.is_some_and(|last| last.after(self.beat.saturating_mul(STILL)).lt(&now)) {
            // The next beat asks, however late it is.
            self.beaten = None;
            return Ok(done);
        }
        self.staying.beat();
        self.inquire(&mut done)?;
        if self.awaits() {
            let parts = self.take_on();
            done.sends.extend(parts);
            done.sends.extend(self.says());
            return Ok(done);
        }
        if self.closing.is_some() {
            // Whoever knows better how the epoch ended says so.
            done.sends.extend(self.says());
            return Ok(done);
        }
        // What no height holds yet for want of a block of its own in time
        // the others offer as well.
        for order in self.posts.beat(self.config.node()) {
            let others = self.others.iter();
            let shown = others.map(|other| (*other, Message::Post(order.clone())));
            done.sends.extend(shown);
        }
        // Starting is looking at all that waits: it names what lacks.
        let step = self.core.handle(Event::Start);
        self.journal.keep(&self.core, &step)?;
        self.asked.beat();
        for name in self.waits.to_ask(&self.core, step.wanted()) {
            self.overdue.note(Lack::Named(name), None);
        }
        let again = asks(&step, []).into_iter();
        let again = again.filter_map(|(whom, ask)| Some((whom?, ask)));
        done.sends.extend(again);
        for (author, round) in self.waits.late(&self.core, now, now.after(self.beat)) {
            self.overdue.note(Lack::Made(author, round), Some(author));
        }
        // Its own blocks may have brought it as far as the state it
        // takes; else it asks again for the parts that did not come.
        let parts = self.take_on();
        done.sends.extend(parts);
        self.send_ahead(step.laden(), &mut done);
        let applied = self.absorb(&step, &mut done)?;
        self.send_ahead(step.sealed(), &mut done);
        self.due.extend(applied);
        self.catch_up(&Holders::default(), &mut done)?;
        done.sends.extend(self.sits());
        self.overdue.note(Lack::Any, None);
        self.chase(&mut done);
        Ok(done)
    }

    /// What its node counts all that others send it with.
    pub(super) fn arrivals(&self) -> Arc<Arrivals> {
        self.overdue.arrivals()
    }

    /// Asks for what it lacks, once that is not among what came to its node
    /// and waits to be taken in ([`Overdue`]).
    fn chase(&mut self, done: &mut Done) {
        let mut asked: BTreeMap<Option<NodeId>, BTreeSet<BlockId>> = BTreeMap::new();
        for (lack, holder) in self.overdue.due() {
            match lack {
                Lack::Any => done.sends.extend(self.to_others(self.holds())),
                Lack::Made(author, round) => {
                    let ask = (author, Message::Round(author, round));
                    let lacks = self.core.absent(round).any(|absent| absent == author);
                    done.sends.extend(lacks.then_some(ask));
                }
                // It came, and waits for others itself.
                Lack::Named(name) if self.core.knows(name) => {}
                Lack::Named(name) => {
                    let _new = asked.entry(holder).or_default().insert(name);
                }
            }
        }
        for (holder, names) in asked {
            if let Some(whom) = holder.or_else(|| self.next()) {
                let asks = self.asked.of(whom, &names);
                done.sends.extend(iter::repeat(whom).zip(asks));
            }
        }
    }

    /// What the member tells the others now and then: how far it holds
    /// each member's blocks, to be sent what it missed.
    #[must_use]
    pub fn says(&self) -> Vec<(NodeId, Message)> {
        let mut says = self.to_others(self.holds());
        says.extend(self.sits());
        says
    }

    /// What it tells the others as it starts again at a state of its epoch
    /// that it took: it asks for the blocks after that.
    fn resumes(&self) -> Vec<(NodeId, Message)> {
        let more = self.takes_blocks().then(|| Message::more(&self.core));
        let mut says = self.to_others(more);
        says.extend(self.sits());
        says
    }

    /// How far it holds blocks, if it is to be sent those it lacks.
    fn holds(&self) -> Option<Message> {
        self.takes_blocks().then(|| Message::holds(&self.core))
    }

    /// Whether it is to be sent the blocks it lacks.
    fn takes_blocks(&self) -> bool {
        // One that closed its epoch lacks no block of it, and one that
        // awaits its state, or the word that its committee decides still,
        // takes none.
        let checked = self.staying.is_checked(self.now);
        let blocks = self.closing.is_none() && !self.awaits() && checked;
        blocks && !self.waits.takes_in(&self.core)
    }

    /// Asks how the last epoch it knows of ended, and for the state it
    /// awaits.
    fn sits(&self) -> Vec<(NodeId, Message)> {
        let ahead = self.ahead.last();
        let sits = Message::Sits(ahead.unwrap_or(&self.vouchers).epoch());
        let awaits = self.awaits() || ahead.is_some();
        let awaits = awaits.then_some(Message::Awaits);
        self.to_others(awaits.into_iter().chain([sits]))
    }

    /// Each of `said` to every other member of its committee, and of the
    /// last it knows of.
    fn to_others(&self, said: impl IntoIterator<Item = Message>) -> Vec<(NodeId, Message)> {
        let ahead = self.ahead.last();
        let said: Vec<Message> = said.into_iter().collect();
        let to = |other: &NodeId| {
            let other = *other;
            said.clone()
                .into_iter()
                .map(move |message| (other, message))
        };
        let others: BTreeSet<NodeId> = self.others.iter().copied().collect();
        let next = ahead.into_iter();
        let next = next.flat_map(|vouchers| vouchers.committee().members());
        let next = next.filter(|other| *other != self.node() && !others.contains(other));
        let whom: Vec<NodeId> = self.others.iter().copied().chain(next).collect();
        whom.iter().flat_map(to).collect()
    }

    /// Tells the consensus of `event`, and of the ledgers the member then
    /// applies, and adds what there is to do to `done`: each step is
    /// written down first.
    fn tell(&mut self, event: Event, done: &mut Done) -> oleaph_wal::Result<()> {
        self.due.push_back(event);
        self.catch_up(&Holders::default(), done)
    }

    /// Tells the consensus of all it is due to learn, at once, as
    /// [`Member::tell`] does, and asks `holders` for the blocks it lacks.
    /// Once the member closed its epoch it tells it of nothing, so that it
    /// makes no block: what clients gave meanwhile is lost with what waited
    /// for a block of the epoch, and they give it again.
    fn catch_up(&mut self, holders: &Holders, done: &mut Done) -> oleaph_wal::Result<()> {
        let mut events = std::mem::take(&mut self.due);
        loop {
            if events.is_empty() {
                events.extend(self.applier.turned().map(Event::Makes));
            }
            let learned = std::mem::take(&mut events);
            if learned.is_empty() {
                break;
            }
            if self.closing.is_some() {
                self.due.clear();
                return Ok(());
            }
            let step = self.core.handle_all(learned);
            self.journal.keep(&self.core, &step)?;
            self.send_ahead(step.laden(), done);
            for name in self.waits.to_ask(&self.core, step.wanted()) {
                self.overdue.note(Lack::Named(name), holders.of(name));
            }
            self.overdue.found(step.taken());
            events.extend(self.absorb(&step, done)?);
            self.send_ahead(step.sealed(), done);
            events.append(&mut self.due);
        }
        self.foretell();
        Ok(())
    }

    /// Adds `sections` to what `done` sends, each to every other member.
    fn send_ahead(&self, sections: &[Section], done: &mut Done) {
        for section in sections {
            let whom = self.others.iter().copied();
            let sent = whom.map(|other| (other, Message::Section(section.clone())));
            done.sends.extend(sent);
        }
    }

    /// Learns what became of the heights it handed over, waiting for them as
    /// `until` says, and tells the consensus.
    fn collect(&mut self, until: Until, done: &mut Done) -> oleaph_wal::Result<()> {
        let learned = self.gather(until, done)?.events();
        self.due.extend(learned);
        self.catch_up(&Holders::default(), done)
    }

    /// Has the heights it is likely to commit next run before it does, while
    /// they take long.
    fn foretell(&mut self) {
        if !self.applier.foretells() {
            return;
        }
        let Self { core, applier, .. } = self;
        let leaders = core.leaders();
        let foresee = |held: &[_]| core.foreseen(held);
        applier.foretell(self.handed.0, (leaders, foresee), |subdag| {
            let at = subdag.height().zip(subdag.time())?;
            let commands = core.commands(subdag);
            Some(Load::new(at, commands))
        });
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
        done.late.extend_from_slice(step.late());
        done.timer = step.timer().or(done.timer);
        done.certified.learn(step.certified());
        let settled = step.certified().of(Weight::Quorum);
        if let Some(certificate) = settled {
            self.transfer.certified(certificate);
        }
        // Whoever reads the record may do so long after the epoch.
        if let Some((certificate, trail)) = settled.zip(self.trail.as_mut()) {
            trail.word(
                certificate,
                self.reached.applied().height(),
                self.reached.version(),
            );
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
            if height <= self.handed.0 {
                continue;
            }
            self.handed = (height, time);
            let commands = self.core.commands(subdag);
            let load = Load::new((height, time), commands);
            let changes = load.changes();
            let due = Due::new(load, named(height));
            let based = changes || self.course.falls(height);
            let base = based.then(|| self.core.base(height)).flatten();
            let due = due.from(base).with(self.word());
            if self.course.falls(height) {
                self.unshown = Some(height);
            }
            self.applier.hand(due)?;
            // A change of the committee may end the epoch: the consensus
            // learns whether it does before it goes on.
            if changes {
                match self.gather(Until::All, done)? {
                    Gathered::On(events) => applied.extend(events),
                    // The heights the committee commits after that are no
                    // heights: the next committee goes on.
                    Gathered::Ended => return Ok(Vec::new()),
                }
            }
        }
        applied.extend(self.gather(Until::Committed, done)?.events());
        // The journal holds the blocks, and whatever applies their commands
        // has those.
        self.core.bare();
        Ok(applied)
    }

    /// What shows the last state kept to others, once a quorum's word for
    /// that came: it hands that over once.
    fn word(&mut self) -> Option<Word> {
        let height = self.unshown?;
        let shown = self.transfer.shows(height)?;
        self.unshown = None;
        Some((height, shown))
    }

    /// Adds to `done` what became of the heights that were applied since it
    /// last did, waiting for more as `until` says, up to the one that ends its
    /// epoch.
    ///
    /// # Errors
    ///
    /// When a height could not be applied, or its state not be kept.
    fn gather(&mut self, until: Until, done: &mut Done) -> io::Result<Gathered> {
        let mut events = Vec::new();
        while let Some(executed) = self.applier.next(until)? {
            let (settling, reached, offered, went) = executed.parts();
            let height = settling.height();
            if let Some(trail) = &mut self.trail {
                trail.pass(settling.passed());
                trail.reach(height, reached.version());
            }
            done.settled.push(settling);
            self.reached = reached;
            if offered.is_some() {
                self.lend(offered);
            }
            let (named, saved, urges, renews) = match went {
                Went::On {
                    named,
                    saved,
                    urges,
                    renews,
                } => (named, saved, urges, renews),
                Went::Ended(change) => {
                    self.close(change, done).map_err(io::Error::other)?;
                    return Ok(Gathered::Ended);
                }
            };
            if let Some((naming, outline)) = named.map(|named| *named) {
                self.transfer.applied(height, outline);
                let latest = self.applied();
                self.pinned = match naming {
                    Naming::Pinned => latest,
                    Naming::Latest | Naming::Unnamed => self.pinned,
                };
                events.push(Event::Applied(Attested::new(latest, self.pinned)));
            }
            events.extend(self.lending.passes(saved).map(Event::Saved));
            let mut given = Vec::from_iter(urges);
            for tenure in renews {
                let next = self.keyring.renewal(&self.config, tenure)?;
                let order = next.map(|next| Order::Next(next).encode());
                given.extend(order.and_then(|order| Given::new(order).ok()));
            }
            events.extend(self.offers(&given));
            events.extend(given.into_iter().map(Event::given));
            let posts = &mut self.posts;
            if !posts.is_empty() && self.holding.consent(|consent| posts.settle(consent)) {
                events.push(posts.offers());
            }
        }
        Ok(Gathered::On(events))
    }

    /// What its consensus is to offer now that the member was `given` these
    /// orders by which the committee changes itself or its shard, if any.
    fn offers<'given>(&mut self, given: impl IntoIterator<Item = &'given Given>) -> Option<Event> {
        let mut given = given.into_iter().peekable();
        let _any = given.peek()?;
        let posts = &mut self.posts;
        self.holding
            .consent(|consent| given.for_each(|given| posts.give(given, consent)));
        Some(posts.offers())
    }

    /// How it names the state at each of the heights that `subdags`,
    /// committed together, are: the last, and the last it pins. To
    /// hash what the others changed apart would name states no block of
    /// its says it applied. A member that catches up commits hundreds
    /// together.
    fn named(&self, subdags: &[Subdag]) -> impl Fn(Height) -> Naming + use<> {
        let (reached, mut prior) = self.handed;
        let heights = subdags
            .iter()
            .filter_map(|subdag| subdag.height().zip(subdag.time()))
            .filter(|(height, _)| height.gt(&reached));
        let mut last = None;
        let mut pinned = None;
        for (height, time) in heights {
            if Attesting::after(prior, time) == Attesting::Now {
                pinned = Some(height);
            }
            prior = time;
            last = Some(height);
        }
        move |height| Naming::of(height, last, pinned)
    }

    /// Starts in the committee of the epoch of `handover`, where `base`
    /// has that committee's ledger, which is the member's own, with
    /// none of that committee's blocks and what it consented to by then;
    /// or retires, if the committee leaves it out. It settles on the state
    /// there, which `shown` shows to others: all of the epoch before goes.
    /// The key it voted with then is gone first: were it to stop here, it
    /// would find that epoch ended again, and sign nothing of it.
    fn enter(
        &mut self,
        handover: Handover,
        (base, consents, shown): (&Base, Consents, &Message),
        done: &mut Done,
    ) -> oleaph_wal::Result<()> {
        self.eras.entered(&handover.succession())?;
        let known = handover.key(self.config.node());
        let key = self.keyring.enter(handover.epoch(), known)?;
        self.config = handover.seat(self.config.clone(), key);
        self.holding.enter(self.config.clone(), consents);
        self.applier.restart(self.handed.0);
        self.vouchers = self.config.vouchers().clone();
        self.core = Core::resume(self.config.clone(), base.clone(), [], []);
        self.core.tick(self.now);
        let epoch = handover.epoch();
        let seated = handover.seats(self.core.node());
        self.journal.succeed(handover.clone(), &self.core, base)?;
        self.settle(shown.clone())?;
        self.handover = Some(handover);
        self.ahead = Ahead::default();
        self.closing = None;
        self.tracks = Tracks::default();
        let node = self.core.node();
        let others = self.vouchers.committee().members();
        self.others = others.filter(|other| other.ne(&node)).collect();
        self.stash.only(&self.others);
        self.reach = Reach::default();
        self.waits = Waits::default();
        self.transfer = self.transfer.afresh();
        self.pinned = Applied::NONE;
        self.turn = 0;
        self.asked = Asked::default();
        done.timer = None;
        done.succeeded = Some(epoch);
        self.due.clear();
        self.staying.enter();
        self.posts = Posts::default();
        if seated {
            self.inquire(done)?;
            let said = Event::Applied(Attested::new(self.applied(), Applied::NONE));
            self.due.extend([said, Event::Start]);
        } else {
            self.retired = Some(epoch);
        }
        Ok(())
    }

    /// The change that ended the epoch at `height`, that of `subdag`, if
    /// one did and that is the last the ledger holds: the member applied
    /// it, and stopped before it wrote down that it closed the epoch.
    fn ends(&self, subdag: &Subdag, height: Height) -> Option<Change> {
        if height != self.height() {
            return None;
        }
        self.core
            .commands(subdag)
            .find_map(|command| match Order::decode(command.as_bytes()) {
                Ok(Order::Change(change)) => {
                    let admits = self.holding.consent(|consent| consent.admits(&change));
                    admits.ok().map(|()| change.change().clone())
                }
                _ => None,
            })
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
            let Some(shown) = shown else {
                continue;
            };
            let (before, last) = shown.lean(&self.core, name);
            let before = self.filled(before)?;
            let news = apart.iter().cloned().chain(before).chain(last);
            done.sends.extend(news.map(|news| (*other, news)));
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

#[cfg(test)]
mod tests;
