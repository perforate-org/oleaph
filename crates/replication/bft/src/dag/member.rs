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
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{NodeId, Peer};
use oleaph_shard::{Ceiling, Shard, Split};
use oleaph_storage::KvState;
use oleaph_storage::Sure as _;
use oleaph_wal::Options;
use parking_lot::{MappedRwLockReadGuard, RwLock, RwLockReadGuard};

use super::sync::{Namer, Transfer};
use super::{
    Applied, Attested, Base, Block, Certificate, Command, Config, Core, Event, Handover, Journal,
    Message, Parcel, Reach, Round, Scores, Step, Wait, Waits, asks,
};
use crate::attest::Attesting;
use crate::checkpoint::{Height, Milestone, Part, Succession};
use crate::committee::{ChangeCertificate, Vouchers};
use crate::order::IngressId;
use crate::replica::{
    Claim as Shown, Depot, Ledger, Listed, Lookup, Proof, Settled, Terms, Unlisted, start,
};
use crate::view::{Epoch, Time};

use self::apart::{Apart, Run, Wait as Waiting};
pub use self::consents::Consent;
use self::consents::Consents;
use self::eras::{Eras, Tracks};
pub use self::eras::{OWN_TURNS, Track};
pub use self::replica::{Host, Replica, Txn};
use self::runner::{Due, Executed, Runner};

mod apart;
mod consents;
mod eras;
mod replica;
mod runner;

/// Where a member keeps the blocks it writes down, in its directory.
const BLOCKS: &str = "blocks";

/// Where it keeps the states of its ledger.
const STATES: &str = "states";

/// Where it keeps how the epochs it sat in began.
const ERAS: &str = "eras";

/// Where the consensus goes from a height the member applied.
#[derive(Debug)]
enum Went {
    /// On in its epoch, once it learns of the ledger the height left.
    On(Event),
    /// To the epoch the height ended.
    Ended(Handover),
}

