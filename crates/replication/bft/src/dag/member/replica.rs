//! A member as a node runs it: the [`Member`] told of the messages and
//! the timers of its [`Host`], and the clients that gave it commands
//! told what became of them.
//!
//! Every replica takes writes: a command travels with the next block
//! its member makes, and returns once a height that holds it is
//! applied.

use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, ready};
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_channel::oneshot;
use oleaph_changes::History;
use oleaph_consensus::{
    Duty, Error, FastPath, Members, NodeId, Peer, Reads, Recorded, Replicated, Result, Route,
    Watched,
};
use oleaph_crypto::{Chain, Principal, Signature, SigningKey, VerifyingKey};
use oleaph_feed::{Followable, Followed, Following, Legible, Looked, Unread};
use oleaph_graph::Swap;
use oleaph_idle::Patience;
use oleaph_jobs::{Issuer, ServiceKey};
use oleaph_levels::Release;
use oleaph_rollout::Rollout;
use oleaph_shard::{Applied, Ceiling, FieldedShard, Reading, Shard, ShardId, SpaceId};
use oleaph_storage::{
    AppName, Call, Command, Deadline, Destinations, Digest, Fetched, Fielded, Lacked, MessageId,
    OutcallId, Outcome, Packed, Prefix, Request, Span, Window,
};
use oleaph_turns::Whose;
use oleaph_watches::Watches;
use parking_lot::{Mutex, MutexGuard, RwLock};

use self::desk::Desk;
use self::failures::{failed, misrouted, refused, untaken, unwritten};
pub use self::foreseen::Foreseen;
use self::foreseen::Sighted;
use self::foresight::Foresight;
pub use self::hearsay::Hears;
use self::intake::{Charge, Handed, Intake, Listener, Waiter};
use self::listeners::Listeners;
pub use self::listeners::Parting;
use self::moves::Moves;
use self::room::Room;
pub use self::txn::Txn;
use self::usher::Usher;
use super::super::sync::Arrivals;
use super::{Applying, Course, Done, Handout, Holding, Member, Told, Track};
use crate::checkpoint::{Height, Succession};
use crate::committee::{Change, ChangeCertificate, Domain, Endorsement, Tenure, Vouchers};
use crate::dag::{
    Certificate, Given, Lane, Laned, Message, Picture, Presence, Round, Standing, Supply, Trailed,
    Wait, Weight, Words,
};
use crate::order::{Addressee, Docket, Gist, Ingress, IngressId, Nonce, Order};
use crate::order::{Consented, Division, Founding, Reshaping};
use crate::order::{SignedBatch, SignedIngress};
use crate::rejection::{Rejection, Undone};
use crate::replica::{
    Amendment, AmendmentCertificate, Carried, Certified, Claim, DRIFT, Disallowed, Grounds,
    Handler, LIFETIME, Ledger, Letter, Listed, Lookup, Posted, Question, Receipt, Report, Settled,
    Terms, Turn, Unbrought, Unlisted, given, moment as clocked, statement,
};
use crate::replica::{
    Arrival, Consignment, Delivered, Delivery, Owed, Pass, Publishers, Roster, Sighting, Tenant,
};
use crate::view::Pace;
use crate::view::{Epoch, Time};

/// How many times as long as the first time a member waits for the
/// leaders of a round at most, after waits that ran out.
const LONGEST_WAIT: u32 = 8;

/// How long after a height its member's node still hands out what the
/// shard's apps published there.
const NEWS: Duration = Duration::from_secs(10);

/// What a replica needs from the node it runs on.
///
/// The calls are made while the replica handles an event, so they must
/// not block or call back into the replica: queue the message, arm the
/// timer, and return. The node also calls [`Replica::beat`] now and
/// then, as often as the member was opened to ask again.
pub trait Host: Send + Sync {
    /// Sends `message` to `to`. Delivery may fail: the member asks again
    /// for what it needs.
    fn send(&self, to: NodeId, message: &Message);

    /// Makes `handout` and sends it. That may take long: a host that can does
    /// so where it holds up nothing else the node does.
    fn hand(&self, handout: Handout) {
        if let Some(message) = handout.make() {
            self.send(handout.to(), &message);
        }
    }

    /// Learns that `node`, a member of the committee the replica
    /// follows, is at `peer`, in place of wherever it was:
    /// [`Host::send`] reaches it there from now on.
    fn meet(&self, node: NodeId, peer: &Peer);

    /// What learns of each shard a split of this one made as a height
    /// took a listing, for the node to start a replica of, if it sits
    /// in its committee. Every member learns of the same at the same
    /// height, and again of those the heights hold that it applies
    /// anew when it starts again; of one a state it took is past, the
    /// node learns by [`Replica::issue_of`].
    ///
    /// The node [tells](crate::Parted::tell) once it has the shard on disk: until then
    /// the replica keeps on disk what makes it again, and takes no state of
    /// after the split for its own.
    ///
    /// It learns of the shard before anyone sees by the replica that the
    /// height ran. Whatever applies the height calls it, so it must not
    /// keep the replica alive.
    fn parting(&self) -> Parting;

    /// Takes `posted`, what an app of `space` published or its transactions
    /// told, to hand to those who listen: every member's node is given the same, in the
    /// same order.
    fn post(&self, space: SpaceId, posted: &Posted);

    /// Calls [`Replica::expire`] with `round` once `after` has passed. A
    /// later call replaces the timer.
    fn wake(&self, round: Round, after: Duration);

    /// The key the node signs the ingress it issues with, as a caller
    /// that the shard's writers may name.
    fn caller(&self) -> &SigningKey;

    /// When the member is to apply the heights its consensus commits. One
    /// that applies them apart is to be told of each
    /// ([`Replica::collect`]).
    fn applying(&self) -> Applying {
        Applying::AtOnce
    }

    /// Does `work`, which may take long, where it holds up nothing else the
    /// node does, if there is such a place. Where there is more than it does at
    /// once, they take turns by whose each is.
    ///
    /// # Errors
    ///
    /// When the node shuts down first.
    fn aside<T: Send + 'static>(
        &self,
        _whose: Whose,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> impl Future<Output = Result<T>> + Send {
        ready(Ok(work()))
    }

    /// Does `wait`, in which the thread waits for the member, for seconds if
    /// that moves on to a large state it took. A host that calls the replica
    /// on threads that carry more than the call has the rest go on elsewhere
    /// meanwhile.
    fn stall(wait: &mut dyn FnMut()) {
        wait();
    }

    /// The time on the node's clock, by which the member dates the
    /// blocks it makes.
    fn now(&self) -> Time {
        Time::of(SystemTime::now())
    }
}

/// Whether a replica still runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Health {
    Running,
    /// Its journal failed to write: it might forget what it would send,
    /// so it sends nothing until it is opened again. Why it failed.
    Stopped(Arc<str>),
}

#[derive(Debug)]
struct Inner {
    member: Member,
    /// The highest ledgers it knows a committee certified, the last
    /// it learned of.
    attested: Words,
    /// The round whose leaders it waits for, or after which it waits
    /// briefly, with a timer of the host.
    timed: Option<Wait>,
    health: Health,
    /// Who waits for the ledger to move from where they saw it.
    moving: Moves<Seen>,
    /// The last moment that someone waits for the shard's clock to pass.
    awaited: Option<Deadline>,
}

/// Where a replica's ledger stands: the epoch it follows, what it
/// applied, and what a committee last certified.
type Seen = (
    Epoch,
    crate::vertex::Applied,
    [Option<crate::vertex::Applied>; 2],
);

impl Inner {
    /// Why it takes no command, if it takes none.
    fn check(&self) -> Result<()> {
        if let Health::Stopped(why) = &self.health {
            return Err(Error::Failed(
                format!("the replica stopped: its journal failed to write: {why}").into(),
            ));
        }
        if let Some(epoch) = self.member.retired() {
            return Err(Error::Failed(
                format!("the replica retired: the committee of {epoch} leaves it out").into(),
            ));
        }
        if self.member.awaits() {
            return Err(Error::Failed(
                "the replica awaits the state of its shard".into(),
            ));
        }
        if !self.member.seated() {
            return Err(Error::Failed(
                "the replica follows a committee that does not hold it".into(),
            ));
        }
        Ok(())
    }

    /// Where its ledger stands now.
    fn seen(&self) -> Seen {
        (
            self.member.epoch(),
            self.member.applied(),
            self.attested.applied(),
        )
    }

    /// Whether its next block is to move the shard's clock on, for whoever
    /// waits for that, as it carries nothing else that would.
    fn lags(&mut self) -> bool {
        let closed = self.member.closed();
        self.awaited = self.awaited.filter(|awaited| closed < *awaited);
        self.awaited.is_some() && !self.member.loaded()
    }

