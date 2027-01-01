//! The in-memory state: every key with the versions of its value that are
//! still readable.

use std::borrow::Cow;
use std::convert::Infallible;
use std::io::{self, Write};
use std::ops::{Bound, RangeInclusive};
use std::path::Path;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::Digest;
use oleaph_field::{Bounds, Fields};
use oleaph_graph::{Change, EdgeIntents};
use oleaph_tree::TreeError;

use crate::across::{Deadline, Moments, Stamp, TxnId};
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::install::Install;
use crate::command::kept::Procedures;
use crate::command::kept::usage::Usage;
use crate::command::script::Graphing;
use crate::command::script::graphing::Graphless;
use crate::command::script::scout::{Scout, holds_just};
use crate::command::two_phase::{Collect, Decide, Decided, Decision, Prepare, Way, Whole};
use crate::command::txn::{KvOp, ReadOnly, ReadSet, Telling, Transaction, WriteBatch};
use crate::group;
use crate::lifetime::{Lifetime, Stored};
use crate::outcome::{Abort, Outcome, Stale};
use crate::span::Spans;
use crate::version::{HistoryLimit, Lookback, Retention, Unreadable, Unsettled, Version};

pub use self::chunks::{Chunk, Chunks, Cut, Held, Uncut};
use self::chunks::{HeldAt, cut_after, put_record, read_record};
use self::clock::{Clock, Stamped};
use self::holding::charges::Charges;
pub use self::holding::{Left, Notes, Trials, Tried, fits_in_area};
use self::locks::Locks;
pub use self::medium::InMemory;
pub use self::medium::{
    Adopted, AnyMedium, AnyRange, Budget, Checkpoints, Depth, Earlier, Fielded, FieldedRange,
    Folded, Folding, Footprint, Forgotten, Freezing, Gathered, Gathering, Gathers, History,
    Housing, Keeping, KeyLeaf, Keys, Laid, Lanes, Layering, Medium, Memory, MemoryRange, Mend,
    Mending, Merged, Merging, Named, Naming, Older, Outgrown, Paged, PagedCheckpoint, PagedError,
    PagedRange, Parted, Parting, Past, Record, Refresh, Refreshed, Restrata, Room, Shelf, Shelved,
    Shelving, StateLeaves, Stock, Strata, StrataRange, Stratified, Sure, Swept, Trailing, Unlisted,
    Unshown, Versions, Written,
};
use self::medium::{Due, Forgetting};
pub use self::noted::{Noted, Witness};
pub use self::parcel::Export;
pub use self::standing::{Fate, Lock, Sought, Stage, Standing};
pub use self::transit::{Belongings, Moving, Tile};
use self::transit::{Kept, Mover, Transit};
pub use self::view::{Entry, View};

mod chunks;
mod clock;
mod holding;
mod layers;
mod locks;
mod medium;
mod noted;
mod parcel;
mod standing;
mod transit;
mod view;

/// The most keys that one command erases of an app.
const MOST_ERASED: usize = 1024;

/// About how many bytes a version that is kept takes beside its value: what it is
/// filed under, and its share of the pages and boxes around it.
const TRACE: usize = 64;

/// The key-value state, versioned: each key keeps the values it had at
/// every version its [`Retention`] still reads.
///
/// It keeps its keys on a [`Medium`]: [`KvState`] in memory,
/// [`PagedState`] in pages on disk.
///
/// A state changes only by [`KvState::apply`], one [`Command`] at a time,
/// each at a version above the last, so replicas that apply the same
/// commands at the same versions hold the same state. A
/// [`Transaction`] command commits or aborts by what the state holds when
/// it applies, so they also make the same decisions. So do the two phases
/// of a transaction across shards, [`Prepare`] and [`Decide`]: the state
/// holds the parts it prepared, locked, until they are decided.
///
/// Reads look at one version through a [`View`]: [`KvState::latest`] for
/// the newest, [`KvState::view`] for an older one, [`KvState::as_of`] for
/// what had committed by a moment, on this shard and every other.
///
/// Reads hand back keys, values and versions as [`Cow`]s: a state in
/// memory lends them, and a state kept on disk hands back what it read,
/// so that callers read either alike. Reads and applies fail only when
/// the medium does: never in memory, whose [`Keys::Error`] is
/// [`Infallible`] and whose results [`Sure::sure`] unwraps. A state whose
/// apply failed may hold part of the command, and is not to be applied
/// to or read again.
#[derive(Debug, Clone)]
pub struct KvStateOn<M> {
    keys: M,
    version: Version,
    lookback: Lookback,
    clock: Clock,
    locks: Locks,
    procedures: Procedures,
    /// The keys it keeps but does not hold.
    transit: Transit,
    /// The version a reader holds readable past the retention, if one
    /// does: see [`KvState::hold`]. It is not part of the state, and is
    /// not encoded.
    held: Option<HeldAt>,
    /// The keys whose versions the horizon is due to change: see
    /// [`Due`]. It follows from the keys, and is not encoded.
    due: Due,
    /// What its keys count against each app: see [`Charges`]. It follows
    /// from the keys, and is not encoded with the state.
    charges: Charges,
}

/// The key-value state in memory.
pub type KvState = KvStateOn<Memory>;

/// The key-value state in pages on disk.
pub type PagedState = KvStateOn<Paged>;

/// The key-value state in fields on disk, but for the keys changed since,
/// or in memory alone.
pub type FieldedState = KvStateOn<Fielded>;

/// States are equal by what they hold; a held version is not part of it.
impl<M: PartialEq> PartialEq for KvStateOn<M> {
    fn eq(&self, other: &Self) -> bool {
        self.keys == other.keys
            && self.version == other.version
            && self.lookback == other.lookback
            && self.clock == other.clock
            && self.locks == other.locks
            && self.transit == other.transit
    }
}

impl<M: Eq> Eq for KvStateOn<M> {}

impl<M: Housing> Housing for KvStateOn<M> {
    fn house(&mut self, dir: &Path) -> Result<(), PagedError> {
        self.keys.house(dir)
    }

    fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        self.keys.extent(first, last)
    }

    fn shelving(&mut self) -> Option<Shelving> {
        self.keys.shelving()
    }

    fn shelved(&mut self, shelved: &Shelved) {
        self.keys.shelved(shelved);
    }

    fn tidy(&mut self, kept: &[&Shelf]) -> Result<(), PagedError> {
        self.keys.tidy(kept)
    }
}

impl<M: Gathers> Gathers for KvStateOn<M> {
    fn changed(&self) -> Footprint {
        self.keys.changed()
    }

    fn waiting(&self) -> usize {
        self.keys.waiting()
    }

    fn gathering(&self) -> Option<Gathering> {
        self.keys.gathering()
    }

    fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        self.keys.install(gathered)
    }
}

impl KvStateOn<Fielded> {
    /// The leaves of its keys, as [`Fielded::digests`] gives them.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn digests(&self, first: &[u8], last: &[u8]) -> Result<Vec<(Vec<u8>, Digest)>, PagedError> {
        self.keys.digests(first, last)
    }

    /// The [fields](Fielded::fields) that hold what its keys did but for
    /// those that changed since: `None` while every key is in memory.
    #[must_use]
    pub fn fields(&self) -> Option<&Fields> {
        self.keys.fields()
    }

    /// What a tree over its keys goes by to name the files `gathered`: see
    /// [`Fielded::since`].
    #[must_use]
    pub fn since(&self, gathered: &Gathered) -> Option<(&Fields, Vec<oleaph_field::Written>)> {
        self.keys.since(gathered)
    }

    /// The keys that changed since they were gathered, as
    /// [`Fielded::written`] gives them: those `within` alone, or all that
    /// its [fields](Self::fields) are of.
    #[must_use]
    pub fn ungathered(&self, within: Option<&Bounds>) -> Vec<oleaph_field::Written> {
        let within = within.or_else(|| self.keys.fields().map(Fields::span));
        within.map_or_else(Vec::new, |within| self.keys.written(within))
    }
}

impl<M: Medium + Default> Default for KvStateOn<M> {
    fn default() -> Self {
        Self::new(Retention::DEFAULT)
    }
}

