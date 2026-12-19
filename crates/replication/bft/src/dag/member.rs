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
//! Members apply at their own pace, and the last ledger one applied
//! another may have passed without a block to say so. So each also says
//! it applied the ledger at a height all pick alike, the first of each
//! [`Attesting::WINDOW`] of the ledger's time, until the next: more
//! than `f` say the same, and that ledger is certified.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::iter;
use std::path::PathBuf;
use std::time::Duration;

use oleaph_consensus::{NodeId, Peer};
use oleaph_shard::{Ceiling, Shard, Split};
use oleaph_storage::KvState;
use oleaph_storage::Sure as _;
use oleaph_wal::Options;

use super::sync::{Namer, Transfer};
use super::{
    Applied, Attested, Base, Block, Certificate, Command, Config, Core, Event, Handover, Journal,
    Message, Parcel, Reach, Round, Scores, Step, Subdag, Wait, Waits, asks,
};
use crate::attest::Attesting;
use crate::checkpoint::{Height, Milestone, Part, Succession};
use crate::committee::{ChangeCertificate, Vouchers};
use crate::order::{IngressId, Order};
use crate::rejection::Rejection;
use crate::replica::{
    Claim as Shown, Depot, Ledger, Listed, Lookup, Proof, Settled, Terms, Unlisted, start,
};
use crate::view::{Epoch, Time};

pub use self::consents::Consent;
use self::consents::Consents;
use self::eras::{Eras, Tracks};
pub use self::eras::{OWN_TURNS, Track};
pub use self::replica::{Host, Replica, Txn};

mod consents;
mod eras;
mod replica;

/// Where a member keeps the blocks it writes down, in its directory.
const BLOCKS: &str = "blocks";

/// Where it keeps the states of its ledger.
const STATES: &str = "states";

/// Where it keeps how the epochs it sat in began.
const ERAS: &str = "eras";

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
    /// A client gives it a command.
    Submitted(Command),
    /// A client gives it commands too long to travel with a block.
    Consigned(Parcel),
    /// The tree over its ledger's state grew, apart from it, for a
    /// height it applied.
    Grew,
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

/// What a member's node is to do about what the member was told.
#[derive(Debug, Default)]
pub struct Done {
    sends: Vec<(NodeId, Message)>,
    settled: Vec<(Height, Vec<Ran>)>,
    timer: Option<Wait>,
    certified: Option<Certificate>,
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

    /// The heights the ledger went on to, with each command that ran
    /// there and what became of it, in the order the commands ran.
    #[must_use]
    pub fn settled(&self) -> &[(Height, Vec<Ran>)] {
        &self.settled
    }

    /// How long to wait for the leaders of a round, when the member
    /// begins to: a wait that runs for that round already runs on.
    #[must_use]
    pub const fn timer(&self) -> Option<Wait> {
        self.timer
    }

    /// The highest ledger enough members say they applied, when the
    /// member learned of a higher one.
    #[must_use]
    pub const fn certified(&self) -> Option<&Certificate> {
        self.certified.as_ref()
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
}

/// A member of a committee: its consensus, its journal and its ledger.
#[derive(Debug)]
pub struct Member {
    /// Who it is, in the committee of the epoch it sits in.
    config: Config,
    core: Core,
    journal: Journal,
    ledger: Ledger,
    /// The states of the ledger it keeps at checkpoints.
    depot: Depot,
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
    /// The heights it is to pin once their trees grew.
    pinning: BTreeSet<Height>,
    /// The last height whose tree grew, with the attested root there:
    /// the ledger it says it applied.
    grown: Applied,
    /// How long an answer takes to come at most, as far as it knows.
    beat: Duration,
    /// Which of the others it asks next for what any of them holds.
    turn: usize,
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
    /// The change that ended the epoch it sits in, as a member of the
    /// next showed it: it takes the state that committee names.
    ahead: Option<ChangeCertificate>,
    /// What the heights of its epoch hold of the members' consent to a
    /// change of the committee, and to a split of the shard.
    consents: Consents,
    /// How the epochs it sat in began.
    eras: Eras,
    /// How each member keeps up in the sub-DAGs of its epoch.
    tracks: Tracks,
}

impl Member {
    /// The member of `config` that keeps what it writes down in `dir`,
    /// which it creates when there is none, with `ledger`, the state
    /// before the first height or one the member's node kept: it starts
    /// again with the blocks it wrote down, and with the state it kept
    /// at its last checkpoint. It asks again for what does not come
    /// within `beat`.
    ///
    /// # Errors
    ///
    /// As [`Journal::open`], or when the state it kept cannot be read.
    pub fn open(
        dir: impl Into<PathBuf>,
        options: Options,
        config: Config,
        ledger: Ledger,
        beat: Duration,
    ) -> oleaph_wal::Result<Self> {
        let dir = dir.into();
        let mut depot = Depot::open(dir.join(STATES))?;
        let (ledger, consents) = match depot.newest()? {
            Some((height, state)) => (ledger.resume(height, &state)?, Consents::kept(&state)),
            None => (ledger, Consents::default()),
        };
        let eras = Eras::open(dir.join(ERAS))?;
        let (journal, kept) = Journal::open(dir.join(BLOCKS), options)?;
        // The consensus learns of the ledger it starts again with: it
        // may commit no height again that would tell it.
        let said = Applied::new(ledger.height(), ledger.attested());
        let due = (ledger.height() > Height::ZERO)
            .then(|| Event::Applied(Attested::new(said, Applied::NONE)));
        // The epoch it sat in when it stopped is the one it sits in.
        let config = match kept.handover() {
            Some(handover) => handover.seat(config),
            None => config,
        };
        let vouchers = config.vouchers().clone();
        let left = |handover: &Handover| !handover.seats(config.node());
        let retired = kept.handover().filter(|handover| left(handover));
        let retired = retired.map(Handover::epoch);
        let handover = kept.handover().cloned();
        let core = kept.clone().recover(config.clone());
        let node = core.node();
        let others = vouchers.committee().members();
        let others: Vec<NodeId> = others.filter(|other| other.ne(&node)).collect();
        // A member holds its own blocks and all they reach: what this
        // one kept of each of the others, it need not show that one.
        let mut reach = Reach::default();
        let held = core.holds().into_iter();
        let last = held.filter_map(|(author, round)| core.made(author, round).next());
        for block in last.filter(|block| others.contains(&block.header().author())) {
            reach.heard(&core, block.header().author(), block);
        }
        Ok(Self {
            others,
            core,
            journal,
            ledger,
            depot,
            vouchers,
            reach,
            waits: Waits::default(),
            pinned: Applied::NONE,
            pinning: BTreeSet::new(),
            grown: said,
            beat,
            turn: 0,
            due: due.into_iter().collect(),
            transfer: Transfer::default(),
            now: Time::ZERO,
            retired,
            handover,
            ahead: None,
            consents,
            eras,
            tracks: Tracks::default(),
            config,
        })
    }