    /// Tells whoever waits for the ledger to move, once it moved from
    /// where they saw it.
    fn tell_moves(&mut self) {
        if self.moving.waits() {
            let now = self.seen();
            self.moving.tell(&now);
        }
    }
}

/// A replica of one shard, replicated by the consensus of its
/// committee's DAG.
#[derive(Debug)]
pub struct Replica<H> {
    host: H,
    /// How long it waits for the leaders of a round the first time.
    pace: Pace,
    /// The commands handed in that the member is yet to be given.
    intake: Intake,
    /// The blocks whose signatures it checked ahead lately.
    sighted: Mutex<Sighted>,
    /// Whether it takes in in time what it is sent, as its transport says.
    hearing: Mutex<Standing>,
    /// What it is sent, and what it took in of that.
    arrivals: Arc<Arrivals>,
    /// The commands the node issues that wait to be signed.
    desk: Desk,
    /// Which lane each command handed in waits in.
    usher: Usher,
    room: Room,
    /// Whoever waits for what becomes of a command.
    listeners: Arc<Listeners>,
    /// What the member holds of the shard. Whoever only reads it waits for
    /// no step of the consensus: `inner` is taken before it, if both are.
    holding: Holding,
    /// The members of the committee of its epoch, and where it learned that
    /// those of the committees it followed are. Its transport looks here for
    /// each message that comes, and is not to wait for the member.
    members: RwLock<Members>,
    inner: Mutex<Inner>,
}

impl<H: Host> Replica<H> {
    /// Starts `member` on `host`. `peers` are where the node knows the
    /// members of the committee are. It waits for the leaders of a
    /// round as long as `pace` says the first time, and up to eight
    /// times as long after waits that ran out.
    pub fn start(member: Member, peers: BTreeMap<NodeId, Peer>, pace: Pace, host: H) -> Self {
        let listeners = Arc::new(Listeners::new(host.parting()));
        let audience = Arc::<Listeners>::clone(&listeners);
        let member = member.read_with(Patience::new(H::stall));
        let member = member.applying(host.applying(), audience);
        let holding = member.holding().clone();
        let intake = Intake::of(&member, host.now());
        let usher = Usher::of(&holding);
        let arrivals = member.arrivals();
        let room = Room::of(&member.shard());
        let inner = Inner {
            member,
            attested: Words::default(),
            timed: None,
            health: Health::Running,
            moving: Moves::new(),
            awaited: None,
        };
        let replica = Self {
            host,
            pace,
            intake,
            sighted: Mutex::default(),
            hearing: Mutex::new(Standing::Abreast),
            arrivals,
            desk: Desk::default(),
            usher,
            room,
            listeners,
            holding,
            members: RwLock::new(Members::new(BTreeSet::new(), peers, 0)),
            inner: Mutex::new(inner),
        };
        {
            let started = &mut replica.inner();
            replica.meet(started);
            replica.handle(started, Told::Start);
        }
        replica
    }

