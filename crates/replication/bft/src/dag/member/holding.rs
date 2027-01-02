//! What a member holds of its shard, for whoever reads it: the ledger as
//! far as the member applied it.
//!
//! The consensus never waits for a reader, nor a reader for the consensus:
//! a reader waits for the height being applied, if one is.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use oleaph_changes::History;
use oleaph_consensus::NodeId;
use oleaph_crypto::{Chain, Word};
use oleaph_feed::{Age, Followed, Followers, Following, Recorder};
use oleaph_graph::Swap;
use oleaph_idle::Patience;
use oleaph_jobs::{Issuer, ServiceKey};
use oleaph_rollout::Rollout;
use oleaph_shard::{Ceiling, FieldedShard, Reading, Shard, ShardId};
use oleaph_storage::{
    AppName, Call, Deadline, Digest, Fielded, Lacked, MessageId, Packed, Prefix, Request, Span,
};
use oleaph_watches::Watches;
use parking_lot::{MappedRwLockReadGuard, Mutex, RwLock, RwLockReadGuard};

use super::Config;
use super::archive::Offered;
use super::consents::{Consent, Consents};
use super::runner::{By, Due, Executed, Leap, Reached, Rehearsal, Rehearsing, Runner};
use crate::checkpoint::Height;
use crate::dag::Message;
use crate::dag::sync::Taken;
use crate::order::{Asked, IngressId};
use crate::rejection::{Fault, Undone};
use crate::replica::{
    Arrival, Claim, Disallowed, Handler, Ledger, Letter, Listed, Lookup, Owed, Parted, Proof,
    Question, Report, Roster, Sitting, Stood, Tenant, Terms, Turn, Unbrought, Unlisted, moment,
    timetable,
};
use crate::view::Time;

/// The ledger of a member as far as it applied it, shared with whoever
/// reads it: a copy is of the same ledger.
#[derive(Debug, Clone)]
pub struct Holding {
    runner: Arc<RwLock<Runner>>,
    /// How those who read it wait for whoever changes it.
    patience: Patience,
    /// What it watches for the nodes that keep answers up to date.
    watches: Arc<Watches>,
    /// What it keeps of what each version changed, for whoever follows that.
    /// They ask while others read the ledger.
    recorder: Arc<Mutex<Recorder>>,
    /// Which keys it changed, for what the node makes of them. They ask while
    /// others read the ledger.
    followers: Arc<Mutex<Followers>>,
}

impl Holding {
    /// What `runner` applied, and will, which keeps what that changes with
    /// `recorder`.
    pub(super) fn new(runner: Runner, recorder: Recorder) -> Self {
        Self {
            recorder: Arc::new(Mutex::new(recorder)),
            runner: Arc::new(RwLock::new(runner)),
            patience: Patience::default(),
            watches: Arc::default(),
            followers: Arc::default(),
        }
    }

    /// The same, whose readers wait with `patience`.
    pub(super) fn with(self, patience: Patience) -> Self {
        Self { patience, ..self }
    }

    /// What it watches for the nodes that keep answers up to date.
    pub(super) fn watches(&self) -> Arc<Watches> {
        Arc::clone(&self.watches)
    }