impl<M: Keys> KvStateOn<M> {
    /// An empty state that keeps `retention` versions readable.
    #[must_use]
    pub fn new(retention: Retention) -> Self
    where
        M: Default,
    {
        Self::on(M::default(), retention)
    }

    /// An empty state on `keys`, which keeps none, that keeps `retention`
    /// versions readable.
    #[must_use]
    pub fn on(keys: M, retention: Retention) -> Self {
        Self {
            charges: Charges::none(&keys),
            keys,
            version: Version::ZERO,
            lookback: Lookback::new(retention),
            clock: Clock::new(),
            locks: Locks::none(),
            procedures: Procedures::default(),
            transit: Transit::EMPTY,
            held: None,
            due: Due::Unknown,
        }
    }

    /// The same state on another medium that takes this one's keys as
    /// they are, such as [`AnyMedium`] from [`Memory`].
    pub fn into_medium<N: From<M>>(self) -> KvStateOn<N> {
        KvStateOn {
            keys: N::from(self.keys),
            version: self.version,
            lookback: self.lookback,
            clock: self.clock,
            locks: self.locks,
            procedures: self.procedures,
            transit: self.transit,
            held: self.held,
            due: self.due,
            charges: self.charges,
        }
    }

    /// Where it keeps its keys.
    pub const fn medium(&self) -> &M {
        &self.keys
    }

    /// A copy of the state in memory, wherever this one keeps its keys.
    ///
    /// # Errors
    ///
    /// When the medium fails to read a key.
    pub fn to_memory(&self) -> Result<KvState, M::Error> {
        let mut keys = Memory::default();
        for record in self.all_versions() {
            let (key, versions) = record?;
            keys.write(&key, self.version, |kept| {
                *kept = versions.into_owned();
            })
            .sure();
        }
        Ok(KvStateOn {
            keys,
            version: self.version,
            lookback: self.lookback.clone(),
            clock: self.clock.clone(),
            locks: self.locks.clone(),
            procedures: self.procedures.clone(),
            transit: self.transit.clone(),
            held: None,
            due: Due::Unknown,
            charges: Charges::Unknown,
        })
    }

    /// The same state, keeping at most about `limit` bytes of values written
    /// over for reads at older versions, from the next write on. A state
    /// starts without a limit.
    #[must_use]
    pub fn limited(self, limit: HistoryLimit) -> Self {
        Self {
            lookback: self.lookback.within(limit),
            ..self
        }
    }