    /// What only one thread has at a time.
    fn inner(&self) -> MutexGuard<'_, Inner> {
        Patience::new(H::stall).lock(&self.inner)
    }

    /// Stops the replica, and returns its ledger: what its node opens
    /// the member with again.
    #[must_use]
    pub fn stop(self) -> Ledger {
        let Self { holding, inner, .. } = self;
        drop(holding);
        inner.into_inner().member.stop()
    }

    /// Takes in `message`, which the transport authenticated as `from`'s.
    pub fn receive(&self, from: NodeId, message: Message) {
        self.expects();
        self.receive_all([self.foresee([(from, message)])]);
    }

    /// Checks the signatures `messages` carry, which the transport
    /// authenticated as each sender's, ahead of [`Replica::receive_all`]. It
    /// waits for nobody who holds the replica's state, so a transport may
    /// check the next while the replica takes in the last.
    pub fn foresee(&self, messages: impl IntoIterator<Item = (NodeId, Message)>) -> Foreseen {
        let messages: Vec<(NodeId, Message)> = messages.into_iter().collect();
        let carried = || messages.iter().map(|(_, message)| message);
        if carried().any(Foresight::signed) {
            // A block that came before is not checked again: a member that
            // catches up is sent the same blocks by each of the others.
            let whole = Foresight::whole(carried());
            let mut checked = self.sighted.lock().among(&whole);
            let foresight = self.intake.foresight();
            let now = self.host.now();
            let mut due = Vec::new();
            for message in carried() {
                foresight.gather(message, now, &mut checked, &mut due);
            }
            let _good = foresight.check(due);
            self.sighted.lock().add(whole);
        }
        Foreseen::new(messages)
    }

    /// Takes in each message of `foreseen`, in order, under one hold of its
    /// state: what a transport gathered while the replica was busy.
    pub fn receive_all(&self, foreseen: impl IntoIterator<Item = Foreseen>) {
        let inner = &mut self.inner();
        let mut brought = Vec::new();
        for (from, message) in foreseen.into_iter().flat_map(Foreseen::into_messages) {
            match message.supply() {
                Ok(load) => brought.push((from, load)),
                Err(message) => {
                    self.bring(inner, &mut brought);
                    self.arrivals.take(1);
                    self.handle(inner, Told::Heard(from, message));
                }
            }
        }
        self.bring(inner, &mut brought);
        self.intake.look(&inner.member, self.host.now());
    }

    /// Has the member take in all that was `brought` at once, if anything
    /// was, and leaves none of it.
    fn bring(&self, inner: &mut Inner, brought: &mut Vec<(NodeId, Supply)>) {
        if !brought.is_empty() {
            self.arrivals.take(brought.len());
            self.handle(inner, Told::Supplied(std::mem::take(brought)));
        }
    }

    /// Waits for the leaders of `round` no longer.
    pub fn expire(&self, round: Round) {
        let inner = &mut self.inner();
        inner.timed = inner.timed.filter(|timed| timed.round().ne(&round));
        self.handle(inner, Told::Expired(round));
    }

    /// Learns what became of the heights its member applied apart from its
    /// consensus since it last did ([`Host::applying`]).
    pub fn collect(&self) {
        drop(self.collected());
    }

    /// What it holds, once it learned of every height that whoever hears of
    /// the heights has heard of.
    fn collected(&self) -> MutexGuard<'_, Inner> {
        let mut inner = self.inner();
        self.handle(&mut inner, Told::Applied);
        inner
    }

    /// Asks again for what did not come, and tells the others what the
    /// member holds, for them to send what it missed.
    ///
    /// A shard that rests may be the one to let keys go from its node's
    /// memory ([`Ledger::within`](crate::Ledger::within)), and applies no height that would.
    pub fn beat(&self) {
        let mut inner = self.inner();
        if inner.health != Health::Running {
            return;
        }
        let done = inner.member.beat(self.host.now());
        let _acted = self.act(&mut inner, done);
        drop(inner);
        if let Err(error) = self.holding.gather() {
            self.halt(&mut self.inner(), &error.into());
        }
    }

    /// Why the replica stopped, if it did: it does nothing until it is opened
    /// again.
    #[must_use]
    pub fn halted(&self) -> Option<Arc<str>> {
        match &self.inner().health {
            Health::Stopped(why) => Some(Arc::clone(why)),
            Health::Running => None,
        }
    }

    /// As [`Member::lost`].
    #[must_use]
    pub fn lost(&self) -> Option<String> {
        self.inner().member.lost().map(str::to_owned)
    }

    /// Why the replica does not vote in the committee it is in, if so: its
    /// disk lost something ([`Replica::lost`]), or the key the committee
    /// knows it by.
    #[must_use]
    pub fn mute(&self) -> Option<String> {
        self.inner().member.mute().map(str::to_owned)
    }

    /// Whether the replica keeps up with the rounds the others make
    /// ([`Member::standing`]), and [`hears`](Replica::hears) of them in time:
    /// one behind holds what it is given until it catches up, so a client
    /// gives it to another.
    #[must_use]
    pub fn standing(&self) -> Standing {
        let hearing = *self.hearing.lock();
        match hearing {
            Standing::Behind => Standing::Behind,
            Standing::Abreast => self.inner().member.standing(),
        }
    }

    /// Learns from its transport whether it takes in what the others send it
    /// in time. A member that does not learns late how far they went on: by
    /// what it took in, it may seem to keep up.
    pub fn hears(&self, standing: Standing) {
        *self.hearing.lock() = standing;
    }

    /// The height at which a quorum says that it applied another state than
    /// this replica did, if it does of the last one that it spoke of: the
    /// replica's memory or disk failed it, or it runs another program.
    /// `None` too while it no longer keeps that height, or has yet to reach it.
    #[must_use]
    pub fn strays(&self) -> Option<Height> {
        let applied = self.attested(Weight::Quorum)?.applied();
        let own = self.holding.prove(applied.height(), &Claim::State).ok()??;
        let is_same = own.state(applied.root()).is_ok();
        (!is_same).then_some(applied.height())
    }

    /// Learns from its transport that a message came, and is to be
    /// [handed](Replica::receive_all) to it after those that came before: it
    /// does not ask for what may be in there.
    pub fn expects(&self) {
        self.arrivals.come();
    }

    /// Whether `node` is one of its [members](Replicated::members), found
    /// without waiting for the consensus.
    #[must_use]
    pub fn knows(&self, node: NodeId) -> bool {
        self.members.read().peer(node).is_some()
    }

    /// The one of its [members](Replicated::members) that has the transport
    /// key `key`, found as [`Replica::knows`] does.
    #[must_use]
    pub fn holder(&self, key: &VerifyingKey) -> Option<NodeId> {
        let holds = |(node, peer): (NodeId, &Peer)| (peer.key().key() == key).then_some(node);
        self.members.read().peers().find_map(holds)
    }

    /// The votes `member` gave in the epoch so far ([`Member::votes`]).
    #[must_use]
    pub fn votes(&self, member: NodeId) -> u64 {
        self.inner().member.votes(member)
    }

    /// When the epoch began, by the time that the heights tell
    /// ([`Member::opened`]).
    #[must_use]
    pub fn opened(&self) -> Option<Time> {
        self.inner().member.opened()
    }

    /// The epoch the replica follows.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.inner().member.epoch()
    }

    /// Who vouches for the shard's state now: the committee of the epoch
    /// the replica follows, and the epoch's domain.
    #[must_use]
    pub fn vouchers(&self) -> Vouchers {
        self.inner().member.vouchers().clone()
    }

    /// Each member's last turns in the epoch the replica follows, as
    /// [`Member::tracks`] counts them.
    #[must_use]
    pub fn tracks(&self) -> BTreeMap<NodeId, Track> {
        self.inner().member.tracks().clone()
    }

    /// The members that lead the rounds of the epoch the replica
    /// follows in turn, as [`Member::leading`] tells them.
    #[must_use]
    pub fn leading(&self) -> BTreeSet<NodeId> {
        self.inner().member.leading()
    }

    /// How the epoch the replica follows goes, by its node's clock.
    #[must_use]
    pub fn course(&self) -> Course {
        let now = self.host.now();
        self.inner().member.course(now)
    }

    /// How each epoch after `epoch` began, as far as the replica knows:
    /// for a client that believes the committee of `epoch` to learn who
    /// decides now. It tells `most` of them at the most.
    ///
    /// # Errors
    ///
    /// As [`Member::successions`].
    pub fn successions(&self, epoch: Epoch, most: usize) -> io::Result<Vec<Succession>> {
        self.inner().member.successions(epoch, most)
    }

    /// The replica's word, by its node's clock, that it sits in the epoch
    /// it follows, as [`Member::presence`] gives it.
    #[must_use]
    pub fn presence(&self) -> Option<Presence> {
        let now = self.host.now();
        self.inner().member.presence(now)
    }

    /// Waits until its ledger moves from where it stands as this is
    /// called: the epoch it follows, what it applied, or what a committee
    /// last certified. The wait begins at the call, so a caller that looks
    /// at the replica after it misses no move.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] once it stopped.
    pub fn moves(&self) -> impl Future<Output = Result<()>> + Send + 'static {
        let mut inner = self.inner();
        let seen = inner.seen();
        let moved = (inner.health == Health::Running).then(|| inner.moving.next(seen));
        drop(inner);
        async move {
            let told = match moved {
                Some(moved) => moved.await.ok(),
                None => None,
            };
            told.ok_or_else(|| Error::Failed("the replica stopped".into()))
        }
    }

    /// The time on its node's clock, by which it dates the blocks it
    /// makes: what an ingress given here expires after.
    #[must_use]
    pub fn now(&self) -> Time {
        self.host.now()
    }

    /// The height its ledger is at.
    #[must_use]
    pub fn height(&self) -> Height {
        self.holding.height()
    }

    /// How many bytes of its shard's graph it holds in memory.
    #[must_use]
    pub fn graph_in_memory(&self) -> u64 {
        self.holding.graph_in_memory()
    }

    /// Lets go from memory of pages of its shard's graph that were not looked
    /// at since the last call, until they take no more than `room` bytes:
    /// they go to `swap`, and come back once they are looked at. Heights
    /// apply between steps. It blocks while it writes them.
    ///
    /// # Errors
    ///
    /// When they cannot be written: they stay then.
    pub fn shed_graph(&self, swap: &Arc<Swap>, room: u64) -> io::Result<()> {
        self.holding.shed_graph(swap, room)
    }

    /// This replica's consent to `change`, which ends the epoch it
    /// follows: one of the endorsements a [`ChangeCertificate`] needs.
    ///
    /// # Errors
    ///
    /// As [`Consent::endorse`](crate::dag::Consent::endorse).
    pub fn endorse(&self, change: &Change) -> std::result::Result<Endorsement, Rejection> {
        self.holding.consent(|consent| consent.endorse(change))
    }

    /// The release that `member` said it runs, along with its key for the epoch
    /// after, if it posted one ([`Replica::renew`]).
    #[must_use]
    pub fn runs(&self, member: NodeId) -> Option<Release> {
        self.holding.consent(|consent| consent.runs(member))
    }

    /// Whether the heights this replica applied in its epoch hold its
    /// own endorsement of `change`, through [`Replica::second`].
    #[must_use]
    pub fn seconded(&self, change: &Change) -> bool {
        self.holding.consent(|consent| consent.seconded(change))
    }

    /// Endorses `change` through the shard's blocks, and waits until a
    /// height holds the endorsement: once a quorum of the committee
    /// endorsed one change so, each member offers it, with their
    /// signatures, and the committee commits it as [`Replica::change`]
    /// does.
    ///
    /// # Errors
    ///
    /// As [`Replica::endorse`], or [`Replica::offer`].
    pub async fn second(&self, change: Change) -> Result<()> {
        let endorsed = self.endorse(&change);
        let endorsement = endorsed.map_err(refused)?;
        self.endorsed(&Order::Endorse(change, endorsement)).await
    }

    /// Posts the key this replica votes with in `tenure` through the
    /// shard's blocks, unless a height holds it, and waits until one does.
    /// Every other member that sees it posts its own: the change that ends
    /// the epoch ([`Replica::renewed`]), or the split
    /// ([`Replica::division`]), is to name them.
    ///
    /// # Errors
    ///
    /// When the key cannot be drawn or kept, the committee does not hold
    /// this replica, or as [`Replica::offer`].
    pub async fn renew(&self, tenure: Tenure) -> Result<()> {
        let renewal = {
            let mut inner = self.inner();
            if self.holding.consent(|consent| consent.renewed_for(tenure)) {
                return Ok(());
            }
            inner.member.renewal(tenure)
        };
        let order = renewal.map_err(|error| Error::Failed(error.into()))?;
        self.endorsed(&order.map_err(refused)?).await
    }

    /// `change` with the members of the committee of now under the keys
    /// they posted: what a replica is to endorse
    /// ([`Consent::renewed`](crate::dag::Consent::renewed)).
    #[must_use]
    pub fn renewed(&self, change: &Change) -> Option<Change> {
        self.holding.consent(|consent| consent.renewed(change))
    }

    /// Whether the heights this replica applied in its epoch hold its
    /// own endorsement of `reshaping`, through [`Replica::reshape`].
    #[must_use]
    pub fn reshapes(&self, reshaping: &Reshaping) -> bool {
        self.holding.consent(|consent| consent.reshapes(reshaping))
    }

    /// Each split, handover and founding that a quorum of the committee
    /// endorsed through [`Replica::reshape`] in the heights this replica applied
    /// in its epoch, with their signatures: what the registry takes to
    /// record it.
    #[must_use]
    pub fn reshaped(&self) -> Vec<Consented> {
        let shard = self.holding.ledger().shard().clone();
        self.holding.consent(|consent| consent.reshaped(&shard))
    }

    /// Whether the shard, as this replica applied it, is to split: an
    /// import's sender asked so, or its state is above `ceiling`.
    #[must_use]
    pub fn outgrows(&self, ceiling: Ceiling) -> bool {
        let point = self.holding.split_point((ceiling, Ceiling::GRAPH));
        matches!(point, Ok(Some(_)))
    }

    /// Whether a shard that [outgrows](Self::outgrows) `ceiling` is to split
    /// now: every member posted the key it votes with in the new shard
    /// ([`Replica::renew`]), or the shard waited for long enough
    /// ([`Ceiling::waiting`]). One that posted none has no vote there until
    /// that shard's committee knows it by another key.
    #[must_use]
    pub fn is_split_due(&self, ceiling: Ceiling) -> bool {
        let tenure = Tenure::Heir(self.shard().epoch());
        let late = (ceiling.waiting(), Ceiling::GRAPH.waiting());
        self.has_all(tenure, None) || matches!(self.holding.split_point(late), Ok(Some(_)))
    }

    /// Whether this replica need wait for no more keys to endorse a split of
    /// the shard with: every member posted its own, or it endorsed the one of
    /// [`Replica::division`] already.
    #[must_use]
    pub fn knows_heirs(&self, ceiling: Ceiling) -> bool {
        let tenure = Tenure::Heir(self.shard().epoch());
        self.has_all(tenure, self.division(ceiling).map(Reshaping::Split))
    }

    /// The same to found `shard` with, of [`Replica::founding`] in `round`.
    #[must_use]
    pub fn knows_founders(&self, shard: ShardId, round: u64) -> bool {
        let founding = self.founding(shard, round).map(Reshaping::Found);
        self.has_all(Tenure::Founder(round), founding)
    }

    /// Whether every member posted its key for `tenure`, or this replica
    /// endorsed `made`.
    fn has_all(&self, tenure: Tenure, made: Option<Reshaping>) -> bool {
        let is_made = made.is_some_and(|made| self.reshapes(&made));
        is_made
            || self
                .holding
                .consent(|consent| consent.all_renewed_for(tenure))
    }

    /// The split of the shard to endorse, as this replica applied it,
    /// if an import's sender asked one or its state is above `ceiling`:
    /// the one the most members endorse already, if any does, so that
    /// the members' endorsements gather into one, or else at the key
    /// the sender asked, or else at the key that halves the state. `None`
    /// also until enough members posted the keys they vote with in the new
    /// shard ([`Replica::renew`]).
    #[must_use]
    pub fn division(&self, ceiling: Ceiling) -> Option<Division> {
        let (at, shard) = self.holding.split_point((ceiling, Ceiling::GRAPH)).ok()??;
        self.holding.consent(|consent| consent.division(&shard, at))
    }

    /// The shard to found beside this one, `shard`, that this replica is to
    /// endorse, as the directory asked it in `round`: the one the most members
    /// endorse already, if any does, or else one with the keys they posted for
    /// it. `None` until enough members posted those ([`Replica::renew`]).
    #[must_use]
    pub fn founding(&self, shard: ShardId, round: u64) -> Option<Founding> {
        let beside = self.shard().id();
        self.holding
            .consent(|consent| consent.founding((shard, beside), round))
    }

    /// The members that seem to have stopped, whose turns come last.
    fn silent(&self) -> BTreeSet<NodeId> {
        self.inner().member.silent()
    }

    /// The first moment a height would do something the shard's apps asked
    /// for, whatever commands it holds: fire a timer, deliver a message,
    /// or tell that the web gave no answer. `None` when they wait for
    /// nothing.
    #[must_use]
    pub fn errand(&self) -> Option<Deadline> {
        self.holding.errand()
    }

    /// The requests to the web the shard's apps await answers to that this
    /// member is to send, and when: what comes back it gives the shard
    /// with [`Replica::answer`].
    #[must_use]
    pub fn requests(&self) -> Vec<(Question, Request, Turn)> {
        self.holding.requests(&self.silent())
    }

    /// The messages the shard's apps sent to keys of other shards, for
    /// this member to carry there with [`Replica::sent`], and when.
    #[must_use]
    pub fn letters(&self) -> Vec<Letter> {
        self.holding.letters(&self.silent())
    }

    /// The handlers of the shard's apps whose keys lie on several shards,
    /// for this member to run there, and when. The shard takes no other
    /// call that hands an app an answer.
    #[must_use]
    pub fn handlers(&self) -> Vec<Handler> {
        self.holding.handlers(&self.silent())
    }

    /// `call`, which may reach several shards, with what the web answered it, as
    /// this member's shard keeps that for it until it is done: `None` when nothing
    /// did.
    #[must_use]
    pub fn recalled(&self, call: &Call) -> Option<Call> {
        self.holding.ledger().recalled(call)
    }

    /// The proof on which the shard of their keys takes the messages sent as
    /// `among`, at most [`Letter::MOST`], with those it shows: the ones that this
    /// shard's committee vouches an app here sent ([`Replica::carry`]), and
    /// no more than go in a batch together. `None` when it vouches for none of
    /// them yet.
    #[must_use]
    pub fn sent(&self, among: BTreeSet<OutcallId>) -> Option<(BTreeSet<OutcallId>, Vec<u8>)> {
        let claim = Claim::Sent(among);
        let certified = self.certify(&claim, Weight::Quorum)?;
        let Claim::Sent(mut ids) = claim else {
            return None;
        };
        ids.retain(|id| certified.claims_sent(*id));
        if ids.is_empty() {
            return None;
        }
        let proof = Carried::Sent(ids.clone(), certified).encode().ok()?;
        let half = ids.len().div_ceil(2);
        let fits = (..=SignedBatch::ROOM).contains(&proof.len());
        if fits || half == ids.len() {
            return Some((ids, proof));
        }
        self.sent(ids.into_iter().take(half).collect())
    }

    /// Which of the messages `ids`, sent to apps of the shard, came to
    /// something here.
    #[must_use]
    pub fn took(&self, ids: &BTreeSet<MessageId>) -> BTreeSet<MessageId> {
        self.holding.took(ids)
    }

    /// Hands the apps of the shard that sent messages `ids` the replies that
    /// `certified`, from the shard that took them, shows.
    ///
    /// # Errors
    ///
    /// As [`Replica::carry`].
    pub async fn hand(&self, mut ids: BTreeSet<MessageId>, certified: Certified) -> Result<()> {
        ids.retain(|id| certified.claims_taken(*id));
        let carried = Carried::Taken(ids, certified).encode();
        let carried = carried.map_err(|error| Error::Failed(error.to_string().into()))?;
        self.carry(carried).await
    }

    /// Gives the shard `carried`, a proof from another as
    /// [`Order::Carry`] holds it, and waits until a height holds it.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`] when it brings a message for keys the shard does
    /// not hold; when it proves nothing else the shard would take now, before
    /// any height holds it or once one does, or as [`Replica::offer`].
    pub async fn carry(&self, carried: Vec<u8>) -> Result<()> {
        let refused = |why: Disallowed| Error::Failed(why.to_string().into());
        // Anyone may bring a proof: what is none goes in no block.
        self.holding.takes(&carried).map_err(|why| match why {
            Unbrought::Astray => misrouted(self.shard()),
            Unbrought::Disallowed(why) => refused(why),
        })?;
        let settled = self.submit(&Order::Carry(carried)).await?;
        if settled == Settled::Carried {
            Ok(())
        } else if let Settled::Disallowed(why) = settled {
            Err(refused(why))
        } else {
            Err(Error::Failed("no height took the proof".into()))
        }
    }

    /// The places that the app which asked `question` may call: none if they
    /// cannot be read.
    #[must_use]
    pub fn destinations(&self, question: &Question) -> Destinations {
        self.holding.read(|state| question.destinations(state.kv()))
    }

    /// Gives the shard `fetched`, what came back to this member for the
    /// request of `question`, and waits until a height holds it. Once one
    /// member more than may be faulty gave the same, the app is handed it.
    ///
    /// # Errors
    ///
    /// When this node sits in no committee, no app awaits the answer, or
    /// as [`Replica::offer`].
    pub async fn answer(&self, question: &Question, fetched: Fetched) -> Result<()> {
        let answer = given(question, fetched);
        let signed = self.countersign(|domain| statement(&answer, domain));
        let (node, signature) = signed.map_err(refused)?;
        let by = Endorsement::new(node, signature);
        let settled = self.submit(&Order::Answer(answer, by)).await?;
        if settled == Settled::Answered {
            return Ok(());
        }
        Err(Error::Failed(
            format!("the answer settled as {settled:?}").into(),
        ))
    }

    /// The last version of each app that some people got before everybody
    /// did, and how far it is: of the shard's own apps, and of those of the
    /// spaces that share it with a version on its way.
    #[must_use]
    pub fn rollouts(&self) -> Vec<(Option<Tenant>, AppName, Rollout)> {
        self.holding.rollouts()
    }

    /// The last such version of `app`, of an area or of the shard's own, if it
    /// had one.
    ///
    /// # Errors
    ///
    /// When the state cannot be read.
    pub fn rollout(
        &self,
        app: (Option<&Prefix>, &AppName),
    ) -> std::result::Result<Option<Rollout>, Undone<Disallowed>> {
        self.holding.rollout(app)
    }

    /// Reports what this member found of a new version of an app, and waits
    /// until a height holds it, unless one did. Once one member more than may
    /// be faulty reported the same, the shard acts on it.
    ///
    /// # Errors
    ///
    /// When this node sits in no committee, the version is past what the
    /// report says of it, or as [`Replica::offer`].
    pub async fn report(&self, report: &Report) -> Result<()> {
        if self.holding.reported(report) {
            return Ok(());
        }
        let report = report.encode();
        let signed = self.countersign(|domain| Report::statement(&report, domain));
        let (node, signature) = signed.map_err(refused)?;
        let by = Endorsement::new(node, signature);
        let settled = self.submit(&Order::Report(report, by)).await?;
        if settled == Settled::Reported {
            return Ok(());
        }
        Err(Error::Failed(
            format!("the report settled as {settled:?}").into(),
        ))
    }

    /// Endorses `reshaping` through the shard's blocks, and waits until
    /// a height holds the endorsement: once a quorum of the committee
    /// endorsed one so, [`Replica::reshaped`] has it.
    ///
    /// # Errors
    ///
    /// As [`Consent::reshape`](crate::dag::Consent::reshape), or
    /// [`Replica::offer`].
    pub async fn reshape(&self, reshaping: Reshaping) -> Result<()> {
        let endorsed = self.holding.consent(|consent| consent.reshape(&reshaping));
        let endorsement = endorsed.map_err(refused)?;
        self.endorsed(&Order::Reshape(reshaping, endorsement)).await
    }

    /// Submits `endorsement`, an order that endorses, and waits until a
    /// height holds it.
    async fn endorsed(&self, endorsement: &Order) -> Result<()> {
        let settled = self.submit(endorsement).await?;
        if settled == Settled::Endorsed {
            return Ok(());
        }
        Err(Error::Failed(
            format!("the endorsement settled as {settled:?}").into(),
        ))
    }

    /// Submits `change`, which ends the epoch, and waits until a height
    /// holds it. The committee of the epoch it starts goes on from that
    /// height; this replica goes on in it, or retires if that committee
    /// leaves it out.
    ///
    /// # Errors
    ///
    /// When the committee cannot make the change, or committed another
    /// first, or as [`Replica::offer`].
    pub async fn change(&self, change: ChangeCertificate) -> Result<Epoch> {
        let admitted = self.holding.consent(|consent| consent.admits(&change));
        admitted.map_err(refused)?;
        let settled = self.submit(&Order::Change(change)).await?;
        if let Settled::Change(epoch) = settled {
            return Ok(epoch);
        }
        if let Settled::Refused(rejection) = settled {
            return Err(refused(rejection));
        }
        Err(Error::Failed(
            format!("the change settled as {settled:?}").into(),
        ))
    }

    /// The heights the replica applied after `after`, up to about `bytes`
    /// of them and one at least, with the certificates of heights after
    /// `shown` they reach, for its node to keep a record of: none when the
    /// member holds no trail ([`Member::trailing`]). It lets go of those up
    /// to `after` and `shown`, which the record has.
    #[must_use]
    pub fn trailed(&self, after: Height, shown: Height, bytes: u64) -> Option<Trailed> {
        self.collected().member.trailed(after, shown, bytes)
    }

    /// How many bytes of the heights it applied the replica holds for its
    /// node's record, which may not have them yet: none when the member
    /// holds no trail ([`Member::trailing`]).
    #[must_use]
    pub fn unrecorded(&self) -> u64 {
        self.collected().member.unrecorded()
    }

    /// The domain of the shard's first epoch, which no other shard has: what
    /// a record of the shard goes by.
    #[must_use]
    pub fn founded(&self) -> Domain {
        self.inner().member.founded()
    }

    /// The state the replica kept last, if its trail goes on from there.
    #[must_use]
    pub fn picture(&self) -> Option<Picture> {
        self.collected().member.picture()
    }

    /// Has the committee make a height, whatever else there is to decide,
    /// so that it signs the time ([`Order::Tick`]).
    ///
    /// # Errors
    ///
    /// When the replica takes no command.
    pub async fn tick(&self) -> Result<()> {
        self.submit(&Order::Tick).await.map(drop)
    }

    /// How far its ledger's clock is past, if that is past `moment` or
    /// there is no waiting for it to be. If not, the member hurries it.
    fn closing(&self, moment: Deadline) -> Option<Deadline> {
        let latest = clocked(self.host.now().after(DRIFT));
        let inner = &mut self.inner();
        let closed = inner.member.closed();
        if closed >= moment || latest < moment || inner.check().is_err() {
            return Some(closed);
        }
        inner.awaited = inner.awaited.max(Some(moment));
        self.press(inner);
        None
    }

    /// Gives the member a tick of the shard's clock for its next block, if
    /// it [lags](Inner::lags).
    fn press(&self, inner: &mut Inner) {
        if inner.check().is_err() || !inner.lags() {
            return;
        }
        if let Ok(tick) = Given::new(Order::Tick.encode()) {
            self.step(inner, Told::given(tick));
        }
    }

    /// The highest ledger the replica knows as many members of a
    /// committee as `weight` asks for say they applied, with their word: of
    /// the committee of its epoch, or of the one before until that one
    /// certifies.
    #[must_use]
    pub fn attested(&self, weight: Weight) -> Option<Certificate> {
        self.inner().attested.of(weight).cloned()
    }

    /// A proof of `claim` and the committee's certificate of the state
    /// it shows, if as many members as `weight` asks for say they applied
    /// one of the last few ledgers of the replica. Another shard takes only
    /// a quorum's.
    #[must_use]
    pub fn certify(&self, claim: &Claim, weight: Weight) -> Option<Certified> {
        self.certify_each(std::slice::from_ref(claim), weight)?
            .pop()
    }

    /// The proof that [`Replica::certify`] gives, once it `shows` what is
    /// asked of it: `None` when the replica stops before.
    pub async fn certify_once(
        &self,
        claim: &Claim,
        weight: Weight,
        shows: impl Fn(&Certified) -> bool + Send,
    ) -> Option<Certified> {
        loop {
            // The wait begins before the look, so that it misses no move.
            let moved = self.moves();
            if let Some(certified) = self.certify(claim, weight).filter(&shows) {
                return Some(certified);
            }
            moved.await.ok()?;
        }
    }

    /// Proofs of the keys each of `windows` asks for, all of one state the
    /// committee certified, for a shard that follows this one as its
    /// registry, or acts on what it holds: if a quorum says it applied one
    /// of the last few ledgers of the replica, and there are at most 16
    /// windows.
    #[must_use]
    pub fn listed(&self, windows: &[Window]) -> Option<Listed> {
        let claims: Vec<_> = windows.iter().cloned().map(Claim::Keys).collect();
        Listed::new(self.certify_each(&claims, Weight::Quorum)?)
    }

    /// What [`Replica::listed`] gives, once a quorum says so at `moment` or
    /// later. A shard that no one writes to rests, and says nothing: this
    /// has it make a height, as [`Replicated::pledge`] does. `None` when the
    /// replica stops before.
    pub async fn listed_since(&self, windows: &[Window], moment: Deadline) -> Option<Listed> {
        self.attested_since(moment).await?;
        self.listed(windows)
    }

    /// Waits until a quorum vouches for a ledger at `moment` or later: `None`
    /// when the replica stops before.
    async fn attested_since(&self, moment: Deadline) -> Option<()> {
        loop {
            // The wait begins before the look, so that it misses no move.
            let moved = self.moves();
            let said = self.attested(Weight::Quorum);
            if said.map_or(Deadline::ZERO, |said| clocked(said.time())) >= moment {
                return Some(());
            }
            let _closed = self.closing(moment);
            moved.await.ok()?;
        }
    }

    /// A proof of each of `claims`, all of one ledger, with the
    /// committee's certificate of it, if as many members as `weight` asks
    /// for say they applied it.
    fn certify_each(&self, claims: &[Claim], weight: Weight) -> Option<Vec<Certified>> {
        let certificate = self.attested(weight)?;
        // The ledger may have moved on since the certificate: it proves
        // against the state of the certificate's height, which it keeps
        // for a few heights.
        let height = certificate.applied().height();
        let certified = claims.iter().map(|claim| {
            let proof = self.holding.prove(height, claim).ok()??;
            Some(Certified::new(proof, certificate.clone()))
        });
        certified.collect()
    }

    /// The terms the shard decides its parts of transactions across
    /// shards on, as of the last height this replica applied.
    #[must_use]
    pub fn terms(&self) -> Terms {
        self.holding.terms()
    }

    /// This replica's consent to `amendment`: one of the signatures an
    /// [`AmendmentCertificate`] needs. The ledger makes it only if it
    /// amends the terms of [`Replica::terms`].
    ///
    /// # Errors
    ///
    /// As [`Replica::countersign`].
    pub fn consent(
        &self,
        amendment: &Amendment,
    ) -> std::result::Result<(NodeId, Signature), Rejection> {
        self.countersign(|domain| amendment.statement(domain))
    }

    /// This replica's signature on what `statement` makes of the domain
    /// of its epoch, as a member of that epoch's committee.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when the committee of its epoch does not
    /// hold it.
    pub fn countersign(
        &self,
        statement: impl FnOnce(Domain) -> Vec<u8>,
    ) -> std::result::Result<(NodeId, Signature), Rejection> {
        self.holding
            .consent(|consent| consent.countersign(statement))
    }

    /// Submits `certificate`, an amendment to the shard's terms, and
    /// waits until a height holds it: the serial of the terms it made.
    ///
    /// # Errors
    ///
    /// When the committee did not sign it, or it amends other terms, or
    /// as [`Replica::offer`].
    pub async fn amend(&self, certificate: AmendmentCertificate) -> Result<u64> {
        let signed = self.holding.consent(|consent| consent.amends(&certificate));
        signed.map_err(refused)?;
        let order = certificate.order().map_err(unwritten)?;
        let settled = self.submit(&order).await?;
        if let Settled::Amended(serial) = settled {
            return Ok(serial);
        }
        if let Settled::Refused(rejection) = settled {
            return Err(refused(rejection));
        }
        Err(Error::Failed(
            format!("the amendment settled as {settled:?}").into(),
        ))
    }

    /// The registry's version the shard would take from `listed`, as of
    /// the last height this replica applied: one later than its terms
    /// follow. A member offers only a listing that brings one.
    ///
    /// # Errors
    ///
    /// Why the ledger would not take it now.
    pub fn listing(&self, listed: &Listed) -> std::result::Result<u64, Unlisted> {
        self.holding.listing(listed)
    }

    /// The shards that `listed` proves its registry records splits of this
    /// one to have made, or founded beside it, earliest first of each: its
    /// node replicates them, though it took the state past the height that
    /// made one rather than make it.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn issue_of(&self, listed: &Listed) -> std::result::Result<Vec<ShardId>, Unlisted> {
        self.holding.issue_of(listed)
    }

    /// Submits `listed`, proofs of what the registry the shard's terms
    /// follow lists for it, and waits until a height holds it: the
    /// version of the registry the terms follow then.
    ///
    /// # Errors
    ///
    /// When the ledger does not take the proofs, or as
    /// [`Replica::offer`].
    pub async fn list(&self, listed: &Listed) -> Result<u64> {
        let order = listed.order().map_err(unwritten)?;
        let settled = self.submit(&order).await?;
        if let Settled::Listed(version, _) = settled {
            return Ok(version);
        }
        Err(untaken(&settled))
    }

    /// Submits `succession`, the word of a committee the shard's terms believe
    /// that its epoch ended ([`Terms::heeded`]), and waits
    /// until a height holds it: the epoch of the committee they believe
    /// then.
    ///
    /// # Errors
    ///
    /// When the ledger does not take it, as when it took it already, or as
    /// [`Replica::offer`].
    pub async fn succeed(&self, succession: &Succession) -> Result<Epoch> {
        let mut bytes = Vec::new();
        succession.encode(&mut bytes).map_err(unwritten)?;
        let settled = self.submit(&Order::Succeed(bytes)).await?;
        if let Settled::Succeeded(epoch) = settled {
            return Ok(epoch);
        }
        Err(untaken(&settled))
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last height this replica applied.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.holding.status(id, expiry)
    }

    /// What became of the ingress `id`, which expires at `expiry`, once
    /// a height this replica applies settles it: [`Lookup::Pending`]
    /// only if the replica stops or takes its state from the others
    /// first. The caller bounds how long it waits.
    pub async fn watch(&self, id: IngressId, expiry: Time) -> Lookup {
        let receiver = match self.listeners.watch(&self.holding, (id, expiry)) {
            Ok(receiver) => receiver,
            Err(lookup) => return lookup,
        };
        receiver.await.unwrap_or(Lookup::Pending)
    }

    /// Signs `command` as an ingress of this node's caller, together with
    /// others that wait for the member's next block but one, offers it as
    /// [`Replica::offer`] does, and waits for what became of it: of a call that
    /// awaits an answer, until it is done.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn issue(&self, command: Vec<u8>) -> Result<Settled> {
        let ingress = self.draft(command);
        let sought = (ingress.id(), ingress.expiry());
        let settled = self.issue_drafted(ingress).await?;
        self.answered(sought, settled).await
    }

    /// What became of the ingress that is `sought`, which a height `settled` so: of
    /// one that awaits an answer, once it is done.
    async fn answered(&self, (id, expiry): (IngressId, Time), settled: Settled) -> Result<Settled> {
        if settled != Settled::Awaiting {
            return Ok(settled);
        }
        match self.watch(id, expiry).await {
            Lookup::Settled(receipt) => Ok(Settled::Repeated(receipt)),
            Lookup::Pending | Lookup::Expired | Lookup::Forgotten => Err(Error::Failed(
                "the outcome is unknown: the replica went on without the blocks that tell".into(),
            )),
        }
    }

    /// Issues `ingress`, and waits until a height ran it.
    async fn issue_drafted(&self, ingress: Ingress) -> Result<Settled> {
        if ingress.command().len() > SignedBatch::ROOM {
            let whom = self.addressee();
            return self
                .offer(SignedIngress::sign(self.host.caller(), &whom, ingress))
                .await;
        }
        let place = self.room.place(Lane::Node, ingress.command().len())?;
        // The ledger finds the request it may carry checked already.
        let asked = self.intake.foresight().asked(&ingress, self.host.now());
        let (sender, receiver) = oneshot::channel();
        match self
            .desk
            .put((ingress, asked), Listener::new(sender, place))
        {
            Charge::First => self.draw(&mut self.inner()),
            // They are signed with the first.
            Charge::After => {}
        }
        self.hear(receiver).await
    }

    /// Signs the commands on the desk and gives them to the member, once
    /// none it was given waits for its next block: until then they would
    /// wait there too, and others may come to go under the same
    /// signature. If the member takes none, whoever waits for them hears
    /// no more.
    fn draw(&self, inner: &mut Inner) {
        // One that takes no command will make no block to wait for.
        let good = inner.check().is_ok();
        if good && inner.member.loaded() {
            return;
        }
        // The first that comes to the desk from here on draws again.
        let now = self.host.now();
        let foresight = Foresight::of(&inner.member, now);
        let signed = self.desk.sign((self.host.caller(), now), &foresight);
        if good && !signed.is_empty() {
            self.give(inner, signed);
        }
    }

    /// Issues `command`, a decision on a transaction across shards, or one
    /// the shard's rules take on proofs, with the `grounds` it needs, as [`Replica::issue`] does.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`], and when a proof is too long to carry.
    pub async fn issue_grounded(&self, command: Vec<u8>, grounds: &Grounds) -> Result<Settled> {
        let ingress = self.draft(command);
        let sought = (ingress.id(), ingress.expiry());
        let signed = SignedIngress::sign(self.host.caller(), &self.addressee(), ingress);
        let order = grounds.order(signed);
        let order = order.map_err(|error| Error::Failed(error.to_string().into()))?;
        let settled = self.submit(&order).await?;
        self.answered(sought, settled).await
    }

    /// Whom a client that believes what this member does signs an ingress for.
    #[must_use]
    pub fn addressee(&self) -> Addressee {
        self.inner().member.addressee()
    }

    /// `command` as an ingress of this node's caller, yet to be signed.
    fn draft(&self, command: Vec<u8>) -> Ingress {
        let expiry = self.host.now().after(LIFETIME);
        let sender = Principal::of(&self.host.caller().verifying_key());
        Ingress::new(expiry, Nonce::fresh(), sender, command)
    }

    /// Checks, by the replica's clock, that whoever `call` names as its
    /// caller signed the request it carries, which asks for this very call.
    ///
    /// # Errors
    ///
    /// Why the shard does not take it as theirs.
    pub fn vouches(&self, call: &Call) -> std::result::Result<(), Disallowed> {
        self.holding.vouches(call, self.host.now())
    }

    /// The CI services whose jobs may put versions of the shard's apps, or of
    /// those of the spaces that share it. Each
    /// member is to look at the keys that these list, and
    /// [tell](Self::saw) of them.
    #[must_use]
    pub fn issuers(&self) -> Vec<Issuer> {
        // One that cannot read its keys stops at the next height.
        self.holding.issuers().unwrap_or_default()
    }

    /// How long ago this member said that it saw `key` of `issuer`, by the
    /// state after the last height it applied: `None` if it did not, or if its
    /// word counts no more.
    #[must_use]
    pub fn since_saw(&self, issuer: &Issuer, key: &ServiceKey) -> Option<Duration> {
        let last = self.holding.last_saw(issuer, key)?.get();
        let since = self.host.now().get().saturating_sub(last);
        Some(Duration::from_nanos(since))
    }

    /// Tells the shard that this member saw `key` on the list of `issuer` just
    /// now, and waits until a height holds it.
    ///
    /// # Errors
    ///
    /// When this node sits in no committee, the shard has no use for the key,
    /// or as [`Replica::offer`].
    pub async fn saw(&self, issuer: Issuer, key: ServiceKey) -> Result<()> {
        let sighting = Sighting::new(issuer, key, self.host.now()).encode();
        let signed = self.countersign(|domain| Sighting::statement(&sighting, domain));
        let (node, signature) = signed.map_err(refused)?;
        let by = Endorsement::new(node, signature);
        let settled = self.submit(&Order::Seen(sighting, by)).await?;
        if settled == Settled::Seen {
            return Ok(());
        }
        Err(failed(&settled))
    }

    /// Gives the shard `delivery`, which a job brought, and waits until a
    /// height holds it, unless the shard would not take it as it stands.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn deliver(&self, delivery: Delivery) -> Result<Delivered> {
        self.hand_in(&Arrival::Own(delivery)).await
    }

    /// As [`Replica::deliver`], of a step for an app of `tenant`, a space that
    /// shares the shard.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn consign(&self, tenant: Tenant, step: Consignment) -> Result<Delivered> {
        self.hand_in(&Arrival::Of(tenant, Box::new(step))).await
    }

    async fn hand_in(&self, arrival: &Arrival) -> Result<Delivered> {
        // Anyone may bring one: what the shard has no use for goes in no
        // block.
        match self.holding.awaits(arrival, self.host.now()) {
            Ok(Owed::Something) => {}
            Ok(Owed::Nothing) => return Ok(Delivered::Taken),
            Err(Undone::Refused(why)) => return Ok(Delivered::Refused(why)),
            Err(Undone::Fault(fault)) => return Err(Error::Failed(fault.into())),
        }
        let arrival = arrival.encode().map_err(unwritten)?;
        match self.submit(&Order::Deliver(arrival)).await? {
            Settled::Delivered => Ok(Delivered::Taken),
            Settled::Applied(applied) => Ok(Delivered::Applied(applied)),
            Settled::Disallowed(why) => Ok(Delivered::Refused(why)),
            settled @ (Settled::Garbled | _) => Err(failed(&settled)),
        }
    }

    /// Which parts of the version of `pass` its bringer is to send, each with
    /// one that the shard holds to pack it over, by the state after the last
    /// height this member applied: `None` if there is no such pass.
    #[must_use]
    pub fn lacked_for(&self, pass: Pass) -> Option<Vec<Lacked>> {
        self.holding.ledger().apps().lacked_for(pass)
    }

    /// Who may put versions of the shard's apps without a controller's key,
    /// by that state.
    #[must_use]
    pub fn publishers(&self) -> Publishers {
        self.holding
            .ledger()
            .apps()
            .publishing()
            .publishers()
            .clone()
    }

    /// The same of the apps of the space of `area`, which shares the shard, and
    /// how often the live version of each that one publishes changed.
    ///
    /// # Errors
    ///
    /// When the state cannot be read.
    pub fn roster(&self, area: &Prefix) -> std::result::Result<Roster, Undone<Disallowed>> {
        self.holding.roster(area)
    }

    /// How often the live version of `app` has changed, by that state: what a
    /// job says, and a controller who approves a version, so that neither
    /// undoes a change they did not know of.
    #[must_use]
    pub fn turn(&self, app: &AppName) -> u64 {
        self.holding.ledger().apps().publishing().turn(app)
    }

    /// The newest changes of the versions of `app`, of the space of an area that
    /// shares the shard or of the shard's own, by that state.
    ///
    /// # Errors
    ///
    /// When the state cannot be read.
    pub fn history(
        &self,
        app: (Option<&Prefix>, &AppName),
    ) -> std::result::Result<History, Undone<Disallowed>> {
        self.holding.history(app)
    }

    /// Which of `parts` the shard does not hold, each with one it holds to pack
    /// it over, if they are in their order those of the `next` version of an
    /// app, of an area or of the shard's own. By the state after the last
    /// height this member applied.
    #[must_use]
    pub fn lacked(
        &self,
        next: Option<(Option<&Prefix>, &AppName)>,
        parts: &[Digest],
    ) -> Vec<Lacked> {
        self.holding.lacked(next, parts)
    }

    /// The part of an app's body of `digest`, packed as the shard holds it.
    #[must_use]
    pub fn part(&self, digest: Digest) -> Option<Packed> {
        self.holding.part(digest)
    }

    /// Whether a guest of this node may read what the shard holds of each of
    /// `spans`, as the shard's rules have it: someone its operator does not
    /// know, who holds the last key of `chain`, if it showed whom it speaks
    /// for. A guest asks a shard that takes none in vain, even for no spans.
    ///
    /// # Errors
    ///
    /// When it may not, or the state cannot be read.
    pub fn shows(
        &self,
        chain: Option<&Chain>,
        spans: &[Span],
    ) -> std::result::Result<(), Undone<Disallowed>> {
        self.holding.shows(chain, self.host.now(), spans)
    }

    /// Whether whoever `order`, the bytes of one that a client hands in, says
    /// signed it did: what a node asks before it takes one of a guest.
    #[must_use]
    pub fn speaks(&self, order: &[u8]) -> bool {
        let foresight = self.intake.foresight();
        let gist = Order::decode(order).map(|order| Gist::of(order, foresight.level()));
        gist.is_ok_and(|gist| foresight.good(&gist, self.host.now()))
    }

    /// Hands the committee `signed`, an ingress its sender signed, and
    /// waits until a height held it: what became of it then. A client
    /// asks the committee's other members too, so a replica that lies
    /// about it is outvoted.
    ///
    /// # Errors
    ///
    /// When the replica stopped, retired or sits in no committee, when
    /// the order is longer than a member carries, or when the replica
    /// took the state from the others or went on to the next epoch
    /// while it waited: the command may have run or not.
    pub async fn offer(&self, signed: SignedIngress) -> Result<Settled> {
        self.submit(&Order::Command(signed)).await
    }

    /// Offers `batch`, ingresses one key signed together, as
    /// [`Replica::offer`] offers one: [`Settled::Batch`] tells what became
    /// of each, unless the batch as a whole was forged or garbled.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_batch(&self, batch: SignedBatch) -> Result<Settled> {
        self.submit(&Order::Batch(batch)).await
    }

    /// Offers `signed`, a decision on a transaction across shards, with
    /// `grounds`, the bytes of the grounds it needs, as
    /// [`Replica::offer`] does.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_grounded(&self, signed: SignedIngress, grounds: Vec<u8>) -> Result<Settled> {
        self.submit(&Order::Grounded(signed, grounds)).await
    }

    /// Offers `signed`, a step of an import, with `grounds`, the bytes
    /// of the grounds a settle needs, as [`Replica::offer`] does.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_import(&self, signed: SignedIngress, grounds: Vec<u8>) -> Result<Settled> {
        self.submit(&Order::Import(signed, grounds)).await
    }

    /// Submits `order` and waits until a height ran it.
    async fn submit(&self, order: &Order) -> Result<Settled> {
        self.submit_bytes(order.encode()).await
    }

    /// Submits `command`, an order as it encodes, and waits until a
    /// height ran it.
    async fn submit_bytes(&self, command: Vec<u8>) -> Result<Settled> {
        let (sender, receiver) = oneshot::channel();
        self.enqueue(command, sender)?;
        self.hear(receiver).await
    }

    /// Waits for what `receiver` is told once a height ran its command.
    async fn hear(&self, receiver: oneshot::Receiver<Settled>) -> Result<Settled> {
        receiver.await.map_err(|_closed| {
            self.inner().check().err().unwrap_or_else(|| {
                Error::Failed(
                    "the outcome is unknown: the command expired as it waited for a block, or \
                     the replica went on without the blocks that tell"
                        .into(),
                )
            })
        })
    }

    /// The order of `bytes`, handed in at `now`, as a block is to carry it,
    /// with the lane it waits in, and until when it may apply.
    fn abridged(&self, bytes: Vec<u8>, now: Time) -> (Docket, Lane, Option<Time>) {
        let foresight = self.intake.foresight();
        foresight.abridged(bytes, now, |gist| {
            let good = || foresight.good(gist, now);
            self.usher.lane(&self.holding, (gist, now), good)
        })
    }

    /// Gives `command`, of which `sender` tells, to the member, with
    /// those that others give meanwhile: a step takes long, as it signs a
    /// block and writes it down, and is the same work for one command as
    /// for many.
    fn enqueue(&self, command: Vec<u8>, sender: oneshot::Sender<Settled>) -> Result<()> {
        let (docket, lane, until) = self.abridged(command, self.host.now());
        let bytes = docket.as_bytes().to_vec();
        let place = self.room.place(lane, bytes.len())?;
        let given = Given::of(docket);
        let given = given.map_err(|long| Error::Failed(long.to_string().into()))?;
        let given = Laned::new(lane, given).until(until);
        let waiter = Waiter::One(Listener::new(sender, place));
        match self.intake.put(Handed::new(bytes, given, waiter)) {
            Charge::First => self.take_in(&mut self.inner()),
            // Who put the first is yet to take them all in.
            Charge::After => {}
        }
        Ok(())
    }

    /// Gives the member every command handed in by now. Whoever waits for
    /// one hears no more if it takes none.
    fn take_in(&self, inner: &mut Inner) {
        let handed = self.intake.take(&inner.member, self.host.now());
        if inner.check().is_err() {
            return;
        }
        self.give(inner, handed);
        self.draw(inner);
    }

    /// Gives the member the commands `handed` in.
    fn give(&self, inner: &mut Inner, handed: Vec<Handed>) {
        let mut commands = Vec::with_capacity(handed.len());
        for each in handed {
            let (command, given, waiter) = each.into_parts();
            self.listeners.wait(command, waiter);
            commands.push(given);
        }
        self.step(inner, Told::Given(commands));
    }

    /// Tells the member of `told`, does what it is to, and gives it what
    /// waits on the desk, if its next block has none to carry.
    fn handle(&self, inner: &mut Inner, told: Told) {
        self.step(inner, told);
        self.draw(inner);
        self.press(inner);
    }

    /// Tells the member of `told`, and does what it is to.
    fn step(&self, inner: &mut Inner, told: Told) {
        if inner.health != Health::Running {
            return;
        }
        let done = inner.member.handle(self.host.now(), told);
        let _stopped = self.act(inner, done);
    }

    /// Sends what `done` has to send, arms its timer and tells the
    /// clients what ran; or stops and returns `None`, if the member
    /// could not write down what it did.
    fn act(&self, inner: &mut Inner, done: oleaph_wal::Result<Done>) -> Option<()> {
        let done = match done {
            Ok(done) => done,
            Err(error) => {
                self.halt(inner, &error);
                return None;
            }
        };
        self.listeners.forget(done.late());
        for (to, message) in done.sends() {
            self.host.send(*to, message);
        }
        for handout in done.handouts() {
            self.host.hand(handout.clone());
        }
        // The member names the round it waits for with every step: the
        // timer that runs for it already runs on, unless the member now
        // waits for it in another way.
        let waits = done.timer().filter(|wait| wait.starts(inner.timed));
        let first = self.pace.rank();
        if let Some(wait) = waits {
            inner.timed = Some(wait);
            self.host.wake(
                wait.round(),
                wait.lasts(first, first.saturating_mul(LONGEST_WAIT)),
            );
        }
        inner.attested.learn(done.certified());
        if done.succeeded().is_some() {
            // The rounds of the next epoch count from the first again.
            inner.timed = done.timer();
            self.meet(inner);
        }
        self.post(&inner.member.shard(), &done);
        if done.leapt().is_some() || done.succeeded().is_some() {
            self.listeners.skip(&self.holding);
        }
        inner.tell_moves();
        Some(())
    }

    /// Stops, as its journal failed with `error`: whoever waits learns of it.
    fn halt(&self, inner: &mut Inner, error: &oleaph_wal::Error) {
        inner.health = Health::Stopped(error.to_string().into());
        inner.moving.end();
        self.listeners.close();
    }

    /// Gives the host what the apps of `shard` published at the heights
    /// `done` tells of, and logs what they logged: but for those long past, as a member that catches
    /// up applies them, which are news to no one.
    fn post(&self, shard: &Shard, done: &Done) {
        let space = shard.space();
        for settling in done.settled() {
            let is_news = is_news(settling.time(), self.host.now());
            if !is_news {
                continue;
            }
            for each in settling.posted() {
                self.host.post(space, each);
            }
            for logged in settling.logged() {
                logged.keep(shard);
            }
        }
    }

    /// Tells the host where the members of the committee the replica
    /// follows are, as the change that began its epoch says.
    fn meet(&self, inner: &Inner) {
        let mut members = self.members.write();
        let known = members.peers().map(|(node, peer)| (node, peer.clone()));
        let mut peers: BTreeMap<NodeId, Peer> = known.collect();
        for (node, peer) in inner.member.peers() {
            self.host.meet(node, &peer);
            drop(peers.insert(node, peer));
        }
        *members = Members::new(inner.member.members().collect(), peers, 0);
    }
}