/// What a member is told of.
#[derive(Debug)]
#[non_exhaustive]
pub enum Told {
    /// Its node starts.
    Start,
    /// Another member sent it a message.
    Heard(NodeId, Message),
    /// The thread that applies its heights apart applied some.
    Applied,
    /// It has waited for the leaders of a round as long as it was to.
    Expired(Round),
    /// A client gives it a command.
    Submitted(Command),
    /// A client gives it commands too long to travel with a block.
    Consigned(Parcel),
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
    /// The ledger, with what applies it.
    runner: Arc<RwLock<Runner>>,
    /// The thread that applies its heights apart from the consensus, if
    /// it has one; else it applies each as the consensus commits it.
    apart: Option<Apart>,
    /// The last height it applied or handed that thread.
    handed: Height,
    /// The ledger it applied that every member says it applied, at
    /// whatever height each is: none since it started with a ledger.
    pinned: Applied,
    vouchers: Vouchers,
    /// The other members, which its blocks go to.
    others: Vec<NodeId>,
    /// What it knows each of them to hold.
    reach: Reach,
    /// The rounds it was sent a block of and may lack others of.
    waits: Waits,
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
            handed: ledger.height(),
            pinned: Applied::NONE,
            runner: Arc::new(RwLock::new(Runner::new(ledger, depot, consents))),
            apart: None,
            vouchers,
            reach,
            waits: Waits::default(),
            beat,
            turn: 0,
            due: due.into_iter().collect(),
            transfer: Transfer::default(),
            now: Time::ZERO,
            retired,
            handover,
            ahead: None,
            eras,
            tracks: Tracks::default(),
            config,
        })
    }

    /// The member.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.core.node()
    }

    /// The ledger, as far as the member applied it.
    pub fn ledger(&self) -> MappedRwLockReadGuard<'_, Ledger> {
        RwLockReadGuard::map(self.runner.read(), Runner::ledger)
    }

    /// The height its ledger is at.
    #[must_use]
    pub fn height(&self) -> Height {
        self.runner.read().ledger().height()
    }

    /// The ledger it is at, as its blocks say it: the height, and the
    /// attested root of the state there.
    #[must_use]
    pub fn applied(&self) -> Applied {
        Applied::new(
            self.runner.read().ledger().height(),
            self.runner.read().ledger().attested(),
        )
    }

    /// A proof of `claim` against the attested root of the ledger at
    /// `height`: [`Member::applied`], or one of the last few heights it
    /// applied, for a claim of keys alone.
    #[must_use]
    pub fn prove(&self, height: Height, claim: &Shown) -> Option<Proof> {
        self.runner.read().ledger().prove_back(height, claim)
    }

    /// What `read` makes of the keys and values its ledger holds.
    pub fn read<R>(&self, read: impl FnOnce(&KvState) -> R) -> R {
        read(self.runner.read().ledger().kv())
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
    pub(crate) fn trust(&self) -> oleaph_crypto::Trust {
        self.runner.read().trust().clone()
    }

    /// The shard its ledger is of.
    #[must_use]
    pub fn shard(&self) -> Shard {
        self.runner.read().ledger().shard().clone()
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last height it applied.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.runner.read().ledger().status(id, expiry)
    }

    /// The terms the shard decides its parts of transactions across
    /// shards on, as of the last height it applied.
    #[must_use]
    pub fn terms(&self) -> Terms {
        self.runner.read().ledger().terms().clone()
    }

    /// The registry's version the shard would take from `listed`, as
    /// of the last height it applied: one later than its terms follow.
    ///
    /// # Errors
    ///
    /// Why the ledger would not take it now.
    pub fn listing(&self, listed: &Listed) -> Result<u64, Unlisted> {
        self.runner.read().ledger().listing(listed)
    }

    /// The splits of the shard's span that `listed` proves its
    /// registry records, earliest first.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn splits(&self, listed: &Listed) -> Result<Vec<Split>, Unlisted> {
        self.runner.read().ledger().splits(listed)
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
        let asked = self.runner.read().ledger().asked().map(<[u8]>::to_vec);
        asked.or_else(|| ceiling.split_point(self.runner.read().ledger().kv()).sure())
    }

    /// What it consents to, and what the heights it applied in its
    /// epoch hold of the committee's consent.
    #[must_use]
    pub fn consent<R>(&self, with: impl FnOnce(Consent<'_>) -> R) -> R {
        with(self.runner.read().consents().of(&self.config))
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
    pub fn awaits(&self) -> bool {
        self.runner.read().ledger().awaits()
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
    pub fn stop(mut self) -> Ledger {
        // The thread that applies its heights ends with the heights it
        // holds: the runner is the member's alone again.
        drop(self.apart.take());
        Arc::try_unwrap(self.runner).map_or_else(
            |shared| shared.read().ledger().clone(),
            |runner| runner.into_inner().into_ledger(),
        )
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
        if self.runner.read().ledger().awaits() && !taking {
            return Ok(done);
        }
        match told {
            Told::Start => self.tell(Event::Start, None, &mut done)?,
            Told::Applied => {
                self.gather(Waiting::No, &mut done)?;
                // The consensus learns of what the heights told in order:
                // the last after all the others.
                if let Some(last) = self.due.pop_back() {
                    self.tell(last, None, &mut done)?;
                }
            }
            Told::Expired(round) => self.tell(Event::Expired(round), None, &mut done)?,
            Told::Submitted(command) => self.tell(Event::Submitted(command), None, &mut done)?,
            Told::Consigned(parcel) => self.tell(Event::Consigned(parcel), None, &mut done)?,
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
                        let chunk = self.runner.read().depot().chunk(height, index);
                        chunk.map(|bytes| Message::Chunk(height, index, bytes))
                    }
                    Part::Manifest => {
                        let manifest = self.runner.read().depot().manifest(height);
                        manifest.map(|manifest| Message::Manifest(height, manifest))
                    }
                };
                done.sends.extend(answer.map(|answer| (from, answer)));
            }
            Told::Heard(
                _,
                heard @ (Message::State(_) | Message::Manifest(..) | Message::Chunk(..)),
            ) => {
                let runner = self.runner.read();
                // Once its epoch ended, the committee of the next names
                // the state to take, and holds it.
                let member = (runner.ledger().height(), &*self.naming());
                let asks = self
                    .transfer
                    .hear(heard, member, |hash| runner.depot().held(hash));
                drop(runner);
                done.sends.extend(asks);
                self.take(now, &mut done)?;
            }
            Told::Heard(from, Message::Awaits) => {
                let written = self.runner.read().depot().written();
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
        let written = self.runner.read().depot().written();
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
        self.transfer.shows(self.runner.read().depot().written()?)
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
        // The ledger moves on from the last height it handed.
        self.gather(Waiting::Until, done)?;
        // A state that is not what the committee's word names, or no
        // further than its own: it goes on with its blocks.
        let Some(base) = based(state, &encoded) else {
            return Ok(());
        };
        if let Some(change) = change {
            return self.cross(&change, (state, &encoded), base, done);
        }
        let Ok(snapshot) = self.runner.write().ledger_mut().leap(state, &encoded) else {
            return Ok(());
        };
        self.runner.write().depot_mut().take(&snapshot)?;
        self.restart(Consents::kept(&encoded));
        self.handed = state.height();
        self.core.leap(base.clone());
        self.core.tick(now);
        self.journal.rebase(&self.core, &base)?;
        self.waits = Waits::default();
        let said = Applied::new(
            self.runner.read().ledger().height(),
            self.runner.read().ledger().attested(),
        );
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
        let Ok(snapshot) = self.runner.write().ledger_mut().leap(state, encoded) else {
            return Ok(());
        };
        self.runner.write().depot_mut().take(&snapshot)?;
        self.handed = state.height();
        self.enter(handover, &start, done)?;
        // What the next committee consented to up to the state.
        self.restart(Consents::kept(encoded));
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
        if self.runner.read().ledger().awaits() {
            let parts = self.transfer.beat(self.handed);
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
        let parts = self.transfer.beat(self.handed);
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
        if self.runner.read().ledger().awaits() {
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
            if height <= self.handed {
                continue;
            }
            self.handed = height;
            let commands: Vec<Vec<u8>> = self.core.commands(subdag).map(<[u8]>::to_vec).collect();
            let wants = self.runner.read().wants_base(height, &commands);
            let base = wants.then(|| self.core.base(height)).flatten();
            let due = Due::new(time, commands, base);
            // A change of the committee may end the epoch: the consensus
            // learns whether it does before it goes on.
            if let Some(apart) = self.apart.as_mut().filter(|_| !due.names_change()) {
                apart.hand(height, due, (&self.config, &self.vouchers))?;
                continue;
            }
            if self.apart.is_some() {
                // The heights before it, the consensus learns of first.
                self.gather(Waiting::Until, done)?;
                applied.extend(self.due.drain(..));
            }
            let executed = self.runner.write().run(due, &self.config, &self.vouchers)?;
            match self.ran(height, executed, done) {
                Went::On(event) => applied.push(event),
                Went::Ended(handover) => {
                    // The heights the committee commits after the one
                    // that ends its epoch are no heights: the next
                    // committee goes on.
                    self.succeed(handover, done)?;
                    return Ok(Vec::new());
                }
            }
        }
        Ok(applied)
    }

    /// Adds to `done` what became of `height`, which the runner
    /// `executed`, and leaves to the consensus to learn of what the
    /// runner tells it: then the ledger the height left, or the epoch
    /// the height ended, which the consensus goes on to.
    fn ran(&mut self, height: Height, executed: Executed, done: &mut Done) -> Went {
        let (applied, attesting) = executed.applied();
        if attesting == Attesting::Now {
            self.pinned = applied;
        }
        let attested = Attested::new(applied, self.pinned);
        let outline = executed.outline();
        let (settled, ended, told) = executed.parts();
        self.due.extend(told);
        done.settled.push((height, settled));
        if let Some(handover) = ended {
            return Went::Ended(handover);
        }
        self.transfer.applied(height, outline);
        Went::On(Event::Applied(attested))
    }

    /// Adds to `done` what became of the heights the thread that applies
    /// them apart applied, waiting for all it holds with
    /// `Waiting::Until`, and leaves to the consensus to learn of them.
    ///
    /// # Errors
    ///
    /// When the thread stopped, or the state at a checkpoint cannot be
    /// kept.
    fn gather(&mut self, wait: Waiting, done: &mut Done) -> io::Result<()> {
        while let Some((height, executed)) = self
            .apart
            .as_mut()
            .map(|apart| apart.next(wait))
            .transpose()?
            .flatten()
        {
            // The consensus learns of the ledger a height left before
            // what the runner tells it, as of a height applied at once.
            let told = self.due.len();
            match self.ran(height, executed?, done) {
                Went::On(event) => self.due.insert(told, event),
                // It hands the thread no change of the committee: none of
                // its heights ends the epoch.
                Went::Ended(_) => {
                    return Err(io::Error::other("a height applied apart ended the epoch"));
                }
            }
        }
        Ok(())
    }

    /// Applies its heights apart from the consensus from now on, on a
    /// thread that calls `ran` each time it applied one: the member is
    /// then to be told [`Told::Applied`].
    ///
    /// # Errors
    ///
    /// When the thread cannot start.
    pub fn apart(&mut self, ran: impl Fn() + Send + 'static) -> io::Result<()> {
        let name = format!("oleaph-apply-{}", self.node().get());
        self.apart = Some(Apart::thread(self.running(), name, ran)?);
        Ok(())
    }

    /// Starts again from a state whose heights hold `consents`: no
    /// ledger is pinned there yet.
    fn restart(&mut self, consents: Consents) {
        self.runner.write().restart(consents);
        self.pinned = Applied::NONE;
    }

    /// What applies a height apart: its runner, once no one reads it.
    fn running(&self) -> Run {
        let runner = Arc::clone(&self.runner);
        Box::new(move |due, config, vouchers| runner.write().run(due, config, vouchers))
    }

    /// Applies its heights apart from the consensus from now on, but
    /// only as it is told [`Told::Applied`], or once many wait: the same
    /// every time it is told the same, as a simulation tells it.
    pub fn defer(&mut self) {
        self.apart = Some(Apart::held(self.running()));
    }

    /// Goes on to the epoch of `handover`, which starts at the height
    /// the ledger reached.
    fn succeed(&mut self, handover: Handover, done: &mut Done) -> io::Result<()> {
        let ended = self.core.base(self.runner.read().ledger().height());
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
        self.restart(Consents::default());
        self.tracks = Tracks::default();
        let node = self.core.node();
        let others = self.vouchers.committee().members();
        self.others = others.filter(|other| other.ne(&node)).collect();
        self.reach = Reach::default();
        self.waits = Waits::default();
        self.transfer = Transfer::default();
        self.turn = 0;
        done.timer = None;
        done.succeeded = Some(epoch);
        self.due.clear();
        if seated {
            let said = Applied::new(
                self.runner.read().ledger().height(),
                self.runner.read().ledger().attested(),
            );
            let said = Event::Applied(Attested::new(said, Applied::NONE));
            self.due.extend([said, Event::Start]);
        } else {
            self.retired = Some(epoch);
        }
        Ok(())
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
mod tests;