    /// Applies `command` at `version`, which must be above
    /// [`KvState::version`], at the moment the last command applied at:
    /// see [`KvState::apply_at`]. A write batch commits unless a prepared
    /// transaction holds a key it writes; a transaction commits unless,
    /// besides, a command after its read version wrote what it read. A
    /// prepare checks its part as a transaction and locks it; a decision
    /// applies the part it decides, or drops it. A step of [`Collect`]
    /// moves the fence or forgets decisions behind it, and writes nothing.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply(&mut self, version: Version, command: Command) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        self.apply_noting(version, self.clock.now(), command, |_| {})
    }

    /// Applies `command` at `version` as [`KvState::apply`] does, at
    /// `moment` on the clock the shard's commands carry, or at the moment
    /// the last command applied at if that is later.
    ///
    /// Values whose deadline is at or before the moment are gone for the
    /// command, and for reads of the versions from this one on. A command
    /// that moves the clock on makes its version even if it writes
    /// nothing, so that reads of the newest version see the moment.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_at(
        &mut self,
        version: Version,
        moment: Deadline,
        command: Command,
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        self.apply_noting(version, moment, command, |_| {})
    }

    /// Applies `command` as [`KvState::apply_at`] does, telling `noted`
    /// of every key whose [`Versions`] it changes, by writing it or by
    /// forgetting versions no read can see any more, of every transaction
    /// across shards whose [`Standing`] it changes, and of every version
    /// whose moment it marks or forgets, possibly more than once: so that
    /// a structure built over the keys, such as a Merkle tree, can follow.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_noting(
        &mut self,
        version: Version,
        moment: Deadline,
        command: Command,
        noted: impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        self.apply_beside((version, moment), command, &mut Graphless, noted)
    }

    /// Applies `command` as [`KvState::apply_noting`] does, with `graph`
    /// beside the keys, for a call that reaches it. What a call changed
    /// there applies when the call [replied](crate::Interpreted::Replied), and else
    /// comes to nothing: whoever holds the graph sees to it.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_beside(
        &mut self,
        stamp: (Version, Deadline),
        command: Command,
        graph: &mut (dyn Graphing + Send),
        mut noted: impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        let outcome = self.apply_owing_beside(stamp, command, graph, &mut noted)?;
        self.forget_owed(noted)?;
        Ok(outcome)
    }

    /// Forgets the versions that no read can see any more at the version
    /// the state reached, of every key that has some, telling `noted` of
    /// each key as [`KvState::apply_noting`] does.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn forget_owed(&mut self, mut noted: impl FnMut(Noted<'_>)) -> Result<(), M::Error>
    where
        M: Medium,
    {
        let forgetting = self.forgetting();
        let keys = (&mut self.keys, self.version);
        self.due.forget(keys, forgetting, &mut noted)
    }

    /// What writes forget: what no read at a readable version sees, or none
    /// more than when a version was held.
    fn forgetting(&self) -> Forgetting {
        self.held.map_or_else(
            || {
                Forgetting::new(
                    self.horizon(),
                    self.retention().get(),
                    self.lookback.floor(),
                )
            },
            HeldAt::forgetting,
        )
    }

    /// Applies `command` at the version and moment of `stamp` as
    /// [`KvState::apply_noting`] does, but forgets no versions of the keys
    /// it does not write: the state owes that until
    /// [`KvState::forget_owed`]. Replicas that hold the same state forget
    /// after the same commands.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_owing(
        &mut self,
        stamp: (Version, Deadline),
        command: Command,
        noted: impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        self.apply_owing_beside(stamp, command, &mut Graphless, noted)
    }

    /// Applies `command` as [`KvState::apply_owing`] does, with `graph`
    /// beside the keys, as [`KvState::apply_beside`] says.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_owing_beside(
        &mut self,
        stamp: (Version, Deadline),
        command: Command,
        graph: &mut (dyn Graphing + Send),
        noted: impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        self.apply_tried(stamp, (command, None), graph, noted)
    }

    /// Applies `command` as [`KvState::apply_owing_beside`] does: a call that
    /// was `tried` does not run again if that still tells what it comes to.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_tried(
        &mut self,
        (version, moment): (Version, Deadline),
        (command, tried): (Command, Option<Tried>),
        graph: &mut (dyn Graphing + Send),
        mut noted: impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        debug_assert!(version > self.version, "versions only grow");
        let stamped = self.clock.stamp(moment);
        let outcome = self.apply_stamped((version, moment), (command, tried), graph, &mut noted)?;
        // The command made `version` already, or wrote nothing.
        if stamped == Stamped::Ahead && self.version != version {
            let _made: Outcome = self.write(version, WriteBatch::new(), &mut noted)?;
        }
        Ok(outcome.within(self.version))
    }

    /// Applies `command` at `version`, at the clock's moment, stamped with
    /// `moment`.
    fn apply_stamped(
        &mut self,
        (version, moment): (Version, Deadline),
        (command, tried): (Command, Option<Tried>),
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        if self.guards(&command) {
            return Ok(Outcome::Aborted(Abort::Guarded));
        }
        let writes = match command {
            Command::Kv(batch) => match self.blocks(&batch) {
                None => batch,
                Some(abort) => return Ok(Outcome::Aborted(abort)),
            },
            Command::Txn(transaction) => match self.check(version, &transaction)? {
                Ok(()) => return self.commit(version, transaction.into_parts(), noted),
                Err(abort) => return Ok(Outcome::Aborted(abort)),
            },
            Command::Prepare(prepare) => {
                noted(Noted::Txn(prepare.id()));
                return self.prepare(version, prepare, graph);
            }
            Command::Decide(decide) => {
                noted(Noted::Txn(decide.id()));
                let (prepared, at) = match self.decide((version, moment), &decide) {
                    Ok(committed) => committed,
                    Err(outcome) => return Ok(outcome),
                };
                self.clock.commit(version, at);
                return self.carry_out(prepared, Stamp::new(version, at), noted);
            }
            Command::Whole(whole) => {
                noted(Noted::Txn(whole.prepare().id()));
                return self.settle(version, whole, graph, noted);
            }
            Command::Ahead(ahead) => {
                noted(Noted::Txn(ahead.id()));
                return self.run_ahead(version, *ahead, graph, noted);
            }
            Command::Collect(step) => return Ok(self.collect(version, step, noted)),
            Command::Script(script) => return self.run(version, &script, noted),
            Command::Call(call) => return self.call(version, (call, tried), graph, noted),
            Command::Outcalled(outcalled) => return self.answer(version, &outcalled, graph, noted),
            Command::Mailed(mailed) => {
                return match self.mailed(mailed) {
                    Ok(outcalled) => self.answer(version, &outcalled, graph, noted),
                    Err(abort) => Ok(Outcome::Aborted(abort)),
                };
            }
            Command::Install(install) => {
                return self.change_apps(version, install, graph, noted);
            }
            Command::Hand(step) => {
                let kept = Kept::new(&self.keys, self.version);
                let now = self.clock.now();
                match Mover::new(kept, &mut self.transit, &mut self.locks, now).hand(step)? {
                    Ok(writes) => writes,
                    Err(abort) => return Ok(Outcome::Aborted(abort)),
                }
            }
            // The shard's graph applies it; the keys only move to its
            // version.
            Command::Graph(_) | Command::Tick => WriteBatch::new(),
        };
        self.write(version, writes, noted)
    }

    /// Removes, at `version`, the first of the keys that `app` keeps its own,
    /// and with the last of them the app.
    fn erase(
        &mut self,
        version: Version,
        app: AppName,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        let batch = self.erased(&app)?;
        if let Some(abort) = self.blocks(&batch) {
            return Ok(Outcome::Aborted(abort));
        }
        if batch.ops().len() <= MOST_ERASED {
            self.procedures.install(Install::Erasure(app));
        }
        self.write(version, batch, noted)
    }

    /// What removes the first of the keys that `app` keeps its own, and that it
    /// was set up: it will be again, over whatever is left.
    fn erased(&self, app: &AppName) -> Result<WriteBatch, M::Error> {
        let area = self.procedures.place(app.area());
        let mark = self.procedures.place(group::setup_of(app.as_str()));
        let batch = WriteBatch::new().delete(mark);
        self.range(Bound::Included(&area), Bound::Unbounded)
            .take_while(|entry| !matches!(entry, Ok((key, _)) if !key.starts_with(&area)))
            .take(MOST_ERASED)
            .try_fold(batch, |batch, entry| {
                let (key, _value) = entry?;
                Ok(batch.delete(key))
            })
    }

    /// Commits `whole` at `version`, unless its transaction was decided
    /// already: then this is how. One that cannot commit now is decided to
    /// abort, as its client may have sent it twice: one that comes later must
    /// not commit when this one did not. Only what is [`Abort::Held`] by a
    /// span on its way to another shard is not decided at all.
    fn settle(
        &mut self,
        version: Version,
        whole: Whole,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        let prepare = whole.into_prepare();
        if let Some(outcome) = self
            .locks
            .settled(version, (prepare.id(), prepare.deadline()))
        {
            return Ok(outcome);
        }
        // What is decided in a span about to change hands goes with it.
        if let Some(abort) = self.locks.gives(prepare.primary().key()) {
            return Ok(Outcome::Aborted(abort));
        }
        let at = Stamp::new(version, self.clock.now());
        let admitted = if self.guards_part(prepare.part()) {
            Err(Abort::Guarded)
        } else {
            self.admit(version, &prepare, graph)?
        };
        if let Err(abort) = admitted {
            self.locks.settle(&prepare, Decided::Aborted);
            return Ok(Outcome::Aborted(abort));
        }
        self.locks.settle(&prepare, Decided::Committed(at));
        self.carry_out(prepare, at, noted)
    }

    /// Makes the changes of `committed`, a part that committed as `at` says,
    /// telling `noted` of them.
    fn carry_out(
        &mut self,
        committed: Prepare,
        at: Stamp,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        let version = at.version();
        if let Some(handing) = committed.part().hands() {
            noted(Noted::Handed(handing.span()));
            match handing.way() {
                Way::Give => self.procedures.gave(handing.span()),
                Way::Take => self.procedures.took(handing.span()),
            }
            let note = |id| noted(Noted::Txn(id));
            let passed = (committed.id(), version);
            self.transit
                .change_hands(&mut self.locks, passed, handing, note);
        }
        let author = committed.part().writer();
        let left = author.map(|by| (by.app().clone(), by.leaves().clone()));
        // The same moment on every shard of the transaction, however late
        // this one hears that it committed.
        let (writes, telling) = committed.into_transaction().into_parts();
        let writes = writes.counted_from(at.moment());
        let _written: Outcome = self.commit(version, (writes, telling), noted)?;
        if let Some((app, left)) = left {
            let published = self.procedures.leave(left, (version, self.clock.now()));
            let mut told = |message| noted(Noted::Published(&app, message));
            published.iter().for_each(&mut told);
        }
        Ok(Outcome::Decided(at))
    }

    /// Prepares `prepare` at `version`, unless its transaction was decided
    /// already: then this is how. A transaction behind the fence is not
    /// prepared.
    fn prepare(
        &mut self,
        version: Version,
        prepare: Prepare,
        graph: &mut (dyn Graphing + Send),
    ) -> Result<Outcome, M::Error> {
        let id = prepare.id();
        if let Some(outcome) = self.locks.settled(version, (id, prepare.deadline())) {
            return Ok(outcome);
        }
        let Some(part) = prepare.listed() else {
            return Ok(Outcome::Aborted(Abort::Unlisted(id)));
        };
        if let Err(abort) = self.admit(version, &prepare, graph)? {
            return Ok(Outcome::Aborted(abort));
        }
        let (now, until) = (self.clock.now(), self.expires(prepare.transaction())?);
        self.locks.lock(prepare, part, (now, until));
        let moments = Moments::past(now).until(until);
        Ok(Outcome::Prepared { version, moments })
    }

    /// Looks whether all is at `version` as the part of `prepare`, which is
    /// new here, needs it to commit. The inner error is what is not.
    fn admit(
        &self,
        version: Version,
        prepare: &Prepare,
        graph: &mut (dyn Graphing + Send),
    ) -> Result<Result<(), Abort>, M::Error> {
        if let Some(cause) = prepare.part().cause() {
            match self.unmet(&cause) {
                Ok(None) => {}
                Ok(Some(_)) => return Ok(Err(Abort::Delivered)),
                Err(abort) => return Ok(Err(abort)),
            }
        }
        // A part that hands a span over reads nothing.
        let hands = prepare.part().hands().is_some();
        if !hands && let Err(abort) = self.check(version, prepare.transaction())? {
            return Ok(Err(abort));
        }
        let drawn = prepare.part().edges();
        if let Some(by) = prepare.part().writer()
            && let Err(abort) = self.procedures.written_by(
                by.app(),
                by.release(),
                (prepare.transaction().writes(), drawn),
            )
        {
            return Ok(Err(abort));
        }
        let left = prepare.part().leaves();
        if let Err(abort) = left.map_or(Ok(()), |left| self.procedures.holds(left)) {
            return Ok(Err(abort));
        }
        // An edge is missing, or a read another, only once no part on its
        // way is of it.
        let taken = self.locks.holds_edges(drawn).map_or(Ok(()), Err);
        if let Err(abort) = taken.and_then(|()| graph.takes(drawn)) {
            return Ok(Err(abort));
        }
        Ok(self.moving().passes(prepare))
    }

    /// Decides `decide` at `version`: the part to carry out when it commits
    /// one this state prepared, and the moment it commits at, otherwise
    /// how the transaction came out.
    /// A transaction this state does not know of is not decided once it may
    /// have been, and been forgotten. Behind the fence but not forgotten
    /// yet, it was never decided here, and never will be committed: it
    /// aborts, for the shards that prepared their parts to be told. Nor is
    /// one decided that is told to commit too far past `moment`, by a
    /// coordinator or a primary whose clock is wrong: past the command's own
    /// stamp, not the state's clock, which such commits would move on one
    /// after another.
    fn decide(
        &mut self,
        (version, moment): (Version, Deadline),
        decide: &Decide,
    ) -> Result<(Prepare, Deadline), Outcome> {
        let id = decide.id();
        if let Some(outcome) = self.locks.told(id) {
            return Err(outcome);
        }
        let held = self.locks.moments(id);
        if held.is_none() && self.locks.is_forgotten(decide.deadline()) {
            return Err(Outcome::Aborted(Abort::Fenced(id)));
        }
        // What is decided in a span about to change hands goes with it.
        if held.is_none()
            && let Some(abort) = self.locks.gives(decide.primary().key())
        {
            return Err(Outcome::Aborted(abort));
        }
        let commits = self
            .commits_at((self.clock.now(), moment), decide)
            .map_err(Outcome::Aborted)?;
        let decided = commits.map_or(Decided::Aborted, |at| {
            Decided::Committed(Stamp::new(version, at))
        });
        let prepared = self
            .locks
            .decide(id, decide.primary(), decide.deadline(), decided);
        prepared.zip(commits).ok_or_else(|| {
            self.transit.turn_back(id);
            Outcome::Aborted(Abort::RolledBack(id))
        })
    }

    /// The moment the part this state prepared commits at as `decide`,
    /// stamped with `moment`, applies with the clock at `now`: `None` when
    /// it drops the part, or comes once a value the transaction read has
    /// expired, or this state holds none.
    ///
    /// # Errors
    ///
    /// [`Abort::Skewed`] when it is told to commit too far past `moment`.
    fn commits_at(
        &self,
        (now, moment): (Deadline, Deadline),
        decide: &Decide,
    ) -> Result<Option<Deadline>, Abort> {
        let Some(here) = self.locks.moments(decide.id()) else {
            return Ok(None);
        };
        let (told, commits) = match decide.decision() {
            Decision::Commit(moments) => (moments.first(), moments.and(here).at(now)),
            Decision::Committed(at) => (at, Some(at)),
            Decision::Abort => return Ok(None),
        };
        if told > moment.furthest() {
            return Err(Abort::Skewed(decide.id()));
        }
        Ok(commits)
    }

    /// Takes `step` of forgetting decisions, at `version`, telling `noted`
    /// of each decision it forgets.
    fn collect(
        &mut self,
        version: Version,
        step: Collect,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Outcome {
        match step {
            Collect::Fence(horizon) => {
                if let Err(abort) = self.locks.fence(horizon) {
                    return Outcome::Aborted(abort);
                }
            }
            Collect::Forget(horizon) => self.locks.forget(horizon, |id| noted(Noted::Txn(id))),
        }
        Outcome::Committed(version)
    }

    /// Applies the writes of a transaction that commits at `version`, as
    /// [`Self::write`] does, and then has `noted` hear what it tells.
    fn commit<N: FnMut(Noted<'_>)>(
        &mut self,
        version: Version,
        (writes, telling): (WriteBatch, Option<Telling>),
        noted: &mut N,
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        let committed = self.write(version, writes, noted)?;
        if let Some(telling) = &telling {
            noted(Noted::Told(telling));
        }
        Ok(committed)
    }

    /// Applies `writes` at `version`, at the clock's moment, telling
    /// `noted` of each key whose versions it changed and of each version
    /// whose moment it marked or forgot. The keys it does not write are
    /// left as they are: see [`KvState::forget_owed`].
    fn write<N: FnMut(Noted<'_>)>(
        &mut self,
        version: Version,
        writes: WriteBatch,
        noted: &mut N,
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        self.version = version;
        let forgetting = self.forgetting();
        let _marked = self.clock.mark(version, forgetting.horizon(), |marked| {
            noted(Noted::Moment(marked));
        });
        let mut superseded = 0_u64;
        for op in writes.into_ops() {
            let Some((key, value)) = self.written(op)? else {
                continue;
            };
            let (due, procedures) = (&mut self.due, &mut self.procedures);
            let mut recount = None;
            let mut told = |held: Option<&[u8]>, wrote: Option<&[u8]>, tell: &mut N| {
                superseded = superseded.saturating_add(left_behind(&key, held));
                recount = procedures.wrote(&key, held, wrote);
                tell(Noted::took(&key, held, wrote));
                tell(Noted::Put(version, &key, wrote.and_then(Stored::read)));
            };
            let row @ (_, wrote) = (version, value.as_deref());
            if let Laid::Over(at) = self
                .keys
                .overlay(&key, row, |held| told(held, wrote, noted))?
            {
                noted(Noted::Wrote(&key));
                self.charges.wrote((&key, recount), &self.keys, version)?;
                due.add(key, at);
                continue;
            }
            self.keys.write(&key, version, |history| {
                let before = history.due();
                told(history.value(), value.as_deref(), noted);
                history.write(version, value.map(Vec::into_boxed_slice));
                let _forgot = forgetting.forget(&key, history, noted);
                due.moved(&key, before, history.due());
                noted(Noted::Key(&key, Some(history)));
            })?;
            self.charges.wrote((&key, recount), &self.keys, version)?;
        }
        self.lookback.count(version, superseded);
        Ok(Outcome::Committed(version))
    }

    /// The key `op` writes and the value it records there, if it writes
    /// one: a removal of a key every read already sees removed changes no
    /// read, and a transaction that read the key stays as valid, so it
    /// writes nothing, and leaves no history to keep, prove and forget.
    fn written(&self, op: KvOp) -> Result<Option<Recorded>, M::Error>
    where
        M: Medium,
    {
        match op {
            KvOp::Put { key, value, ends } => {
                let lifetime = ends.counted_from(self.clock.now());
                Ok(Some((key, Some(Stored::new(&value, lifetime).encode()))))
            }
            KvOp::Delete { key } => {
                let history = self.keys.versions(&key, Depth::last(self.version))?;
                let holds = history.is_some_and(|history| history.value().is_some());
                Ok(holds.then_some((key, None)))
            }
        }
    }

    /// The newest value of `key` and its lifetime, whether or not it is
    /// still there at the clock's moment.
    fn stored(&self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, M::Error> {
        let Some(history) = self.keys.versions(key, Depth::last(self.version))? else {
            return Ok(None);
        };
        Ok(history
            .value()
            .and_then(Stored::read)
            .map(|stored| (stored.value().to_vec(), stored.lifetime())))
    }

    /// Among the next `most` keys from `start` on whose newest version is
    /// a value, the ones whose values have expired by the later of the
    /// clock's moment and `moment`, for a leader to reap with
    /// [`Op::Reap`](crate::Op::Reap); the key to look on from; and when the
    /// next of them expire. A leader passes its own clock's moment: the
    /// state's moves on only as commands apply.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn expired(
        &self,
        start: &[u8],
        most: usize,
        moment: Deadline,
    ) -> Result<Expired, M::Error> {
        let now = self.clock.now().max(moment);
        let mut looked = self
            .latest()
            .stored_range(Bound::Included(start), Bound::Unbounded);
        let mut keys = Vec::new();
        let mut soonest: Option<Deadline> = None;
        for record in looked.by_ref().take(most) {
            let (key, stored) = record?;
            let Some(lifetime) = Stored::read(&stored).map(Stored::lifetime) else {
                continue;
            };
            if lifetime.lives_at(now) {
                let ends = lifetime.deadline();
                soonest = soonest.into_iter().chain(ends).min();
            } else {
                keys.push(key.into_owned());
            }
        }
        let next = looked.next().transpose()?.map(|(key, _)| key.into_owned());
        Ok(Expired {
            keys,
            next,
            soonest,
        })
    }

    /// Moves every key at or after `at`, with its history, into a new state
    /// at the same version and retention; this state keeps the keys before
    /// `at`. Each half reads at every readable version as the whole did
    /// for its keys. The new state keeps its keys on `into`, which keeps
    /// none.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn split_off(&mut self, at: &[u8], into: M) -> Result<Self, M::Error>
    where
        M: Medium,
    {
        // The held version's keys are no longer all here.
        self.held = None;
        let counted = self.charges.split_off(at, &self.keys, self.version)?;
        let keys = self.keys.split_off(at, into, self.version)?;
        let (charges, areas) =
            counted.unwrap_or_else(|| (Charges::Apart, keys.areas().unwrap_or_default()));
        let moved: Usage = areas.into_iter().collect();
        Ok(Self {
            keys,
            version: self.version,
            lookback: self.lookback.clone(),
            clock: self.clock.clone(),
            locks: self.locks.split_off(at),
            procedures: self.procedures.split_off(at, moved),
            transit: self.transit.split_off(at),
            held: None,
            due: self.due.halved(),
            charges,
        })
    }

    /// Holds the current version readable, with every key's versions as
    /// they are, to be cut a chunk at a time by [`KvState::next_chunk`] while
    /// writes go on: they forget nothing a read at the held version sees
    /// until the last chunk is cut, the state splits or it is held again.
    pub fn hold(&mut self) -> Held {
        self.held = None;
        self.held = Some(HeldAt::new(self.version, self.forgetting()));
        Held::at(self.version)
    }

    /// The next chunk of the version `held`, cut by `cut` and encoded as
    /// [`Chunk::encode`] writes it, or `None` past the last, when the
    /// state lets the version go. Resuming after the last chunk's keys
    /// cuts as [`KvState::chunks`] would have at the held version.
    ///
    /// # Errors
    ///
    /// [`Uncut::Moved`] when the state no longer holds the version: it
    /// split, was held again or is another state. [`Uncut::Io`] when a key
    /// or value is too long for its prefix, or the medium fails.
    pub fn next_chunk(&mut self, held: &mut Held, cut: Cut) -> Result<Option<Vec<u8>>, Uncut>
    where
        M: Medium,
    {
        if held.is_cut() {
            return Ok(None);
        }
        let is_held = self.holds(held.version());
        if self.version != held.version() && !is_held {
            return Err(Uncut::Moved);
        }
        let chunk = held.cut_next(&self.keys, cut, self.version)?;
        if chunk.is_none() && is_held {
            self.held = None;
        }
        Ok(chunk)
    }

    /// Whether a reader holds version `at`.
    fn holds(&self, at: Version) -> bool {
        self.held.is_some_and(|held| held.is_at(at))
    }

    /// Whether a transaction across shards is prepared here and not decided
    /// yet. A shard does not split while one is: its keys could straddle
    /// the halves.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.locks.is_locked()
    }

    /// The spans of keys on their way to this state, or that left it.
    #[must_use]
    pub const fn moving(&self) -> Moving<'_, M> {
        let kept = Kept::new(&self.keys, self.version);
        let beside = (&self.transit, &self.locks);
        Moving::new(kept, beside, &self.procedures, self.clock.now())
    }

    /// What holds `key` still, for a handover, if anything does: the shard
    /// takes no write there until the handover is decided.
    #[must_use]
    pub fn shuts(&self, key: &[u8]) -> Option<Abort> {
        self.locks.shuts(key)
    }

    /// The first lock of a transaction across shards prepared here that a
    /// write of `batch` runs into, which would abort it now.
    #[must_use]
    pub fn blocks(&self, batch: &WriteBatch) -> Option<Abort> {
        self.locks.conflict(&ReadSet::default(), batch)
    }

    /// The abort of a change to `edges` of the shard's graph that would
    /// run into a part prepared here: two changes to one edge, one of them
    /// its removal, that of a vertex of it among those
    /// ([`EdgeIntents::contends`]).
    #[must_use]
    pub fn blocks_edges(&self, edges: &EdgeIntents) -> Option<Abort> {
        self.locks.holds_edges(edges)
    }

    /// The abort of `addition`, of a vertex to the shard's graph, that would
    /// add to a list that a part prepared here read
    /// ([`EdgeIntents::listed_before`]).
    #[must_use]
    pub fn blocks_addition(&self, addition: &Change) -> Option<Abort> {
        self.locks.holds_lists(addition)
    }

    /// Whether `prepare` is one the state would look at anew: it neither
    /// holds it nor knows how it was decided, nor may have forgotten that.
    #[must_use]
    pub fn is_new(&self, prepare: &Prepare) -> bool {
        self.standing(prepare.id()).is_none() && !self.locks.is_fenced(prepare.deadline())
    }

    /// The transactions across shards prepared here and not decided yet:
    /// their primary keys say where to ask how they were decided, and
    /// their deadlines when that may be done.
    pub fn pending(&self) -> impl Iterator<Item = &Prepare> {
        self.locks.pending()
    }

    /// The transactions across shards decided here whose decisions are
    /// still kept, in id order.
    pub fn decisions(&self) -> impl Iterator<Item = (TxnId, Decided)> + '_ {
        self.locks.decisions()
    }

    /// Whether every key, and every part of a transaction prepared here,
    /// is in `held`.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn fits(&self, held: &Spans) -> Result<bool, M::Error> {
        for key in self.keys() {
            if !held.contains(&key?) {
                return Ok(false);
            }
        }
        Ok(self.locks.fits(held))
    }

    /// Where the transaction across shards `id` stands here, if this
    /// state knows of it.
    #[must_use]
    pub fn standing(&self, id: TxnId) -> Option<Standing> {
        self.locks.standing(id)
    }

    /// The part of the transaction across shards `id` this state holds
    /// prepared, if it holds one: prepared and not decided yet.
    #[must_use]
    pub fn prepared(&self, id: TxnId) -> Option<&Prepare> {
        self.locks.prepared(id)
    }

    /// Where every transaction across shards this state knows of stands,
    /// in id order.
    pub fn standings(&self) -> impl Iterator<Item = (TxnId, Standing)> + '_ {
        self.locks.standings()
    }

    /// How the transaction `id` was decided here, if it was.
    #[must_use]
    pub fn decided(&self, id: TxnId) -> Option<Decided> {
        self.locks.decided(id)
    }

    /// Whether `transaction` may commit now: its read version is readable,
    /// nothing it read was written after it, and no prepared transaction
    /// holds what it touches.
    /// Confirms `read` on this state, the state it read, at its read
    /// version or any later one: its read version, at which it is
    /// serializable.
    ///
    /// Any later state will do. A transaction across shards whose effects
    /// it could have seen elsewhere was prepared here before the read
    /// version, so it is still locked here, or decided after the read
    /// version.
    ///
    /// # Errors
    ///
    /// The [`Abort`] that applying it as a [`Transaction`] would give: a
    /// write after the read version touched what it read, a prepared
    /// transaction holds a key it read, or the read version is forgotten.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn confirm(&self, read: &ReadOnly) -> Result<Result<Version, Abort>, M::Error> {
        let transaction = read.transaction();
        Ok(self
            .check(self.version, transaction)?
            .map(|()| transaction.read_at()))
    }

    /// Whether `transaction` may commit at `version`, at the clock's
    /// moment.
    fn check(
        &self,
        version: Version,
        transaction: &Transaction,
    ) -> Result<Result<(), Abort>, M::Error> {
        if let Err(stale) = self.validate(version, transaction.read_at(), transaction.reads())? {
            return Ok(Err(stale.into()));
        }
        Ok(self
            .locks
            .conflict(transaction.reads(), transaction.writes())
            .map_or(Ok(()), Err))
    }

    /// The first moment at which a value `transaction` read, alive at the
    /// clock's, has expired, or the last there is.
    fn expires(&self, transaction: &Transaction) -> Result<Deadline, M::Error> {
        let now = self.clock.now();
        let expires = |stored: &[u8]| {
            let lifetime = Stored::read(stored)?.lifetime();
            lifetime.deadline().filter(|_| lifetime.lives_at(now))
        };
        let latest = self.latest();
        let reads = transaction.reads();
        let mut until = Deadline::MAX;
        for key in reads.keys() {
            let history = self.keys.versions(key, Depth::last(self.version))?;
            let ends = history.and_then(|history| expires(history.value()?));
            until = until.min(ends.unwrap_or(Deadline::MAX));
        }
        let ranged = reads
            .ranges()
            .iter()
            .flat_map(|range| latest.stored_range(range.start(), range.end()));
        for record in ranged {
            let (_, stored) = record?;
            until = until.min(expires(&stored).unwrap_or(Deadline::MAX));
        }
        Ok(until)
    }

    /// Whether the newest values are as `read` says.
    fn bears_out(&self, read: &Scout) -> Result<bool, M::Error> {
        let latest = self.latest();
        for (key, value) in read.values() {
            if latest.get(key)?.as_deref() != value {
                return Ok(false);
            }
        }
        for (span, said) in read.spans() {
            let held = latest.range(Bound::Included(span.start()), span.end().bound());
            if !holds_just(held, said)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether `transaction`'s read version is readable, nothing it read
    /// was written after it, and nothing it may have read alive is gone
    /// at the clock's moment: a read of it at `version` would differ.
    ///
    /// A read at the read version judges deadlines at the moment the
    /// version was made at: a value alive then and gone now reads
    /// otherwise at the newest version.
    fn validate(
        &self,
        version: Version,
        read_at: Version,
        reads: &ReadSet,
    ) -> Result<Result<(), Stale>, M::Error> {
        if let Err(unreadable) = self.readable(read_at) {
            return Ok(Err(unreadable.into()));
        }
        let (then, now) = (self.clock.at(read_at), self.clock.now());
        let written_since = |key: &[u8], history: &History<'_>| {
            let newest = history.newest();
            if newest > read_at {
                return Some(Stale::Written {
                    key: key.to_vec(),
                    version: newest,
                });
            }
            // It read the value the key still has.
            let lifetime = history.value().and_then(Stored::read).map(Stored::lifetime);
            let expired =
                lifetime.is_some_and(|lifetime| lifetime.lives_at(then) && !lifetime.lives_at(now));
            expired.then(|| Stale::Written {
                key: key.to_vec(),
                version,
            })
        };
        for key in reads.keys() {
            let history = self.keys.versions(key, Depth::last(self.version))?;
            if let Some(stale) = history.and_then(|history| written_since(key, &history)) {
                return Ok(Err(stale));
            }
        }
        let ranged = reads
            .ranges()
            .iter()
            .flat_map(|range| self.lasts(range.start(), range.end()));
        for record in ranged {
            let (key, history) = record?;
            if let Some(stale) = written_since(&key, &history) {
                return Ok(Err(stale));
            }
        }
        Ok(Ok(()))
    }

    /// The newest version.
    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    /// How many versions stay readable.
    #[must_use]
    pub const fn retention(&self) -> Retention {
        self.lookback.retention()
    }

    /// The oldest version that still reads as it was.
    #[must_use]
    pub fn horizon(&self) -> Version {
        self.lookback.horizon(self.version)
    }

    fn readable(&self, at: Version) -> Result<(), Unreadable> {
        let floor = self.transit.floor();
        if at < floor {
            return Err(Unreadable::Forgotten { at, horizon: floor });
        }
        self.lookback.readable(self.version, at)
    }

    /// The state as it was at version `at`, at the moment the version
    /// was made at: values whose deadline was past then are gone.
    ///
    /// # Errors
    ///
    /// When `at` is behind [`KvState::horizon`] or ahead of
    /// [`KvState::version`].
    pub fn view(&self, at: Version) -> Result<View<'_, M>, Unreadable> {
        self.view_by(at, Deadline::ZERO)
    }

    /// As [`KvState::view`], at `moment` if that is later: for a reader that
    /// saw version `at` while it was the newest, and judges deadlines by the
    /// clock it saw it at.
    ///
    /// # Errors
    ///
    /// As [`KvState::view`].
    pub fn view_by(&self, at: Version, moment: Deadline) -> Result<View<'_, M>, Unreadable> {
        self.readable(at)?;
        Ok(View::new(
            &self.keys,
            self.version,
            self.clock.at_version_by(at, moment),
        ))
    }

    /// The last moment nothing can still commit at here, on the clock the
    /// shards share: before the last command's, since more may apply at
    /// that, and no later than any part prepared and not decided yet,
    /// which commits past the moment it was prepared at.
    #[must_use]
    pub fn closed(&self) -> Deadline {
        self.closed_by(Deadline::ZERO)
    }

    /// As [`KvState::closed`], where every command from now on applies past
    /// `pledged` too.
    #[must_use]
    pub fn closed_by(&self, pledged: Deadline) -> Deadline {
        let before = self.clock.now().before().max(pledged);
        self.locks
            .earliest()
            .map_or(before, |prepared| prepared.min(before))
    }

    /// The transaction across shards prepared here first, if it may still
    /// commit at or before `moment`: until it is decided,
    /// [`KvState::as_of`] cannot read that moment, however far the
    /// clock moves on. [`Abort::Held`] says where it is decided.
    #[must_use]
    pub fn held_before(&self, moment: Deadline) -> Option<Abort> {
        self.locks.held_before(moment)
    }

    /// The state as of `moment`: what had committed by then, whenever the
    /// shard was told, and nothing after. Reads of several shards as of
    /// one moment see each transaction across them whole or not at all,
    /// with no lock and nothing to check later
    /// (`specs/snapshot/snapshot.qnt`).
    ///
    /// # Errors
    ///
    /// When `moment` is past [`KvState::closed`], or behind the
    /// [`KvState::horizon`].
    pub fn as_of(&self, moment: Deadline) -> Result<View<'_, M>, Unsettled> {
        self.as_of_by(moment, Deadline::ZERO)
    }

    /// As [`KvState::as_of`], where the shard's leader sees to it that every
    /// command from now on applies past `pledged`, however far the clock is.
    ///
    /// # Errors
    ///
    /// As [`KvState::as_of`], but up to `pledged` no moment is past the
    /// clock's.
    pub fn as_of_by(&self, moment: Deadline, pledged: Deadline) -> Result<View<'_, M>, Unsettled> {
        let closed = self.closed_by(pledged);
        if moment > closed {
            return Err(Unsettled::Open { closed });
        }
        let seen = self.clock.as_of(moment, self.version);
        self.readable(seen.at()).map_err(|_| Unsettled::Forgotten)?;
        Ok(View::new(&self.keys, self.version, seen))
    }

    /// The state at its newest version, at the moment the last command
    /// applied at.
    #[must_use]
    pub fn latest(&self) -> View<'_, M> {
        self.latest_by(self.clock.now())
    }

    /// The state at its newest version, at `moment` or at the moment the
    /// last command applied at if that is later: the newest version holds
    /// until the next command, so a read of it may judge deadlines by
    /// the clock it reads by, such as a leader's.
    #[must_use]
    pub fn latest_by(&self, moment: Deadline) -> View<'_, M> {
        View::new(
            &self.keys,
            self.version,
            self.clock.latest_by(moment, self.version),
        )
    }

    /// The moment the last command applied at, on the clock the shard's
    /// commands carry.
    #[must_use]
    pub const fn now(&self) -> Deadline {
        self.clock.now()
    }

    /// What [`KvStateOn::now`] will be once `command` applies at `moment`:
    /// a decision of a transaction across shards moves the clock up to the
    /// moment the transaction commits at, which may be past its own.
    #[must_use]
    pub fn now_after(&self, moment: Deadline, command: &Command) -> Deadline {
        let now = self.now().max(moment);
        let Command::Decide(decide) = command else {
            return now;
        };
        // One that aborts as skewed moves it no further.
        let commits = self.commits_at((now, moment), decide).ok().flatten();
        commits.map_or(now, |at| at.max(now))
    }

    /// From which moment on the newest version reads as it does: that of its
    /// commit, if it was one the shard was told of late.
    #[must_use]
    pub fn made_at(&self) -> Deadline {
        self.clock.made_at(self.version)
    }

    /// The moment the version `marked` was made at, if the state keeps it
    /// as a mark: the clock moved on before it, and a read of a version
    /// still readable may need it. Versions from a mark to the next were
    /// made at the mark's moment.
    #[must_use]
    pub fn moment_of(&self, marked: Version) -> Option<Deadline> {
        self.clock.mark_of(marked)
    }

    /// Every version the state keeps the moment of, with the moment,
    /// oldest first: see [`KvState::moment_of`].
    pub fn moments(&self) -> impl ExactSizeIterator<Item = (Version, Deadline)> + '_ {
        self.clock.marks()
    }

    /// Every key with the versions of it still readable, in key order.
    pub fn all_versions(&self) -> M::Range<'_> {
        let depth = Depth::whole(self.version);
        self.keys.range(Bound::Unbounded, Bound::Unbounded, depth)
    }

    /// The versions of `key` still readable, if it has any.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn versions(&self, key: &[u8]) -> Result<Option<History<'_>>, M::Error> {
        self.keys.versions(key, Depth::whole(self.version))
    }

    /// The newest value of `key`; see [`View::get`].
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn get(&self, key: &[u8]) -> Result<Option<Cow<'_, [u8]>>, M::Error> {
        self.latest().get(key)
    }

    /// The newest entries between `start` and `end`; see [`View::range`].
    pub fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a {
        self.latest().range(start, end)
    }

    /// Every entry at the newest version, in key order.
    #[must_use = "iterators do nothing unless consumed"]
    pub fn iter(&self) -> impl Iterator<Item = Result<Entry<'_>, M::Error>> {
        self.latest().range(Bound::Unbounded, Bound::Unbounded)
    }

    /// Every key the state keeps versions of, removed ones included, in
    /// key order.
    pub fn keys(&self) -> impl Iterator<Item = Result<Cow<'_, [u8]>, M::Error>> {
        self.all_versions().map(|record| record.map(|(key, _)| key))
    }

    /// How many keys it keeps versions of, removed ones included, as
    /// [`Self::keys`] lists them, but without a look at any.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.keys.count()
    }

    /// How many keys have a value at the newest version.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn len(&self) -> Result<usize, M::Error> {
        let mut len = 0_usize;
        for entry in self.iter() {
            let _entry = entry?;
            len = len.saturating_add(1);
        }
        Ok(len)
    }

    /// Whether no key has a value at the newest version.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn is_empty(&self) -> Result<bool, M::Error> {
        self.iter().next().transpose().map(|first| first.is_none())
    }

    /// The bytes the keys take, every kept version included: a tally the
    /// pages, or the tree in memory, keep.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn footprint(&self) -> Result<Footprint, M::Error> {
        self.keys.footprint(self.version)
    }

    /// Where its medium keeps its keys.
    #[must_use]
    pub fn keeping(&self) -> Keeping {
        self.keys.keeping()
    }

    /// The key to split the state at so that its footprint is cut in two
    /// halves as nearly even as whole keys allow.
    ///
    /// It is the first key past the first whose keys before it take at
    /// least half, or the last key when the last key alone takes more
    /// than half. `None` when the state keeps fewer than two keys, so that
    /// no split leaves both sides with a key. It goes down the tree, in
    /// pages or in memory, by the tallies of its branches.
    ///
    /// A key of a [`group`](crate::group) or of an app's plot moves the
    /// split to where its slot or plot begins, so that it stays whole:
    /// `None` when no key lies before it.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn middle(&self) -> Result<Option<Cow<'_, [u8]>>, M::Error> {
        if self.keys.count() < 2 {
            return Ok(None);
        }
        // Half rounded up, so an even cut is taken at once.
        let half = self.footprint()?.bytes().div_ceil(2);
        let Some(reached) = self.reaching(half)? else {
            return Ok(None);
        };
        let middle = self.after(&reached)?.unwrap_or(reached);
        let Some(start) = group::whole(&middle) else {
            return Ok(Some(middle));
        };
        let start = start.to_vec();
        Ok(self.holds_before(&start)?.then_some(Cow::Owned(start)))
    }

    /// The first key with which the keys up to it take at least `bytes`,
    /// more than none; `None` when all the keys take less. It goes down
    /// the tree as [`Self::middle`] does.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn reaching(&self, bytes: u64) -> Result<Option<Cow<'_, [u8]>>, M::Error> {
        self.keys.reaching(bytes, self.version)
    }

    /// The first key it keeps after `key`, removed or not.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn after(&self, key: &[u8]) -> Result<Option<Cow<'_, [u8]>>, M::Error> {
        let next = self.lasts(Bound::Excluded(key), Bound::Unbounded).next();
        Ok(next.transpose()?.map(|(after, _)| after))
    }

    /// Whether it keeps a key before `key`, removed or not.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn holds_before(&self, key: &[u8]) -> Result<bool, M::Error> {
        let first = self.lasts(Bound::Unbounded, Bound::Excluded(key)).next();
        Ok(first.transpose()?.is_some())
    }

    /// The keys between `start` and `end` with their last versions. An empty
    /// or reversed range yields nothing.
    fn lasts<'a>(&'a self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> M::Range<'a> {
        self.keys.range(start, end, Depth::last(self.version))
    }

    /// Writes the state as
    ///
    /// ```text
    /// version u64 | lookback | clock | keys u64
    /// (key | versions u32 | (version u64 | tag u8 | value?)*)*
    /// locks | procedures | transit
    /// ```
    ///
    /// keys in order and each key's versions newest first; tag 1 carries a
    /// length prefixed value as the state stores it, with its lifetime,
    /// tag 2 a patch that makes the value out of the one after it, and tag 0
    /// marks a removal. The clock is the moment the last command
    /// applied at, `u64`, then the marked versions and their moments,
    /// `count u32 | (version u64 | moment u64)*`. The lookback is
    /// the retention, the [`HistoryLimit`], the oldest version it lets read
    /// and the runs of versions counted, with their bytes. The locks are the
    /// prepared transactions and the decisions, the procedures the bodies
    /// of the Wasm components its calls ran, and the transit the keys it
    /// keeps but does not hold.
    ///
    /// # Errors
    ///
    /// When `out` fails, the medium fails, or a key or value is too long
    /// for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.version.get().to_le_bytes())?;
        self.lookback.encode(out)?;
        self.clock.encode(out)?;
        out.write_all(&self.keys.count().to_le_bytes())?;
        for record in self.all_versions() {
            let (key, history) = record.map_err(io::Error::other)?;
            put_record(out, &key, &history)?;
        }
        self.locks.encode(out)?;
        self.procedures.encode(out)?;
        self.transit.encode(out)
    }

    /// Reads a state written by [`KvState::encode`] off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends early, and
    /// [`DecodeError::Invalid`] when the retention is zero, keys are out of
    /// order, or a key's versions are empty, out of order or newer than
    /// the state, or the locks repeat a transaction.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError>
    where
        M: Medium<Error = Infallible> + Default,
    {
        let version = Version::new(reader.read()?);
        let lookback = Lookback::decode(reader, version)?;
        let clock = Clock::decode(reader, version)?;
        let count = reader.read::<u64>()?;
        let mut state = Self::new(lookback.retention());
        state.version = version;
        state.lookback = lookback;
        state.clock = clock;
        let mut last = None;
        for _ in 0..count {
            let (key, history) = read_record(reader, version)?;
            state.append(&mut last, key, history).sure()?;
        }
        state.locks = Locks::decode(reader, version)?;
        state.procedures = Procedures::decode(reader)?;
        state.transit = Transit::decode(reader, version)?;
        Ok(state)
    }

    /// The state's keys cut into chunks by `cut`, in key order. A state
    /// without keys has none.
    #[must_use]
    pub fn chunks(&self, cut: Cut) -> Chunks<'_, M> {
        Chunks::new(
            &self.keys,
            cut,
            self.version,
            self.version,
            Bound::Unbounded,
        )
    }

    /// The most chunks its keys cut into, whatever the cut: one a key.
    /// Whoever cuts them chunk by chunk stops there, should the cuts
    /// never end.
    #[must_use]
    pub fn most_chunks(&self) -> u64 {
        self.keys.count()
    }

    /// The chunk after the one whose last key is `after`, or the first
    /// when it is `None`, cut by `cut` and encoded as [`Chunk::encode`]
    /// writes it, with its last key: `None` past the last. Cut from one
    /// chunk to the next, they are the chunks [`KvState::chunks`] cuts.
    ///
    /// # Errors
    ///
    /// When the medium fails, or a key or value is too long for its
    /// prefix.
    pub fn chunk_after(
        &self,
        cut: Cut,
        after: Option<&[u8]>,
    ) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
        let after = after.map_or(Bound::Unbounded, Bound::Excluded);
        cut_after(&self.keys, cut, (self.version, self.version), after)
    }

    /// Writes all of the state but its keys: `version u64 | lookback |
    /// clock | locks | procedures | transit`, as [`KvState::encode`] writes
    /// them.
    ///
    /// # Errors
    ///
    /// When `out` fails or a lock is too long for its prefix.
    pub fn encode_head(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.version.get().to_le_bytes())?;
        self.lookback.encode(out)?;
        self.clock.encode(out)?;
        self.locks.encode(out)?;
        self.procedures.encode(out)?;
        self.transit.encode(out)
    }

    /// The state whose head [`KvState::encode_head`] wrote, over `keys`
    /// as they are: a medium that kept them through a restart, as of that
    /// head.
    ///
    /// # Errors
    ///
    /// When the head does not decode.
    pub fn reopen(head: &mut Reader<'_>, keys: M) -> Result<Self, DecodeError> {
        let version = Version::new(head.read()?);
        Ok(Self {
            keys,
            version,
            lookback: Lookback::decode(head, version)?,
            clock: Clock::decode(head, version)?,
            locks: Locks::decode(head, version)?,
            procedures: Procedures::decode(head)?,
            transit: Transit::decode(head, version)?,
            held: None,
            due: Due::Unknown,
            charges: Charges::Unknown,
        })
    }

    /// Takes what `state` holds in place of what this one does, on this
    /// one's medium, which takes keys in memory as they are: a state
    /// installed from a snapshot.
    ///
    /// # Errors
    ///
    /// When the medium fails; it may then hold part of either.
    pub fn refill(&mut self, state: KvState) -> Result<(), M::Error>
    where
        M: Medium,
    {
        self.keys.refill(state.keys, state.version)?;
        self.version = state.version;
        self.lookback = state.lookback;
        self.clock = state.clock;
        self.locks = state.locks;
        self.procedures = state.procedures;
        self.transit = state.transit;
        self.held = None;
        self.due = Due::Unknown;
        self.charges = Charges::of(&self.keys, self.version)?;
        Ok(())
    }

    /// The checkpoints of the store the keys are kept in, if they are
    /// kept in one; see [`Medium::checkpoints`]. One holds the keys as they
    /// were in the last refresh it [adopted](Self::adopt).
    pub fn checkpoints(&mut self) -> Option<Checkpoints<'_>>
    where
        M: Medium,
    {
        self.keys.checkpoints()
    }

    /// A copy of its keys to put into the store they are kept in, outside
    /// any lock on the state; see [`Medium::refresh`].
    pub fn refresh(&mut self) -> Option<Refresh>
    where
        M: Medium,
    {
        self.keys.refresh()
    }

    /// Has the store hold what `refreshed` put into it: the keys as they were
    /// when the refresh began, once it noted what changed since; see
    /// [`Medium::adopt`].
    ///
    /// # Errors
    ///
    /// When the store took a checkpoint since the refresh began.
    pub fn adopt(&mut self, refreshed: Refreshed) -> Result<Adopted, M::Error>
    where
        M: Medium,
    {
        self.keys.adopt(refreshed)
    }

    /// The owner's bytes of the newest checkpoint of the store the keys
    /// are kept in, if they are kept in one that has one.
    pub fn checkpointed(&self) -> Option<&[u8]>
    where
        M: Medium,
    {
        self.keys.checkpointed()
    }

    /// The keys as the newest checkpoint of the store they are kept in
    /// holds them, to read as they were while the state goes on: `None`
    /// in memory, or before the first checkpoint.
    ///
    /// # Errors
    ///
    /// When the checkpoint's head cannot be read or does not decode.
    pub fn checkpointed_keys(&self) -> Result<Option<PagedCheckpoint>, TreeError>
    where
        M: Medium,
    {
        Ok(self.keys.checkpointed_keys()?.map(PagedCheckpoint::new))
    }

    /// Puts a state back together from its head, as
    /// [`KvState::encode_head`] wrote it, and its chunks in order, as
    /// [`Chunk::encode`] wrote them. Each chunk must be read whole.
    ///
    /// It does not check where the chunks were cut: a manifest that names
    /// each chunk by its hash does.
    ///
    /// # Errors
    ///
    /// As [`KvState::decode`], and [`DecodeError::Invalid`] when a chunk
    /// is empty or its keys do not come after the last chunk's.
    pub fn assemble<'r>(
        head: &mut Reader<'_>,
        chunks: impl IntoIterator<Item = Reader<'r>>,
    ) -> Result<Self, DecodeError>
    where
        M: Medium<Error = Infallible> + Default,
    {
        let mut state = Self::reopen(head, M::default())?;
        let mut last = None;
        for chunk in chunks {
            let taken = state.take_chunk(chunk, last.as_deref()).sure()?;
            last = Some(taken.into_inner().1);
        }
        Ok(state)
    }

    /// Puts the keys of `chunk`, as [`Chunk::encode`] wrote it, read
    /// whole, into the state, past `after`, the last key of the chunk put
    /// in before it: a state put back together a chunk at a time, as
    /// [`KvState::assemble`] does. Hands back the keys it holds, from its
    /// first to its last.
    ///
    /// # Errors
    ///
    /// The outer error when the medium fails. The inner one,
    /// [`DecodeError`], when the chunk is empty or does not decode, or
    /// its keys are out of order or not past `after`: the keys before the
    /// one that is are put in.
    pub fn take_chunk(
        &mut self,
        mut chunk: Reader<'_>,
        after: Option<&[u8]>,
    ) -> Result<Result<RangeInclusive<Vec<u8>>, DecodeError>, M::Error>
    where
        M: Medium,
    {
        let mut first = None;
        let mut last = after.map(<[u8]>::to_vec);
        let count = match chunk.read::<u64>() {
            Ok(0) => return Ok(Err(DecodeError::Invalid)),
            Ok(count) => count,
            Err(error) => return Ok(Err(error)),
        };
        for _ in 0..count {
            let (key, history) = match read_record(&mut chunk, self.version) {
                Ok(record) => record,
                Err(error) => return Ok(Err(error)),
            };
            let _first = first.get_or_insert_with(|| key.clone());
            if let Err(error) = self.append(&mut last, key, history)? {
                return Ok(Err(error));
            }
        }
        if let Err(error) = chunk.finish() {
            return Ok(Err(error));
        }
        Ok(first
            .zip(last)
            .map(|(first, last)| first..=last)
            .ok_or(DecodeError::Invalid))
    }

    /// Adds `key` with `history` past `last`, the last key added, as a
    /// state being read back does.
    ///
    /// # Errors
    ///
    /// The outer error when the medium fails; the inner one,
    /// [`DecodeError::Invalid`], when `key` is not past `last`.
    fn append(
        &mut self,
        last: &mut Option<Vec<u8>>,
        key: Vec<u8>,
        history: Versions,
    ) -> Result<Result<(), DecodeError>, M::Error>
    where
        M: Medium,
    {
        if last.as_ref().is_some_and(|last| *last >= key) {
            return Ok(Err(DecodeError::Invalid));
        }
        self.keys
            .write(&key, self.version, |versions| *versions = history)?;
        *last = Some(key);
        Ok(Ok(()))
    }
}

/// What [`KvStateOn::expired`] found among the keys it looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Expired {
    /// Those whose values have expired.
    pub keys: Vec<Vec<u8>>,
    /// The key to look on from; `None` past the last.
    pub next: Option<Vec<u8>>,
    /// When the first value of the others expires, if any does.
    pub soonest: Option<Deadline>,
}

/// A key and what a write records there: its value, or none for a removal.
type Recorded = (Vec<u8>, Option<Vec<u8>>);

/// About how many bytes a write to `key` leaves to be kept for reads at older
/// versions, where it `held` a value: that value, and what it is found by. A key
/// that is removed would be gone but for them, whatever its value took.
fn left_behind(key: &[u8], held: Option<&[u8]>) -> u64 {
    let Some(value) = held else {
        return 0;
    };
    let kept = value.len().saturating_add(key.len()).saturating_add(TRACE);
    u64::try_from(kept).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests;