/// Whether what a height at `time` published is news still at `now`.
fn is_news(time: Time, now: Time) -> bool {
    now <= time.after(NEWS)
}

/// It takes no writes on the fast path: its blocks have a fast path of
/// their own.
impl<H: Host> FastPath for Replica<H> {}

impl<H: Host> Recorded for Replica<H> {
    fn changed(
        &self,
        time: (Deadline, Deadline),
        pledged: Deadline,
    ) -> Result<oleaph_feed::History, oleaph_feed::Error> {
        self.holding.changed(time, pledged)
    }
}

impl<H: Host> Followable for Replica<H> {
    fn of(&self) -> Shard {
        self.shard()
    }

    fn follow(&self, following: Following, follow: &mut dyn FnMut(&dyn Legible, Followed)) {
        let follow = |state: &FieldedShard, followed| follow(state, followed);
        self.holding.follow(following, follow);
    }

    fn look(&self, look: &mut dyn FnMut(&dyn Legible)) {
        look(self.holding.ledger().state());
    }

    fn words_in(&self, span: &Span) -> std::result::Result<Looked, Unread> {
        Looked::at(self.holding.ledger().state(), span).map_err(|_| Unread)
    }

    fn unfollow(&self, following: Following) {
        self.holding.unfollow(following);
    }
}