    fn applied(&self) -> RwLockReadGuard<'_, Runner> {
        self.patience.read(&self.runner)
    }

    /// Applies `due`, the ledger's next height, by what it came to when it
    /// ran ahead, if it did, and that still holds. It calls `ran` with what
    /// ran the commands, once they did, and `part` with each shard a split
    /// it records made, before anyone can read of it.
    ///
    /// # Errors
    ///
    /// As [`Runner::pass`] and [`Runner::finish`], or when what it changes
    /// cannot be kept.
    pub(super) fn run(
        &self,
        due: Due,
        ahead: Option<Rehearsal>,
        ran: impl FnOnce(By, &Runner),
        part: impl Fn(&Parted),
    ) -> io::Result<Executed> {
        let mut runner = self.runner.write();
        let ledger = runner.ledger();
        let readied = self.recorder.lock().ready(ledger.state(), age(ledger));
        readied.map_err(io::Error::other)?;
        let stood = Stood::of(runner.ledger());
        let adopted = ahead.map(|ahead| runner.adopt(ahead)).transpose()?;
        let came = match adopted.flatten() {
            Some(settled) => (By::Copy, settled),
            None => (By::Ledger, runner.pass(&due)?),
        };
        ran(came.0, &runner);
        stood.announce(runner.ledger(), &self.watches);
        stood.tell(runner.ledger(), &mut self.followers.lock());
        self.record(&mut runner, &due)?;
        let executed = runner.finish(due, came, part)?;
        drop(runner);
        Ok(executed)
    }

    /// Keeps what the commands of `due`, which `runner` just ran, changed.
    fn record(&self, runner: &mut Runner, due: &Due) -> io::Result<()> {
        let mut recorder = self.recorder.lock();
        let (done, state) = runner.did();
        recorder.note(state, done).map_err(io::Error::other)?;
        if due.keeps_state() {
            // It is on the disk before the state is that is past it.
            recorder.store(state).map_err(io::Error::other)?;
        }
        drop(recorder);
        Ok(())
    }

    /// A copy of the ledger to run its next height on, as
    /// [`Runner::rehearsing`] says.
    pub(super) fn rehearsing(&self) -> Option<Rehearsing> {
        self.applied().rehearsing()
    }

    /// Moves on to `taken`, a state of the others', as [`Runner::leap`] does, and
    /// tells where the ledger stands then.
    ///
    /// # Errors
    ///
    /// As [`Runner::leap`].
    pub(super) fn leap(&self, taken: &Taken) -> io::Result<(Leap, Reached)> {
        let mut runner = self.runner.write();
        let leap = runner.leap(taken)?;
        if leap == Leap::Moved {
            self.watches.lose();
            self.recorder.lock().lose();
            self.followers.lock().lose();
        }
        let reached = Reached::by(runner.ledger());
        drop(runner);
        Ok((leap, reached))
    }

    /// Runs `follow` against the state of the ledger, with the keys of
    /// `following` it changed since who follows those last took them. No height
    /// is applied meanwhile.
    pub(super) fn follow(
        &self,
        following: Following,
        follow: impl FnOnce(&FieldedShard, Followed),
    ) {
        let ledger = self.ledger();
        let followed = self.followers.lock().take(following, ledger.state());
        follow(ledger.state(), followed);
    }

    /// Stops keeping the keys of `following` that the ledger changes.
    pub(super) fn unfollow(&self, following: Following) {
        self.followers.lock().stop(following);
    }

    /// Writes keys of the ledger into files, as [`Runner::gather`] does,
    /// unless a height is being applied, which does so itself.
    ///
    /// # Errors
    ///
    /// As [`Runner::gather`].
    pub(super) fn gather(&self) -> io::Result<()> {
        let runner = self.runner.try_write();
        runner.map_or(Ok(()), |mut runner| runner.gather())
    }

    /// Has it wait at each checkpoint for the states before, as
    /// [`Archive::wait`](super::archive::Archive::wait) does.
    pub(super) fn wait(&self) {
        self.runner.write().wait();
    }

    /// How many bytes of the ledger's graph are in memory.
    pub(super) fn graph_in_memory(&self) -> u64 {
        self.ledger().state().graph_in_memory()
    }

    /// Lets pages of the ledger's graph go to `swap`, down to `room` bytes, as
    /// [`ShardStateOn::shed_graph`](oleaph_shard::ShardStateOn::shed_graph)
    /// does.
    ///
    /// # Errors
    ///
    /// When they cannot be written: they stay then.
    pub(super) fn shed_graph(&self, swap: &Arc<Swap>, room: u64) -> io::Result<()> {
        FieldedShard::shed_graph(|| self.runner.write(), (swap, room))
    }

    /// Goes on in the epoch of `config`, as [`Runner::enter`] does.
    pub(super) fn enter(&self, config: Config, consents: Consents) {
        self.runner.write().enter(config, consents);
    }

    /// Settles on the newest state it has, as [`Runner::settle`] does.
    ///
    /// # Errors
    ///
    /// As [`Runner::settle`].
    pub(super) fn settle(&self, shown: Message) -> io::Result<()> {
        self.runner.write().settle(shown)
    }

    /// The state the member settled on.
    pub(super) fn offered(&self) -> Option<Offered> {
        self.applied().archive().offered().cloned()
    }

    /// What `look` makes of the ledger and the states kept of it: no height
    /// applies meanwhile.
    pub(super) fn look<T>(&self, look: impl FnOnce(&Runner) -> T) -> T {
        look(&self.applied())
    }

    /// Some of what the shard changed after the first of these moments, up to
    /// the second: it ends where more could still commit, which nothing does by
    /// `pledged`.
    ///
    /// # Errors
    ///
    /// When what is kept of it cannot be read.
    pub(super) fn changed(
        &self,
        (after, until): (Deadline, Deadline),
        pledged: Deadline,
    ) -> Result<oleaph_feed::History, oleaph_feed::Error> {
        oleaph_feed::History::read(|| {
            let ledger = self.ledger();
            let closed = ledger.kv().closed_by(pledged);
            let time = (after, closed.min(until).max(after));
            let state = (ledger.state(), age(&ledger));
            let found = self.recorder.lock().look(state, time)?;
            Ok((ledger.shard().clone(), found))
        })
    }

    /// The ledger, once nothing applies to it any more: a copy, if someone
    /// reads it still.
    pub(super) fn into_ledger(self) -> Ledger {
        match Arc::try_unwrap(self.runner) {
            Ok(runner) => runner.into_inner().into_ledger(),
            Err(shared) => shared.read().ledger().clone(),
        }
    }

    /// What runs the heights.
    #[cfg(test)]
    pub(super) fn runner(&self) -> parking_lot::RwLockWriteGuard<'_, Runner> {
        self.runner.write()
    }

    /// The ledger: no height applies while whoever asked holds it.
    pub fn ledger(&self) -> MappedRwLockReadGuard<'_, Ledger> {
        RwLockReadGuard::map(self.applied(), Runner::ledger)
    }

    /// The height the ledger is at.
    #[must_use]
    pub fn height(&self) -> Height {
        self.ledger().height()
    }

    /// What `read` makes of the state the ledger holds, its keys and its
    /// graph.
    pub fn read<R>(&self, read: impl FnOnce(Reading<'_, Fielded>) -> R) -> R {
        read(self.ledger().reading())
    }

    /// A copy of the state the ledger holds, for whoever reads it for long.
    #[must_use]
    pub fn copy(&self) -> FieldedShard {
        self.ledger().state().clone()
    }

    /// A proof of `claim` against the attested root of the ledger at
    /// `height`: the one it is at, or one of the last few it applied, for a
    /// claim of keys alone.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove(&self, height: Height, claim: &Claim) -> Result<Option<Proof>, Fault> {
        self.ledger().prove_back(height, claim)
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last height it applied.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.ledger().status(id, expiry)
    }

    /// The terms the shard decides its parts of transactions across shards
    /// on, as of the last height it applied.
    #[must_use]
    pub fn terms(&self) -> Terms {
        self.ledger().terms().clone()
    }

    /// The registry's version the shard would take from `listed`, as of the
    /// last height it applied: one later than its terms follow.
    ///
    /// # Errors
    ///
    /// Why the ledger would not take it now.
    pub fn listing(&self, listed: &Listed) -> Result<u64, Unlisted> {
        self.ledger().listing(listed)
    }

    /// The shards that `listed` proves its registry records splits of this
    /// one to have made, or founded beside it.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn issue_of(&self, listed: &Listed) -> Result<Vec<ShardId>, Unlisted> {
        self.ledger().issue_of(listed)
    }

    /// The key to split the shard at, and the shard, as its ledger has it,
    /// if an import's sender asked for a split, the state is above `ceiling`
    /// or its graph alone above [`Ceiling::GRAPH`]: the key the sender asked,
    /// or else the key that halves the state, or its graph.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn split_point(
        &self,
        (ceiling, graph): (Ceiling, Ceiling),
    ) -> Result<Option<(Vec<u8>, Shard)>, Fault> {
        let ledger = self.ledger();
        let at = match ledger.asked() {
            Some(asked) => Some(asked.to_vec()),
            None => ceiling
                .split_point(ledger.reading())?
                .or_else(|| graph.graph_split_point(ledger.reading())),
        };
        let split = at.map(|at| (at, ledger.shard().clone()));
        drop(ledger);
        Ok(split)
    }

    /// What `consider` makes of what the member consents to, and what the
    /// heights it applied in its epoch hold of the committee's consent.
    pub fn consent<R>(&self, consider: impl FnOnce(Consent<'_>) -> R) -> R {
        let runner = self.applied();
        consider(
            runner
                .consents()
                .of(runner.config(), runner.ledger().bearing()),
        )
    }

    /// The first moment a height would do something the shard's apps asked
    /// for at.
    pub(super) fn errand(&self) -> Option<Deadline> {
        let runner = self.applied();
        let vouchers = runner.config().vouchers();
        runner.ledger().errand(vouchers.committee())
    }

    /// What `does` makes of the ledger and the member's seat in the
    /// committee, `silent` of which make no blocks.
    fn at_seat<T>(
        &self,
        silent: &BTreeSet<NodeId>,
        does: impl FnOnce(&Ledger, Sitting<'_>) -> T,
    ) -> T {
        let runner = self.applied();
        let config = runner.config();
        let committee = config.vouchers().committee();
        let sitting = Sitting::new(config.node(), committee, silent);
        does(runner.ledger(), sitting)
    }

    /// The messages of the shard's apps the member is to carry to other
    /// shards.
    pub(super) fn letters(&self, silent: &BTreeSet<NodeId>) -> Vec<Letter> {
        self.at_seat(silent, Ledger::letters)
    }

    /// The handlers of the shard's apps the member is to run across shards.
    pub(super) fn handlers(&self, silent: &BTreeSet<NodeId>) -> Vec<Handler> {
        self.at_seat(silent, Ledger::handlers)
    }

    /// The requests to the web the member is to send for the shard's apps.
    pub(super) fn requests(&self, silent: &BTreeSet<NodeId>) -> Vec<(Question, Request, Turn)> {
        self.at_seat(silent, Ledger::requests)
    }

    /// The last version of each app that some people got before everybody
    /// did, and of the spaces that share the shard, those that are on the way.
    pub(super) fn rollouts(&self) -> Vec<(Option<Tenant>, AppName, Rollout)> {
        // One that cannot read its keys stops at the next height.
        let theirs = self.ledger().shared().map(timetable::rolling);
        let theirs = theirs.and_then(Result::ok).unwrap_or_default();
        let spaces = std::iter::once(None).chain(theirs.into_iter().map(Some));
        let had = spaces.filter_map(|space| {
            let area = space.map(Tenant::prefix);
            let had = self.ledger().rollouts(area.as_ref()).ok()?.into_owned();
            Some((space, had))
        });
        had.flat_map(|(space, had)| {
            let each = had.iter();
            each.map(|(app, rollout)| (space, app.clone(), rollout.clone()))
                .collect::<Vec<_>>()
        })
        .collect()
    }

    /// The last such version of `app`, of an area or of the shard's own.
    pub(super) fn rollout(
        &self,
        (area, app): (Option<&Prefix>, &AppName),
    ) -> Result<Option<Rollout>, Undone<Disallowed>> {
        Ok(self.ledger().rollouts(area)?.of(app).cloned())
    }

    /// Whether this member made `report`.
    pub(super) fn reported(&self, report: &Report) -> bool {
        let node = self.applied().config().node();
        let area = report.space().map(Tenant::prefix);
        let ledger = self.ledger();
        ledger
            .rollouts(area.as_ref())
            .is_ok_and(|rollouts| rollouts.knows(node, report))
    }

    /// Which of the messages `ids`, sent to apps of the shard, came to
    /// something here.
    pub(super) fn took(&self, ids: &BTreeSet<MessageId>) -> BTreeSet<MessageId> {
        let ledger = self.ledger();
        ledger.came_to(ids).map(|(id, _)| id).collect()
    }

    /// Whether the shard would take `carried` now, a proof from another.
    pub(super) fn takes(&self, carried: &[u8]) -> Result<(), Unbrought> {
        self.ledger().takes(carried)
    }

    /// What the shard would have to do for `arrival` in a block made at `now`.
    pub(super) fn awaits(&self, arrival: &Arrival, now: Time) -> Result<Owed, Undone<Disallowed>> {
        let runner = self.applied();
        let vouchers = runner.config().vouchers();
        runner.ledger().awaits(arrival, (vouchers.committee(), now))
    }

    /// The CI services whose jobs may publish the shard's apps, or those of
    /// the spaces that share it.
    pub(super) fn issuers(&self) -> Result<Vec<Issuer>, Fault> {
        let ledger = self.ledger();
        let theirs = ledger.services()?;
        Ok(ledger.apps().issuers(&theirs))
    }

    /// Who may put versions of the apps of the space of `area`, which shares
    /// the shard.
    pub(super) fn roster(&self, area: &Prefix) -> Result<Roster, Undone<Disallowed>> {
        Roster::of(self.ledger().kv(), area)
    }

    /// The newest changes of the versions of `app`, of the space of an area or of
    /// the shard's own.
    pub(super) fn history(
        &self,
        (area, app): (Option<&Prefix>, &AppName),
    ) -> Result<History, Undone<Disallowed>> {
        let ledger = self.ledger();
        ledger.apps().history(ledger.kv(), (area, app))
    }

    /// When the member last said that it saw `key` of `issuer`, if that still
    /// counts.
    pub(super) fn last_saw(&self, issuer: &Issuer, key: &ServiceKey) -> Option<Time> {
        let runner = self.applied();
        let node = runner.config().node();
        runner.ledger().apps().last_seen(node, issuer, key)
    }

    /// Checks at `now` that whoever `call` names as its caller signed the
    /// request it carries.
    pub(super) fn vouches(&self, call: &Call, now: Time) -> Result<(), Disallowed> {
        let ledger = self.ledger();
        ledger
            .credence(&Asked::default())
            .vouches(ledger.kv(), call, moment(now))
    }

    /// Checks that the apps of the shard take `word` for who signed in, by the
    /// state after the last height it applied.
    pub(super) fn stands(&self, word: &Word) -> Result<(), Disallowed> {
        let ledger = self.ledger();
        ledger.apps().stands(word, (ledger.shard(), ledger.kv()))
    }

    /// As [`Ledger::lacked`], by the state after the last height it applied.
    pub(super) fn lacked(
        &self,
        next: Option<(Option<&Prefix>, &AppName)>,
        parts: &[Digest],
    ) -> Vec<Lacked> {
        self.ledger().lacked(next, parts)
    }

    /// As [`Ledger::part`].
    pub(super) fn part(&self, digest: Digest) -> Option<Packed> {
        self.ledger().part(digest)
    }

    /// Whether a guest that holds the last key of `chain` may read `spans` at
    /// `now`, by the state after the last height it applied.
    pub(super) fn shows(
        &self,
        chain: Option<&Chain>,
        now: Time,
        spans: &[Span],
    ) -> Result<(), Undone<Disallowed>> {
        self.ledger().shows(chain, now, spans)
    }
}

/// Whether anything was done to `ledger` yet.
fn age(ledger: &Ledger) -> Age {
    if ledger.height() == Height::ZERO {
        Age::First
    } else {
        Age::Later
    }
}