    /// Grows the tree over its ledger's state in a thread of its own,
    /// named `name`, which calls `grew` each time a height's tree grew:
    /// the member is then to be told [`Told::Grew`].
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub fn grow_apart(&mut self, name: String, grew: impl Fn() + Send + 'static) -> io::Result<()> {
        self.ledger.grow_apart(name, grew)
    }

    /// The member.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.core.node()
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

    /// The ledger it is at, as its blocks say it: the height, and the
    /// attested root of the state there.
    #[must_use]
    pub const fn applied(&self) -> Applied {
        self.grown
    }

    /// A proof of `claim` against the attested root of the ledger at
    /// `height`: [`Member::applied`], or one of the last few heights it
    /// applied, for a claim of keys alone.
    #[must_use]
    pub fn prove(&self, height: Height, claim: &Shown) -> Option<Proof> {
        self.ledger.prove_back(height, claim)
    }

    /// What `read` makes of the keys and values its ledger holds.
    pub fn read<R>(&self, read: impl FnOnce(&KvState) -> R) -> R {
        read(self.ledger.kv())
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

    /// How each epoch after `epoch` began, in order, as far as the
    /// member knows.
    #[must_use]
    pub fn successions(&self, epoch: Epoch) -> Vec<Succession> {
        self.eras.since(epoch)
    }

    /// The members of the committee of its epoch.
    pub fn members(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.vouchers.committee().members()
    }

    /// What it checks its callers' chains of delegations with.
    pub(crate) const fn trust(&self) -> &oleaph_crypto::Trust {
        self.ledger.trusted()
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
    #[must_use]
    pub fn split_point(&self, ceiling: Ceiling) -> Option<Vec<u8>> {
        let asked = self.ledger.asked().map(<[u8]>::to_vec);
        asked.or_else(|| ceiling.split_point(self.ledger.kv()).sure())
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

    /// Whether the committee of the epoch it follows holds it: one it
    /// does not hold follows what the committee commits, and makes no
    /// block, so no command given to it runs. No committee holds a
    /// member that retired.
    #[must_use]
    pub fn seated(&self) -> bool {
        self.vouchers.committee().key(self.core.node()).is_some()
    }

    /// Whether it awaits the state of its shard, as a ledger of
    /// [`Ledger::awaiting`] does: it asks the others for the last state
    /// they hold whole, and takes in nothing else until it has one.
    #[must_use]
    pub const fn awaits(&self) -> bool {
        self.ledger.awaits()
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
            return Ok(done);
        }
        self.tick(now);
        // One that awaits the state of its shard takes that and no more.
        let taking = matches!(
            told,
            Told::Heard(
                _,
                Message::State(_) | Message::Manifest(..) | Message::Chunk(..)
            )
        );
        if self.ledger.awaits() && !taking {
            return Ok(done);
        }
        match told {
            Told::Start => self.tell(Event::Start, None, &mut done)?,
            Told::Expired(round) => self.tell(Event::Expired(round), None, &mut done)?,
            Told::Submitted(command) => self.tell(Event::Submitted(command), None, &mut done)?,
            Told::Consigned(parcel) => self.tell(Event::Consigned(parcel), None, &mut done)?,
            Told::Grew => {
                let mut grew = VecDeque::from(self.grew());
                if let Some(first) = grew.pop_front() {
                    self.due.append(&mut grew);
                    self.tell(first, None, &mut done)?;
                }
            }
            Told::Heard(from, Message::Blocks(blocks)) => {
                let due = now.after(self.beat);
                for block in blocks {
                    let received = Event::Received(Box::new(block.clone()));
                    self.tell(received, Some(from), &mut done)?;
                    self.reach.heard(&self.core, from, &block);
                    self.waits.heard(block.header().round(), due);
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
                done.sends.extend(answer.map(|answer| (from, answer)));
            }
            Told::Heard(from, Message::Part(height, part)) => {
                let answer = match part {
                    Part::Chunk(index) => {
                        let chunk = self.depot.chunk(height, index);
                        chunk.map(|bytes| Message::Chunk(height, index, bytes))
                    }
                    Part::Manifest => {
                        let manifest = self.depot.manifest(height);
                        manifest.map(|manifest| Message::Manifest(height, manifest))
                    }
                };
                done.sends.extend(answer.map(|answer| (from, answer)));
            }
            Told::Heard(
                _,
                heard @ (Message::State(_) | Message::Manifest(..) | Message::Chunk(..)),
            ) => {
                let depot = &self.depot;
                // Once its epoch ended, the committee of the next names
                // the state to take, and holds it.
                let member = (self.ledger.height(), &*self.naming());
                let asks = self.transfer.hear(heard, member, |hash| depot.held(hash));
                done.sends.extend(asks);
                self.take(now, &mut done)?;
            }
            Told::Heard(from, Message::Awaits) => {
                let written = self.depot.written();
                let state = written.and_then(|written| self.transfer.shows(written));
                done.sends.extend(state.map(|state| (from, state)));
            }
            Told::Heard(from, Message::Sits(epoch)) => {
                done.sends
                    .extend(self.ended(epoch).into_iter().map(|shown| (from, shown)));
            }
            Told::Heard(_, Message::Succeeded(change)) => {
                let made = Handover::after(&self.config, &change, Scores::default());
                if made.is_ok() {
                    self.ahead = Some(*change);
                }
            }
        }
        Ok(done)
    }

    /// The committees on whose word it takes a state: its own, then
    /// that of the next epoch, if a member showed it the change its
    /// own made. Its own may not have ended with that change, and
    /// only the committee the epoch did go on to names a state.
    fn naming(&self) -> Vec<Namer> {
        let node = self.core.node();
        let next = self.ahead.iter().map(|change| {
            let vouchers = self.vouchers.after(change);
            let others = vouchers.committee().members();
            let others = others.filter(|other| other.ne(&node)).collect();
            Namer::new(Some(change.clone()), vouchers, others)
        });
        let own = Namer::new(None, self.vouchers.clone(), self.others.clone());
        iter::once(own).chain(next).collect()
    }

    /// What shows a member that sits in `epoch` that it ended, if it is
    /// the one before this member's: the change that ended it, and the
    /// committee's word for the last state this member holds whole.
    fn ended(&mut self, epoch: Epoch) -> Vec<Message> {
        let handover = self.handover.as_ref();
        let Some(handover) = handover.filter(|next| epoch.next() == Some(next.epoch())) else {
            return Vec::new();
        };
        let change = Message::Succeeded(Box::new(handover.change().clone()));
        let written = self.depot.written();
        let state = written.and_then(|written| self.transfer.shows(written));
        iter::once(change).chain(state).collect()
    }

    /// Learns that its node's clock reads `now`.
    fn tick(&mut self, now: Time) {
        self.now = self.now.max(now);
        self.core.tick(now);
    }

    /// What shows the member that sent `asked` the state to take, if
    /// it says how far it holds blocks and lacks those this member let
    /// go: the committee's word for the last state this member holds
    /// whole.
    fn shows(&mut self, asked: &Message) -> Option<Message> {
        let Message::Holds(held) = asked else {
            return None;
        };
        let last = held.values().copied().max().unwrap_or(Round::FIRST);
        if !self.core.left(last) {
            return None;
        }
        self.transfer.shows(self.depot.written()?)
    }

    /// Moves on to the state it takes from the others, once it has
    /// every part of it, and starts again there at `now`.
    ///
    /// # Errors
    ///
    /// When the state or the journal cannot be written.
    fn take(&mut self, now: Time, done: &mut Done) -> oleaph_wal::Result<()> {
        let Some((state, encoded, change)) = self.transfer.taken() else {
            return Ok(());
        };
        // A state that is not what the committee's word names, or no
        // further than its own: it goes on with its blocks.
        let Some(base) = based(state, &encoded) else {
            return Ok(());
        };
        if let Some(change) = change {
            return self.cross(&change, (state, &encoded), base, done);
        }
        let Ok(snapshot) = self.ledger.leap(state, &encoded) else {
            return Ok(());
        };
        self.depot.take(&snapshot)?;
        self.consents = Consents::kept(&encoded);
        self.core.leap(base.clone());
        self.core.tick(now);
        self.journal.rebase(&self.core, &base)?;
        self.pinned = Applied::NONE;
        self.waits = Waits::default();
        let said = self.said();
        self.due.clear();
        self.due
            .push_back(Event::Applied(Attested::new(said, Applied::NONE)));
        done.leapt = Some(state.height());
        done.sends.extend(self.says());
        Ok(())
    }

    /// Moves on to `state`, which the committee of the epoch that
    /// `change` starts named, and into that epoch: the state where this
    /// member's epoch ended, or one that committee kept since, whose
    /// `base` says by which votes its leaders are picked.
    fn cross(
        &mut self,
        change: &ChangeCertificate,
        (state, encoded): (Milestone, &[u8]),
        base: Base,
        done: &mut Done,
    ) -> oleaph_wal::Result<()> {
        let (votes, start) = if base.epoch() == self.config.epoch() {
            (base.scores().clone(), base.opening(change.epoch()))
        } else if base.epoch() == change.epoch() {
            (base.led_by().clone(), base)
        } else {
            return Ok(());
        };
        let Ok(handover) = Handover::after(&self.config, change, votes) else {
            return Ok(());
        };
        let Ok(snapshot) = self.ledger.leap(state, encoded) else {
            return Ok(());
        };
        self.depot.take(&snapshot)?;
        self.enter(handover, &start, done)?;
        // What the next committee consented to up to the state.
        self.consents = Consents::kept(encoded);
        done.leapt = Some(state.height());
        done.sends.extend(self.says());
        Ok(())
    }

    /// What the member asks for again at `now`, having waited a beat
    /// for what did not come: the blocks it lacks, of the others in
    /// turn, and what only one member can show it, of that member.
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
        if self.ledger.awaits() {
            let parts = self.transfer.beat(self.ledger.height());
            done.sends.extend(parts);
            return Ok(done);
        }
        // Starting is looking at all that waits: it names what lacks.
        let step = self.core.handle(Event::Start);
        self.journal.keep(&self.core, &step)?;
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
        for event in applied {
            self.tell(event, None, &mut done)?;
        }
        Ok(done)
    }

    /// What the member tells the others now and then: how far it holds
    /// each member's blocks, to be sent what it missed.
    #[must_use]
    pub fn says(&self) -> Vec<(NodeId, Message)> {
        if self.ledger.awaits() {
            let others = self.others.iter();
            return others.map(|other| (*other, Message::Awaits)).collect();
        }
        let said = [
            Message::holds(&self.core),
            Message::Sits(self.config.epoch()),
        ];
        let to = |other: &NodeId| said.clone().map(|message| (*other, message));
        self.others.iter().flat_map(to).collect()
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
        let mut events = std::mem::take(&mut self.due);
        events.push_back(event);
        while let Some(next) = events.pop_front() {
            let step = self.core.handle(next);
            self.journal.keep(&self.core, &step)?;
            // The blocks a new one refers to, the member that sent it
            // holds.
            let wanted = Message::wants(step.wanted().iter().copied());
            let whom = wanted.first().and_then(|_| from.or_else(|| self.next()));
            let asked = whom
                .into_iter()
                .flat_map(|whom| iter::repeat(whom).zip(wanted.iter().cloned()));
            done.sends.extend(asked);
            events.extend(self.absorb(&step, done)?);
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
    fn absorb(&mut self, step: &Step, done: &mut Done) -> io::Result<Vec<Event>> {
        for block in step.made() {
            self.show(block, done);
        }
        done.timer = step.timer().or(done.timer);
        done.certified = step.certified().cloned().or_else(|| done.certified.take());
        if let Some(certificate) = step.certified() {
            self.transfer.certified(certificate);
            if let Some(handover) = &self.handover {
                self.eras.entered(handover, certificate)?;
            }
        }
        let mut applied = Vec::new();
        for subdag in step.committed() {
            let members = self.vouchers.committee().members();
            self.tracks.count(members, self.core.authors(subdag));
            let Some((height, time)) = subdag.height().zip(subdag.time()) else {
                continue;
            };
            // What it kept it commits again when it starts: the ledger
            // may hold those heights.
            if height <= self.ledger.height() {
                continue;
            }
            let (settled, ended) = self.run(subdag, time)?;
            done.settled.push((height, settled));
            // The heights the committee commits after the one that ends
            // its epoch are no heights: the next committee goes on.
            if let Some(handover) = ended {
                self.succeed(handover, done)?;
                return Ok(Vec::new());
            }
            applied.extend(self.grew());
        }
        Ok(applied)
    }

    /// What the consensus is to learn of the heights whose trees grew
    /// since it asked last: the attested root of each, with the ledger
    /// every member says it applied.
    fn grew(&mut self) -> Vec<Event> {
        let grown = self.ledger.grown();
        grown
            .into_iter()
            .map(|grown| {
                let latest = Applied::new(grown.height(), grown.attested());
                if self.pinning.remove(&grown.height()) {
                    self.pinned = latest;
                }
                self.transfer
                    .applied(grown.height(), grown.outline().clone());
                self.grown = latest;
                Event::Applied(Attested::new(latest, self.pinned))
            })
            .collect()
    }

    /// The ledger it is at, once every tree it handed grew, which it
    /// says it applied from now on: what grew before it no longer tells.
    fn said(&mut self) -> Applied {
        let said = Applied::new(self.ledger.height(), self.ledger.attested());
        let _passed = self.ledger.grown();
        self.pinning.clear();
        self.grown = said;
        said
    }

    /// Goes on to the epoch of `handover`, which starts at the height
    /// the ledger reached.
    fn succeed(&mut self, handover: Handover, done: &mut Done) -> io::Result<()> {
        let ended = self.core.base(self.ledger.height());
        let ended =
            ended.ok_or_else(|| io::Error::other("no base at the height just committed"))?;
        let base = ended.opening(handover.epoch());
        self.enter(handover, &base, done).map_err(io::Error::other)
    }

    /// Starts in the committee of the epoch of `handover`, where `base`
    /// has that committee's ledger, which is the member's own, with
    /// none of that committee's blocks; or retires, if the committee
    /// leaves it out.
    fn enter(
        &mut self,
        handover: Handover,
        base: &Base,
        done: &mut Done,
    ) -> oleaph_wal::Result<()> {
        self.config = handover.seat(self.config.clone());
        self.vouchers = self.config.vouchers().clone();
        self.core = Core::resume(self.config.clone(), base.clone(), [], []);
        self.core.tick(self.now);
        let epoch = handover.epoch();
        let seated = handover.seats(self.core.node());
        self.journal.succeed(handover.clone(), &self.core, base)?;
        self.handover = Some(handover);
        self.ahead = None;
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
        done.timer = None;
        done.succeeded = Some(epoch);
        self.due.clear();
        if seated {
            let said = self.said();
            let said = Event::Applied(Attested::new(said, Applied::NONE));
            self.due.extend([said, Event::Start]);
        } else {
            self.retired = Some(epoch);
        }
        Ok(())
    }

    /// Applies the commands of `subdag`, the ledger's next height, whose
    /// time is `time`, and returns each with what became of it. The first
    /// height of a window it says it applied until the next.
    ///
    /// The first change among them that the committee made ends its
    /// epoch at this height: the state there is kept, whenever the
    /// last was, for the next committee starts from it.
    fn run(&mut self, subdag: &Subdag, time: Time) -> io::Result<(Vec<Ran>, Option<Handover>)> {
        let prior = self.ledger.now();
        let commands: Vec<&[u8]> = self.core.commands(subdag).collect();
        let advanced = commands.iter().copied();
        let mut settled = self.ledger.advance(time, advanced, &self.vouchers);
        let mut ended = None;
        let changes = commands.iter().zip(&mut settled);
        for (command, became) in changes.filter(|(_, became)| matches!(became, Settled::Change(_)))
        {
            *became = match Order::decode(command) {
                Ok(Order::Change(change)) => match self.made(&change, ended.as_ref()) {
                    Ok(handover) => {
                        ended = Some(handover);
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
        }
        let ran = commands.iter().zip(settled);
        let ran = ran.map(|(command, became)| Ran {
            command: command.to_vec(),
            settled: became,
        });
        let ran: Vec<Ran> = ran.collect();
        if Attesting::after(prior, time) == Attesting::Now {
            let _new = self.pinning.insert(self.ledger.height());
        }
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
            let snapshot = consents.snapshot(&mut self.ledger, &start)?;
            if ended.is_some() {
                // The journal lets the epoch's blocks go next: the state
                // is whole on disk before that.
                self.depot.take(&snapshot)?;
                Some(self.ledger.height())
            } else {
                self.depot.keep(snapshot)?
            }
        } else {
            None
        };
        self.due.extend(saved.map(Event::Saved));
        Ok((ran, ended))
    }

    /// The epoch that `change` starts after this one, if the committee
    /// made the change and no other `ended` the epoch before it.
    fn made(
        &self,
        change: &ChangeCertificate,
        ended: Option<&Handover>,
    ) -> Result<Handover, Rejection> {
        if ended.is_some() {
            return Err(Rejection::Ended(self.config.epoch()));
        }
        // The votes of the epoch's sub-DAGs up to this height's.
        let scores = self.core.base(self.ledger.height());
        let scores = scores.map(|base| base.scores().clone()).unwrap_or_default();
        Handover::after(&self.config, change, scores)
    }

    /// Adds to `done` the messages that show `block`, its own, to each
    /// of the others: the block with what it reaches that the other is
    /// not known to hold, after the parcel it names.
    fn show(&mut self, block: &Block, done: &mut Done) {
        let name = block.header().id();
        let apart = Message::parcel(&self.core, block);
        for other in &self.others {
            let Some(blocks) = self.reach.show(&self.core, *other, name) else {
                continue;
            };
            done.sends
                .extend(apart.iter().cloned().map(|apart| (*other, apart)));
            done.sends.push((*other, blocks));
        }
    }

    /// The member it asks next for what any of the others holds: each
    /// in turn.
    fn next(&mut self) -> Option<NodeId> {
        let place = self.turn.checked_rem(self.others.len())?;
        self.turn = self.turn.wrapping_add(1);
        self.others.get(place).copied()
    }
}

/// Where the consensus starts again at `encoded`, the state kept at
/// `state`, as the state holds it.
fn based(state: Milestone, encoded: &[u8]) -> Option<Base> {
    let mut reader = oleaph_codec::Reader::new(start(encoded).ok()?);
    let base = Base::decode(&mut reader).ok()?;
    reader.finish().ok()?;
    (base.height() == state.height()).then_some(base)
}

#[cfg(test)]
mod tests {
    use crate::dag::Depth;
    use std::collections::VecDeque;
    use std::num::NonZeroU64;
    use std::time::Duration;

    use oleaph_consensus::NodeId;
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command as Write, WriteBatch};
    use oleaph_wal::Options;
    use tempfile::TempDir;

    use super::{Done, Handover, Member, Ran, Scores, Told};
    use crate::attest::Attesting;
    use crate::checkpoint::Part;
    use crate::checkpoint::{Height, Interval};
    use crate::dag::Certificate;
    use crate::dag::Stated;
    use crate::dag::sync::{Namer, Transfer};
    use crate::dag::{Applied, Base, Block, Command, Config, Message, Parcel, Round, Wait};
    use crate::fixture::{change_in, change_to, ingress, key, order, vouchers};
    use crate::order::Order;
    use crate::rejection::Rejection;
    use crate::replica::{Ledger, Settled};
    use crate::view::{Epoch, Time};
    use oleaph_codec::Reader;

    const BEAT: Duration = Duration::from_nanos(8);

    /// The committee of the fixture, each member with a journal of its own,
    /// and the messages on their way.
    struct Table {
        dirs: Vec<TempDir>,
        members: Vec<Member>,
        flights: VecDeque<(NodeId, NodeId, Message)>,
        /// The members no message reaches.
        cut: Vec<u64>,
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
        /// The height each member's ledger moved on to with a state it
        /// took from the others.
        leapt: Vec<Option<Height>>,
        /// The epoch each member saw the shard go on to.
        succeeded: Vec<Option<Epoch>>,
        settled: Vec<Vec<(Height, Vec<Ran>)>>,
        clock: u64,
        /// What makes a member's configuration of the plain one.
        shape: fn(Config) -> Config,
    }

    fn open(dir: &TempDir, node: u64, ledger: Ledger, shape: fn(Config) -> Config) -> Member {
        let config = Config::new(NodeId::new(node), key(node), vouchers(), Epoch::FIRST);
        let config = shape(config);
        Member::open(dir.path(), Options::default(), config, ledger, BEAT).unwrap()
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
        let kv = table.members[seat].ledger().kv();
        kv.get(key.as_bytes()).unwrap().map(|value| value.to_vec())
    }

    /// The block that `message` shows its member, after those before it.
    fn shown((_, message): &(NodeId, Message)) -> Option<Block> {
        let Message::Blocks(blocks) = message else {
            return None;
        };
        blocks.last().cloned()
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
            let dirs: Vec<TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
            let members = (1..)
                .zip(&dirs)
                .map(|(node, dir)| open(dir, node, ledger(), shape))
                .collect();
            let mut table = Self {
                dirs,
                members,
                flights: VecDeque::new(),
                cut: Vec::new(),
                ledgers: vec![Applied::NONE],
                pins: vec![Vec::new(); 4],
                lost: Vec::new(),
                timers: vec![None; 4],
                certified: vec![None; 4],
                leapt: vec![None; 4],
                succeeded: vec![None; 4],
                settled: vec![Vec::new(); 4],
                shape,
                clock: 0,
            };
            for seat in 0..4 {
                table.tell(seat, Told::Start);
            }
            table
        }

        fn now(&mut self) -> Time {
            self.clock = self.clock.saturating_add(1);
            Time::new(self.clock)
        }

        fn tell(&mut self, seat: usize, told: Told) {
            let now = self.now();
            let done = self.members[seat].handle(now, told).unwrap();
            self.took(seat, &done);
        }

        fn took(&mut self, seat: usize, done: &Done) {
            let from = self.members[seat].node();
            let sends = done.sends().iter().cloned();
            self.flights
                .extend(sends.map(|(to, message)| (from, to, message)));
            self.settled[seat].extend(done.settled().iter().cloned());
            let ledger = self.members[seat].ledger();
            self.ledgers
                .push(Applied::new(ledger.height(), ledger.attested()));
            // A member's blocks say it applied a ledger it did apply.
            let blocks: Vec<Block> = done.sends().iter().filter_map(shown).collect();
            let own = blocks.iter().map(Block::header);
            for header in own.filter(|header| header.author() == from) {
                assert!(self.ledgers.contains(&header.latest_applied()));
                let pinned = header.pinned_applied();
                assert!(self.ledgers.contains(&pinned));
                self.pins[seat].push(pinned.height().get());
                self.pins[seat].dedup();
            }
            self.timers[seat] = done.timer().map(Wait::round).or(self.timers[seat]);
            let certified = done
                .certified()
                .map(|certificate| certificate.applied().height());
            self.certified[seat] = self.certified[seat].max(certified);
            self.leapt[seat] = done.leapt().or(self.leapt[seat]);
            self.succeeded[seat] = done.succeeded().or(self.succeeded[seat]);
        }

        /// Carries the messages until none is on its way.
        fn carry(&mut self) {
            let mut carried = 0_u32;
            while let Some((from, to, message)) = self.flights.pop_front() {
                carried = carried.saturating_add(1);
                assert!(carried < 1_500, "the members never rest");
                self.hand(from, to, message);
            }
        }

        /// Hands the member `to` the `message` of `from`, unless one of
        /// the two is cut off.
        fn hand(&mut self, from: NodeId, to: NodeId, message: Message) {
            let seat = usize::try_from(to.get()).unwrap().saturating_sub(1);
            let cut = self.cut.contains(&from.get()) || self.cut.contains(&to.get());
            // A node not at the table yet hears nothing.
            if cut || seat >= self.members.len() {
                self.lost.push((from, to, message));
                return;
            }
            self.tell(seat, Told::Heard(from, message));
        }

        /// Seats a fifth node at the table, one the committee does not
        /// hold, with no ledger and no journal.
        fn join(&mut self) {
            let dir = tempfile::tempdir().unwrap();
            self.members.push(open(&dir, 5, unwritten(), self.shape));
            self.dirs.push(dir);
            self.pins.push(Vec::new());
            self.timers.push(None);
            self.certified.push(None);
            self.leapt.push(None);
            self.succeeded.push(None);
            self.settled.push(Vec::new());
            self.tell(4, Told::Start);
        }

        /// Has each member say what it holds.
        fn say(&mut self) {
            for seat in 0..self.members.len() {
                let from = self.members[seat].node();
                let said = self.members[seat].says().into_iter();
                let said = said.map(|(to, message)| (from, to, message));
                self.flights.extend(said);
            }
            self.carry();
        }

        /// Has each member at `seats` that waits for the leaders of a
        /// round wait no longer.
        fn expire(&mut self, seats: &[usize]) {
            let waited = |seat: usize| Some((seat, self.timers[seat].take()?));
            let waited: Vec<(usize, Round)> = seats.iter().copied().filter_map(waited).collect();
            for (seat, round) in waited {
                self.tell(seat, Told::Expired(round));
            }
            self.carry();
        }

        /// Stops the member at `seat`, which starts again with its journal
        /// and with the ledger `kept` makes of the one it had.
        fn restart(&mut self, seat: usize, kept: fn(Ledger) -> Ledger) {
            let node = self.members[seat].node().get();
            let spare = tempfile::tempdir().unwrap();
            let spare = open(&spare, node, unwritten(), self.shape);
            let ledger = std::mem::replace(&mut self.members[seat], spare).stop();
            self.members[seat] = open(&self.dirs[seat], node, kept(ledger), self.shape);
            self.tell(seat, Told::Start);
        }

        fn submit(&mut self, seat: usize, bytes: Vec<u8>) {
            self.tell(seat, Told::Submitted(Command::new(bytes).unwrap()));
        }

        /// The height and the root of the ledger of the member at `seat`.
        fn ledger(&self, seat: usize) -> (Height, [u8; 32]) {
            let ledger = self.members[seat].ledger();
            (ledger.height(), *ledger.attested().as_bytes())
        }

        /// What became of the commands the member at `seat` ran, in order.
        fn ran(&self, seat: usize) -> Vec<Settled> {
            let heights = self.settled[seat].iter().map(|(height, _)| height.get());
            assert!(
                heights.eq((1..).take(self.settled[seat].len())),
                "each once"
            );
            let settled = self.settled[seat].iter();
            let ran = settled.flat_map(|(_, ran)| ran.iter());
            ran.map(|ran| ran.settled().clone()).collect()
        }
    }

    fn applied(settled: &[Settled]) -> usize {
        let applied = |one: &&Settled| matches!(one, Settled::Applied(_));
        settled.iter().filter(applied).count()
    }

    #[test]
    fn the_members_apply_the_commands_they_are_given_to_the_same_state() {
        let mut table = Table::new();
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

    #[test]
    fn commands_too_long_for_a_block_run_as_one() {
        let mut table = Table::new();
        let long = vec![7; crate::vertex::Batch::LIMIT + 1_000];
        let parcel = Parcel::new(put(1, "long", &long)).unwrap();
        table.tell(1, Told::Consigned(parcel));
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
        for kept in [|_| unwritten(), |ledger| ledger] {
            let mut table = Table::new();
            table.submit(0, put(1, "a", b"1"));
            table.carry();
            table.submit(3, put(2, "b", b"2"));
            table.carry();
            let before = table.ledger(0);
            let ran = table.ran(2);
            table.settled[2].clear();
            table.restart(2, kept);
            table.carry();
            assert_eq!(table.ledger(2), before, "what its journal holds");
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
                .map(|(height, _)| height.get())
                .collect();
            assert_eq!(heights.first(), before.0.next().map(Height::get).as_ref());
            let last: Vec<Settled> = table.settled[2]
                .iter()
                .flat_map(|(_, height)| height.iter().map(|one| one.settled().clone()))
                .collect();
            assert_eq!(applied(&last), 1);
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

    /// The members `sends` asks for blocks by name, in order.
    fn asked(sends: &[(NodeId, Message)]) -> Vec<u64> {
        let wants = |(to, message): &(NodeId, Message)| {
            matches!(message, Message::Want(_)).then_some(to.get())
        };
        sends.iter().filter_map(wants).collect()
    }

    #[test]
    fn a_member_asks_again_for_the_blocks_it_lacks_when_no_answer_comes() {
        let mut table = Table::new();
        table.cut = vec![4];
        table.submit(0, put(1, "a", b"1"));
        table.carry();
        // One block that member 4 was not sent the blocks before.
        let alone = |(_, to, message): &&(NodeId, NodeId, Message)| {
            to.get() == 4 && matches!(message, Message::Blocks(blocks) if blocks.len() == 1)
        };
        let (from, _, block) = table.lost.iter().rev().find(alone).unwrap().clone();
        let now = table.now();
        let done = table.members[3]
            .handle(now, Told::Heard(from, block))
            .unwrap();
        assert_eq!(asked(done.sends()), [from.get()], "the one that holds them");
        assert_eq!(done.sends().len(), 1);
        // No answer comes: it asks each of the others in turn, and the
        // authors of the round for their blocks, which it lacks too.
        let mut again = Vec::new();
        let mut late = 0_usize;
        for _ in 0..4 {
            table.clock = table.clock.saturating_add(16);
            let later = table.now();
            let beaten = table.members[3].beat(later).unwrap();
            again.extend(asked(beaten.sends()));
            let rounds = beaten.sends().iter();
            let rounds = rounds.filter(|(_, message)| matches!(message, Message::Round(..)));
            late = late.saturating_add(rounds.count());
        }
        assert_eq!(again, [1, 2, 3, 1]);
        assert!(late >= 2, "{late}");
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

    /// The heights of the states the member at `seat` keeps, in order.
    fn kept(table: &Table, seat: usize) -> Vec<u64> {
        let states = table.dirs[seat].path().join("states");
        let files = std::fs::read_dir(states).unwrap();
        let named = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let mut heights: Vec<u64> = named
            .filter_map(|name| name.split_once('.')?.0.parse().ok())
            .collect();
        heights.sort_unstable();
        heights
    }

    /// A ledger that keeps its state every other height.
    fn keeping() -> Ledger {
        unwritten().every(Interval::new(NonZeroU64::new(2).unwrap()))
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
        // The state at four it kept, and that at two no longer.
        let ran: Vec<u64> = table.settled[2]
            .iter()
            .map(|(height, _)| height.get())
            .collect();
        assert_eq!(ran, [5], "what its state lacks");
        assert_eq!(table.ledger(2), table.ledger(0));
        assert_eq!(kept(&table, 2), [2, 4], "that at four may not be whole");
        // Its ledgers say the same of the states kept as the others'.
        for nonce in 6..=7 {
            table.submit(2, put(nonce, &nonce.to_string(), b"1"));
            table.carry();
        }
        assert_eq!(table.ledger(0).0, Height::new(7));
        for seat in 0..4 {
            assert_eq!(table.ledger(seat), table.ledger(0), "seat {seat}");
            assert_eq!(kept(&table, seat), [4, 6], "seat {seat}");
        }
        // The state holds where the consensus starts again at its
        // height, the same for each.
        let starts: Vec<Vec<u8>> = (0..4).map(|seat| start(&mut table, seat)).collect();
        let base = Base::decode(&mut Reader::new(&starts[0])).unwrap();
        assert_eq!(base.height(), Height::new(6));
        assert!(base.slot().round() > Round::FIRST);
        assert_eq!(starts, vec![starts[0].clone(); 4]);
    }

    /// Where the consensus starts again at the newest state the member
    /// at `seat` keeps, as the state holds it.
    fn start(table: &mut Table, seat: usize) -> Vec<u8> {
        table.members[seat].depot.start().unwrap().unwrap()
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
        // That at six is written: they start again there, and keep no
        // block two floors under the leader block that committed it.
        assert_eq!(kept(&table, 2), [6, 8]);
        assert!((0..4).all(|seat| early(&table, seat) == 0));
        table.settled[2].clear();
        table.restart(2, |_| keeping());
        table.carry();
        let ran: Vec<u64> = table.settled[2]
            .iter()
            .map(|(height, _)| height.get())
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
    fn a_member_that_lacks_blocks_the_others_let_go_takes_the_state_they_kept() {
        let mut table = Table::shaped(keeping, shedding);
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
        let unmade = Message::Succeeded(Box::new(change_to(1, &[1, 2, 3])));
        table.tell(3, Told::Heard(NodeId::new(1), unmade));
        assert!(table.members[3].ahead.is_some());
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
            .map(|(height, _)| height.get())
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

    #[test]
    fn a_member_takes_only_a_state_the_committee_names_that_is_further_than_its_own() {
        let mut table = Table::shaped(keeping, shedding);
        for nonce in 1..=9 {
            table.submit(0, put(nonce, &nonce.to_string(), b"1"));
            table.carry();
        }
        let member = &mut table.members[0];
        let written = member.depot.written().unwrap();
        assert_eq!(written, Height::new(6));
        let Some(Message::State(shown)) = member.transfer.shows(written) else {
            panic!("it shows the state it holds whole");
        };
        let top = Applied::new(member.ledger.height(), member.ledger.attested());
        let said = member.ledger.outline();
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
            shown_to(Message::Holds(std::collections::BTreeMap::new())),
            1
        );
        let namers = [Namer::new(None, vouchers(), vec![NodeId::new(2)])];
        let mut transfer = Transfer::default();
        let hear = |taking: &mut Transfer, stated: Stated, own: Height| {
            let heard = Message::State(Box::new(stated));
            taking.hear(heard, (own, &namers), |_| None)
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
        assert!(transfer.beat(none).is_empty(), "it takes none");
        // The state at six it takes, and asks for the manifest: again
        // when no answer comes.
        let ask = vec![(NodeId::new(2), Message::Part(written, Part::Manifest))];
        let before = Height::new(5);
        assert_eq!(hear(&mut transfer, (*shown).clone(), before), ask);
        let again = hear(&mut transfer, (*shown).clone(), none);
        assert!(again.is_empty(), "it takes it already");
        assert_eq!(transfer.taken(), None, "no part yet");
        assert_eq!(transfer.beat(before), ask, "it goes on");
        // Its own blocks bring it as far: it takes the state no more.
        assert!(transfer.beat(written).is_empty());
        assert!(transfer.beat(before).is_empty());
    }

    #[test]
    fn a_member_that_starts_with_no_height_says_it_applied_none() {
        let mut table = Table::new();
        table.submit(0, put(1, "a", b"1"));
        table.carry();
        assert_eq!(table.ledger(0).0, Height::new(1));
        for member in &table.members {
            let mut first = member.core.made(member.node(), Round::new(1));
            let said = first.next().unwrap().header().latest_applied();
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
    fn the_members_learn_that_enough_of_them_applied_a_ledger() {
        let mut table = Table::new();
        table.submit(0, put(1, "a", b"1"));
        table.carry();
        let height = table.ledger(0).0;
        assert_eq!(table.certified, vec![Some(height); 4]);
    }

    /// The order that changes the committee to `members` from `epoch`
    /// on, which the first committee made.
    fn change(epoch: u64, members: &[u64]) -> Vec<u8> {
        Order::Change(change_to(epoch, members)).encode()
    }

    #[test]
    fn a_change_the_committee_made_ends_its_epoch_and_the_next_goes_on() {
        let mut table = Table::new();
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
            let kept = table.members[seat].depot.newest().unwrap();
            let last = Height::new(ended.0.get().saturating_sub(1));
            assert_eq!(kept.map(|(height, _)| height), Some(last));
            assert_eq!(table.certified[seat], Some(ended.0), "seat {seat}");
        }
        let member = &table.members[0];
        let second = change_in(member.vouchers.domain(), 2, &[1, 2, 3]);
        let after = member.made(&second, None).unwrap();
        assert_eq!(after.epoch(), Epoch::new(2));
        assert_eq!(
            member.made(&second, Some(&after)),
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

    #[test]
    fn a_member_the_next_committee_leaves_out_retires() {
        let mut table = Table::new();
        table.submit(0, change(1, &[1, 2, 3]));
        table.carry();
        let next = Some(Epoch::new(1));
        assert_eq!(table.succeeded, [next; 4]);
        assert_eq!(table.members[3].retired(), next);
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
        table.submit(0, Order::Change(made.clone()).encode());
        table.carry();
        table.expire(&[0, 1, 2]);
        // The next committee made a height of its own already, with no
        // command.
        let ended = Height::new(table.ledger(0).0.get().saturating_sub(1));
        assert_eq!(table.succeeded[..3], [Some(Epoch::new(1)); 3]);
        // The members voted in the epoch that ended.
        let first = Config::new(NodeId::new(1), key(1), vouchers(), Epoch::FIRST);
        let unled = Handover::after(&first, &made, Scores::default()).ok();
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
        // By the same change, and with the votes the others counted.
        assert!(table.members[3].handover.is_some());
        assert_eq!(table.members[3].handover, table.members[0].handover);
        assert!(table.members[3].ahead.is_none(), "it is there");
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
        let member = &mut table.members[0];
        let shown = member.ended(Epoch::FIRST);
        let change = Message::Succeeded(Box::new(change_to(1, &[1, 2, 3, 4])));
        assert_eq!(shown.first(), Some(&change));
        assert!(member.ended(Epoch::new(1)).is_empty(), "abreast");
        assert!(member.ended(Epoch::new(2)).is_empty(), "ahead");
    }

    #[test]
    fn a_member_an_epoch_behind_takes_a_state_the_next_committee_kept_since() {
        let (mut table, ended) = crossed(keeping, 7);
        let leapt = table.leapt[3].unwrap();
        assert!(leapt > ended, "{leapt:?}");
        goes_on(&mut table, |_| keeping());
    }

    #[test]
    fn a_member_trusts_no_change_its_committee_did_not_make() {
        let mut table = Table::new();
        let from = NodeId::new(2);
        // A change to an epoch that is not the next is none it made.
        let other = Message::Succeeded(Box::new(change_to(2, &[1, 2, 3])));
        table.tell(0, Told::Heard(from, other));
        assert!(table.members[0].ahead.is_none());
        let made = Message::Succeeded(Box::new(change_to(1, &[1, 2, 3])));
        table.tell(0, Told::Heard(from, made));
        assert_eq!(table.members[0].ahead, Some(change_to(1, &[1, 2, 3])));
        let now = table.now();
        // A member in its own epoch, or one that never ended an epoch,
        // is shown nothing.
        let sits = Message::Sits(Epoch::FIRST);
        let done = table.members[1].handle(now, Told::Heard(from, sits));
        assert!(done.unwrap().sends().is_empty());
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
}