/// The word of one member is not to be believed: whoever asks it asks as many
/// more as one honest one takes.
impl<H: Host> Watched for Replica<H> {
    fn watches(&self) -> Option<Arc<Watches>> {
        Some(self.holding.watches())
    }
}

impl<H: Host> Replicated for Replica<H> {
    type Medium = Fielded;
    type Txn<'replica>
        = Txn<'replica, Self>
    where
        Self: 'replica;

    const READS: Reads = Reads::Decided;

    fn node(&self) -> NodeId {
        self.inner().member.node()
    }

    fn shard(&self) -> Shard {
        self.inner().member.shard()
    }

    fn moment(&self) -> Deadline {
        clocked(self.host.now())
    }

    fn route(&self) -> Route {
        Route::Here
    }

    /// Every member of the committee makes blocks: one that takes
    /// commands is as good a place to give them as any other.
    fn duty(&self) -> Duty {
        if self.inner().check().is_ok() {
            Duty::Mine
        } else {
            Duty::Others
        }
    }

    /// The members of the committee of its epoch, all of them voters,
    /// with where the replica learned they are.
    fn members(&self) -> Members {
        self.members.read().clone()
    }

    async fn begin(&self) -> Result<Txn<'_, Self>> {
        Ok(Txn::begin(self, &self.holding))
    }

    async fn read<R: Send>(
        &self,
        read: impl FnOnce(Reading<'_, Fielded>) -> R + Send,
    ) -> Result<R> {
        Ok(self.holding.read(read))
    }

    /// Runs `read` on a copy of the state, where the host has such work done.
    async fn read_apart<R: Send + 'static>(
        &self,
        whose: Whose,
        read: impl FnOnce(Reading<'_, Fielded>) -> R + Send + 'static,
    ) -> Result<R> {
        let copy = self.holding.copy();
        self.host
            .aside(whose, move || read(Reading::from(&copy).copied()))
            .await
    }

    /// Waits until the ledger's clock is past `moment`: every height to come
    /// is later than the last. Meanwhile each block the member makes has the
    /// committee make a height, whatever else there is to decide
    /// ([`Order::Tick`]).
    ///
    /// The clock follows those of the members, so a moment further ahead of
    /// this one's than [`DRIFT`] is not waited for.
    async fn pledge(&self, moment: Deadline) -> Result<Deadline> {
        loop {
            // The wait begins before the look, so that it misses no move.
            let moved = self.moves();
            if let Some(closed) = self.closing(moment) {
                return Ok(closed);
            }
            moved.await?;
        }
    }

    async fn propose(&self, command: Command) -> Result<Outcome> {
        let bytes = command.encode()?.payload().to_vec();
        let settled = self.issue(bytes).await?;
        if let Settled::Applied(Applied::Data(outcome))
        | Settled::Repeated(Receipt::Data(outcome)) = settled
        {
            return Ok(outcome);
        }
        if let Settled::Applied(Applied::Misrouted(to))
        | Settled::Repeated(Receipt::Misrouted(to)) = settled
        {
            return Err(misrouted(to));
        }
        if let Settled::Disallowed(why) = settled {
            return Ok(why.outcome());
        }
        Err(Error::Failed(
            format!("the command settled as {settled:?}").into(),
        ))
    }
}

mod desk;
mod failures;
mod foreseen;
mod foresight;
mod hearsay;
mod intake;
mod listeners;
mod moves;
mod room;
#[cfg(test)]
mod tests;
mod txn;
mod usher;
