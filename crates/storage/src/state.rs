//! The in-memory state: every key with the versions of its value that are
//! still readable.

use std::borrow::Cow;
use std::convert::Infallible;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::ops::{Bound, RangeInclusive};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_tree::{Checkpoints, TreeError};

use crate::across::{Deadline, TxnId};
use crate::command::Command;
use crate::command::batch::{KvOp, WriteBatch};
use crate::command::install::Writers;
use crate::command::kept::Procedures;
use crate::command::two_phase::{Collect, Decide, Decided, Decision, Prepare};
use crate::command::txn::{ReadOnly, ReadSet, Transaction};
use crate::lifetime::{Lifetime, Stored, alive};
use crate::outcome::{Abort, Outcome, Stale};
use crate::span::Span;
use crate::version::{Retention, Unreadable, Version};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;
#[cfg(feature = "verify")]
use vstd::view::View as _;

pub use self::any::{AnyMedium, AnyRange};
use self::chunks::cut_after;
pub use self::chunks::{Chunk, Chunks, Cut, Uncut};
use self::clock::{Clock, Stamped};
pub use self::footprint::Footprint;
use self::locks::Locks;
use self::medium::{Due, Forgetting, Reached, is_ordered};
pub use self::medium::{Keeping, Keys, Medium, Memory, MemoryRange, Record, Sure, Swept};
pub use self::paged::{Paged, PagedCheckpoint, PagedError, PagedRange};
pub use self::parcel::{Export, Parcel, ParcelDigest};
pub use self::standing::{Stage, Standing};
pub use self::strata::{Budget, Layering, Restrata, Spans, Strata, StrataRange, Stratified};

mod any;
mod chunks;
mod clock;
mod footprint;
mod holding;
mod locks;
mod medium;
mod paged;
mod parcel;
mod standing;
mod strata;

/// What applying a command changed, as
/// [`KvState::apply_noting`] tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Noted<'key> {
    /// The versions of this key.
    Key(&'key [u8]),
    /// Where this transaction across shards stands.
    Txn(TxnId),
    /// The moment this version was made at, which the state marks or
    /// forgets: see [`KvState::moment_of`].
    Moment(Version),
}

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
/// the newest, [`KvState::view`] for an older one.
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
    retention: Retention,
    clock: Clock,
    locks: Locks,
    procedures: Procedures,
    /// The version a reader holds readable past the retention, if one
    /// does: see [`KvState::hold`]. It is not part of the state, and is
    /// not encoded.
    held: Option<Version>,
    /// The keys whose versions the horizon is due to change: see
    /// [`Due`]. It follows from the keys, and is not encoded.
    due: Due,
}

/// The key-value state in memory.
pub type KvState = KvStateOn<Memory>;

/// The key-value state in pages on disk.
pub type PagedState = KvStateOn<Paged>;

/// States are equal by what they hold; a held version is not part of it.
impl<M: PartialEq> PartialEq for KvStateOn<M> {
    fn eq(&self, other: &Self) -> bool {
        self.keys == other.keys
            && self.version == other.version
            && self.retention == other.retention
            && self.clock == other.clock
            && self.locks == other.locks
    }
}

impl<M: Eq> Eq for KvStateOn<M> {}

impl KvStateOn<AnyMedium> {
    /// A copy as it is now, that shares its keys if they are in memory
    /// alone ([`AnyMedium::share`]): `None` for keys in pages. The copy
    /// holds no version for a reader.
    #[must_use]
    pub fn share(&self) -> Option<Self> {
        Some(Self {
            keys: self.keys.share()?,
            version: self.version,
            retention: self.retention,
            clock: self.clock.clone(),
            locks: self.locks.clone(),
            procedures: self.procedures.clone(),
            held: None,
            due: Due::Unknown,
        })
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
    pub const fn on(keys: M, retention: Retention) -> Self {
        Self {
            keys,
            version: Version::ZERO,
            retention,
            clock: Clock::new(),
            locks: Locks::EMPTY,
            procedures: Procedures::EMPTY,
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
            retention: self.retention,
            clock: self.clock,
            locks: self.locks,
            procedures: self.procedures,
            held: self.held,
            due: self.due,
        }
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
            retention: self.retention,
            clock: self.clock.clone(),
            locks: self.locks.clone(),
            procedures: self.procedures.clone(),
            held: None,
            due: Due::Unknown,
        })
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
        mut noted: impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        debug_assert!(version > self.version, "versions only grow");
        let stamped = self.clock.stamp(moment);
        let outcome = self.apply_stamped(version, command, &mut noted)?;
        // The command made `version` already, or wrote nothing.
        if stamped == Stamped::Ahead && self.version != version {
            let _made: Outcome = self.write(version, WriteBatch::new(), &mut noted)?;
        }
        Ok(outcome)
    }

    /// Applies `command` at `version`, at the clock's moment.
    fn apply_stamped(
        &mut self,
        version: Version,
        command: Command,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        if self.procedures.writers() == Writers::Apps
            && matches!(
                command,
                Command::Kv(_) | Command::Txn(_) | Command::Prepare(_)
            )
        {
            return Ok(Outcome::Aborted(Abort::Guarded));
        }
        let writes = match command {
            Command::Kv(batch) => match self.blocks(&batch) {
                None => batch,
                Some(abort) => return Ok(Outcome::Aborted(abort)),
            },
            Command::Txn(transaction) => match self.check(version, &transaction)? {
                Ok(()) => transaction.into_writes(),
                Err(abort) => return Ok(Outcome::Aborted(abort)),
            },
            Command::Prepare(prepare) => {
                noted(Noted::Txn(prepare.id()));
                return self.prepare(version, prepare);
            }
            Command::Decide(decide) => {
                noted(Noted::Txn(decide.id()));
                match self.decide(version, &decide) {
                    Ok(writes) => writes,
                    Err(outcome) => return Ok(outcome),
                }
            }
            Command::Collect(step) => return Ok(self.collect(version, step, noted)),
            Command::Script(script) => return self.run(version, &script, noted),
            Command::Call(call) => return self.call(version, &call, noted),
            Command::Outcalled(outcalled) => return self.answer(version, &outcalled, noted),
            Command::Install(install) => {
                self.procedures.install(install);
                WriteBatch::new()
            }
        };
        self.write(version, writes, noted)
    }

    /// Prepares `prepare` at `version`, unless its transaction was decided
    /// already: then this is how. A transaction behind the fence is not
    /// prepared, nor a part its outline does not name.
    fn prepare(&mut self, version: Version, prepare: Prepare) -> Result<Outcome, M::Error> {
        if let Some(outcome) = self.locks.told(prepare.id()) {
            return Ok(outcome);
        }
        if self.locks.is_fenced(prepare.deadline()) {
            return Ok(Outcome::Aborted(Abort::Fenced(prepare.id())));
        }
        if !self.locks.is_prepared(prepare.id()) {
            let Some(part) = prepare.listed() else {
                return Ok(Outcome::Aborted(Abort::Unlisted(prepare.id())));
            };
            if let Err(abort) = self.check(version, prepare.transaction())? {
                return Ok(Outcome::Aborted(abort));
            }
            if let Some(key) = self.expiring(prepare.transaction())? {
                return Ok(Outcome::Aborted(Abort::Expiring(key)));
            }
            self.locks.lock(prepare, part);
        }
        Ok(Outcome::Prepared(version))
    }

    /// Decides `decide` at `version`: the writes to apply when it commits
    /// a part this state prepared, otherwise how the transaction came out.
    /// A transaction behind the fence that this state does not know of is
    /// not decided: it may have been, and been forgotten.
    fn decide(&mut self, version: Version, decide: &Decide) -> Result<WriteBatch, Outcome> {
        let id = decide.id();
        if let Some(outcome) = self.locks.told(id) {
            return Err(outcome);
        }
        let held = self.locks.is_prepared(id);
        if !held && self.locks.is_fenced(decide.deadline()) {
            return Err(Outcome::Aborted(Abort::Fenced(id)));
        }
        let commits = decide.decision() == Decision::Commit && held;
        let decided = if commits {
            Decided::Committed(version)
        } else {
            Decided::Aborted
        };
        match self
            .locks
            .decide(id, decide.primary(), decide.deadline(), decided)
        {
            Some(prepared) if commits => Ok(prepared.into_transaction().into_writes()),
            Some(_) | None => Err(Outcome::Aborted(Abort::RolledBack(id))),
        }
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

    /// Applies `writes` at `version`, at the clock's moment, telling
    /// `noted` of each key whose versions it changed and of each version
    /// whose moment it marked or forgot.
    fn write(
        &mut self,
        version: Version,
        writes: WriteBatch,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        self.version = version;
        let forgetting = Forgetting::new(self.forgetting(), self.retention.get());
        let _marked = self.clock.mark(version, forgetting.horizon(), |marked| {
            noted(Noted::Moment(marked));
        });
        for op in writes.into_ops() {
            let (key, value) = match op {
                KvOp::Put {
                    key,
                    value,
                    lifetime,
                } => {
                    let stored = Stored::new(&value, lifetime).encode();
                    (key, Some(stored))
                }
                KvOp::Delete { key } => {
                    // A removal of a key every read already sees removed
                    // changes no read, and a transaction that read the
                    // key stays as valid: it writes nothing, so that
                    // removing what is not there leaves no history to
                    // keep, prove and forget.
                    if !self.holds(&key)? {
                        continue;
                    }
                    (key, None)
                }
            };
            noted(Noted::Key(&key));
            let due = &mut self.due;
            self.keys.write(&key, version, |history| {
                let before = history.due();
                history.write(version, value);
                forget_reached(history, forgetting);
                due.moved(&key, before, history.due());
            })?;
        }
        self.forget_due(forgetting, noted)?;
        Ok(Outcome::Committed(version))
    }

    /// Whether the newest version of `key` holds a value.
    fn holds(&self, key: &[u8]) -> Result<bool, M::Error>
    where
        M: Medium,
    {
        let history = self.keys.versions(key, self.version)?;
        Ok(history.is_some_and(|history| history.at(history.newest()).is_some()))
    }

    /// Forgets the versions behind the horizon of the keys `forgetting`
    /// reached, or of every key when it does not know which those are.
    fn forget_due(
        &mut self,
        forgetting: Forgetting,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(), M::Error>
    where
        M: Medium,
    {
        match self.due.reached(forgetting.lax()) {
            Reached::Keys(keys) => {
                for key in keys {
                    self.forget_key(key, forgetting, noted)?;
                }
            }
            Reached::Unknown => {
                let mut due = Due::none();
                self.keys.sweep(self.version, |key, history| {
                    let (swept, next) = sweeping(key, history, forgetting, noted);
                    due.add(key.to_vec(), next);
                    swept
                })?;
                self.due = due;
            }
        }
        Ok(())
    }

    /// Forgets the versions of `key` behind `horizon`, and notes when it
    /// is due next.
    ///
    /// The list of keys due keeps an entry each time a key's due version
    /// moves and drops none of the old ones, so most entries it reaches
    /// for a key written often are stale: the key is due later, under the
    /// entry its last move made. Such a key is left as it is and not noted
    /// again, so that a key has one live entry however often it is
    /// written, and reaching it costs no copy of its versions.
    fn forget_key(
        &mut self,
        key: Vec<u8>,
        forgetting: Forgetting,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(), M::Error>
    where
        M: Medium,
    {
        let next = self.keys.sweep_key(
            &key,
            self.version,
            |history| forgetting.reaches(history.due()),
            |key, history| sweeping(key, history, forgetting, noted),
        )?;
        if let Some(due) = next {
            self.due.add(key, due);
        }
        Ok(())
    }

    /// The newest value of `key` and its lifetime, whether or not it is
    /// still there at the clock's moment.
    fn stored(&self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, M::Error> {
        let Some(history) = self.keys.versions(key, self.version)? else {
            return Ok(None);
        };
        Ok(history
            .at(self.version)
            .and_then(Stored::read)
            .map(|stored| (stored.value().to_vec(), stored.lifetime())))
    }

    /// Among the next `most` keys from `start` on whose newest version is
    /// a value, the ones whose values have expired by the later of the
    /// clock's moment and `moment`, for a leader to reap with
    /// [`Op::Reap`](crate::Op::Reap); and the key to look on from, or
    /// `None` past the last. A leader passes its own clock's moment: the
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
        let mut expired = Vec::new();
        for record in looked.by_ref().take(most) {
            let (key, stored) = record?;
            if Stored::read(&stored).is_some_and(|stored| !stored.lifetime().lives_at(now)) {
                expired.push(key.into_owned());
            }
        }
        let next = looked.next().transpose()?.map(|(key, _)| key.into_owned());
        Ok((expired, next))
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
        Ok(Self {
            keys: self.keys.split_off(at, into, self.version)?,
            version: self.version,
            retention: self.retention,
            clock: self.clock.clone(),
            locks: self.locks.split_off(at),
            procedures: self.procedures.split_off(at),
            held: None,
            due: self.due.split_off(at),
        })
    }

    /// Holds the current version readable, with every key's versions as
    /// they are, to be cut a chunk at a time by [`Held::next_chunk`] while
    /// writes go on: they forget nothing a read at the held version sees
    /// until the last chunk is cut, the state splits or it is held again.
    pub const fn hold(&mut self) -> Held {
        self.held = Some(self.version);
        Held {
            at: self.version,
            after: Some(Bound::Unbounded),
        }
    }

    /// The horizon writes forget behind: the retention's, or the held
    /// version's when that is older.
    fn forgetting(&self) -> Version {
        let horizon = self.horizon();
        self.held
            .map_or(horizon, |held| horizon.min(self.retention.horizon(held)))
    }

    /// Whether a transaction across shards is prepared here and not decided
    /// yet. A shard does not split while one is: its keys could straddle
    /// the halves.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.locks.is_locked()
    }

    /// The first lock of a transaction across shards prepared here that a
    /// write of `batch` runs into, which would abort it now.
    #[must_use]
    pub fn blocks(&self, batch: &WriteBatch) -> Option<Abort> {
        self.locks.conflict(&ReadSet::default(), batch)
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
    /// is in `span`.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn fits(&self, span: &Span) -> Result<bool, M::Error> {
        for key in self.keys() {
            if !span.contains(&key?) {
                return Ok(false);
            }
        }
        Ok(self.locks.fits(span))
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

    /// A key `transaction` read whose value, alive at the clock's moment,
    /// has a deadline: a part that held it could see it expire before it
    /// is decided.
    fn expiring(&self, transaction: &Transaction) -> Result<Option<Vec<u8>>, M::Error> {
        let now = self.clock.now();
        let expires = |stored: &[u8]| {
            Stored::read(stored).is_some_and(|stored| {
                let lifetime = stored.lifetime();
                lifetime.lives_at(now) && lifetime.deadline().is_some()
            })
        };
        let latest = self.latest();
        let reads = transaction.reads();
        for key in reads.keys() {
            let history = self.keys.versions(key, self.version)?;
            if history.is_some_and(|history| history.at(self.version).is_some_and(expires)) {
                return Ok(Some(key.clone()));
            }
        }
        let ranged = reads
            .ranges()
            .iter()
            .flat_map(|range| latest.stored_range(range.start(), range.end()));
        for record in ranged {
            let (key, stored) = record?;
            if expires(&stored) {
                return Ok(Some(key.into_owned()));
            }
        }
        Ok(None)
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
        let written_since = |key: &[u8], history: &Versions| {
            let newest = history.newest();
            let lifetime = history
                .at(read_at)
                .and_then(Stored::read)
                .map(Stored::lifetime);
            let expired =
                lifetime.is_some_and(|lifetime| lifetime.lives_at(then) && !lifetime.lives_at(now));
            if newest > read_at {
                Some(Stale::Written {
                    key: key.to_vec(),
                    version: newest,
                })
            } else {
                expired.then(|| Stale::Written {
                    key: key.to_vec(),
                    version,
                })
            }
        };
        for key in reads.keys() {
            let history = self.keys.versions(key, self.version)?;
            if let Some(stale) = history.and_then(|history| written_since(key, &history)) {
                return Ok(Err(stale));
            }
        }
        let ranged = reads
            .ranges()
            .iter()
            .flat_map(|range| self.histories(range.start(), range.end()));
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
        self.retention
    }

    /// The oldest version that still reads as it was.
    #[must_use]
    pub const fn horizon(&self) -> Version {
        self.retention.horizon(self.version)
    }

    const fn readable(&self, at: Version) -> Result<(), Unreadable> {
        self.retention.readable(self.version, at)
    }

    /// The state as it was at version `at`, at the moment the version
    /// was made at: values whose deadline was past then are gone.
    ///
    /// # Errors
    ///
    /// When `at` is behind [`KvState::horizon`] or ahead of
    /// [`KvState::version`].
    pub fn view(&self, at: Version) -> Result<View<'_, M>, Unreadable> {
        self.readable(at)?;
        Ok(View {
            state: self,
            at,
            moment: self.clock.at(at),
        })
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
        View {
            state: self,
            at: self.version,
            moment: moment.max(self.clock.now()),
        }
    }

    /// The moment the last command applied at, on the clock the shard's
    /// commands carry.
    #[must_use]
    pub const fn now(&self) -> Deadline {
        self.clock.now()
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
        self.histories(Bound::Unbounded, Bound::Unbounded)
    }

    /// The versions of `key` still readable, if it has any.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn versions(&self, key: &[u8]) -> Result<Option<Cow<'_, Versions>>, M::Error> {
        self.keys.versions(key, self.version)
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
    /// A key of a [`group`](crate::group) moves the split to where its
    /// slot begins, so that the slot stays whole: `None` when no key lies
    /// before it.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn middle(&self) -> Result<Option<Cow<'_, [u8]>>, M::Error> {
        let Some(middle) = self.keys.middle(self.version)? else {
            return Ok(None);
        };
        let Some(start) = crate::group::start(&middle) else {
            return Ok(Some(middle));
        };
        let start = start.to_vec();
        match self
            .histories(Bound::Unbounded, Bound::Excluded(&start))
            .next()
        {
            Some(Err(error)) => Err(error),
            Some(Ok(_)) => Ok(Some(Cow::Owned(start))),
            None => Ok(None),
        }
    }

    /// The keys between `start` and `end` with their histories. An empty or
    /// reversed range yields nothing.
    fn histories<'a>(&'a self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> M::Range<'a> {
        self.keys.range(start, end, self.version)
    }

    /// Writes the state as
    ///
    /// ```text
    /// retention u64 | version u64 | clock | keys u64
    /// (key | versions u32 | (version u64 | tag u8 | value?)*)*
    /// locks | procedures
    /// ```
    ///
    /// keys in order and each key's versions oldest first; tag 1 carries a
    /// length prefixed value as the state stores it, with its lifetime,
    /// tag 0 marks a removal. The clock is the moment the last command
    /// applied at, `u64`, then the marked versions and their moments,
    /// `count u32 | (version u64 | moment u64)*`. The locks are the
    /// prepared transactions and the decisions, and the procedures the
    /// bodies of the Wasm components its calls ran.
    ///
    /// # Errors
    ///
    /// When `out` fails, the medium fails, or a key or value is too long
    /// for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.retention.get().get().to_le_bytes())?;
        out.write_all(&self.version.get().to_le_bytes())?;
        self.clock.encode(out)?;
        out.write_all(&self.keys.count().to_le_bytes())?;
        for record in self.all_versions() {
            let (key, history) = record.map_err(io::Error::other)?;
            put_record(out, &key, &history)?;
        }
        self.locks.encode(out)?;
        self.procedures.encode(out)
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
        let retention = NonZeroU64::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let version = Version::new(reader.read()?);
        let clock = Clock::decode(reader, version)?;
        let count = reader.read::<u64>()?;
        let mut state = Self::new(Retention::new(retention));
        state.version = version;
        state.clock = clock;
        let mut last = None;
        for _ in 0..count {
            let (key, history) = read_record(reader, version)?;
            state.append(&mut last, key, history).sure()?;
        }
        state.locks = Locks::decode(reader, version)?;
        state.procedures = Procedures::decode(reader)?;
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

    /// Writes all of the state but its keys: `retention u64 | version u64
    /// | clock | locks | procedures`, as [`KvState::encode`] writes them.
    ///
    /// # Errors
    ///
    /// When `out` fails or a lock is too long for its prefix.
    pub fn encode_head(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.retention.get().get().to_le_bytes())?;
        out.write_all(&self.version.get().to_le_bytes())?;
        self.clock.encode(out)?;
        self.locks.encode(out)?;
        self.procedures.encode(out)
    }

    /// The state whose head [`KvState::encode_head`] wrote, over `keys`
    /// as they are: a medium that kept them through a restart, as of that
    /// head.
    ///
    /// # Errors
    ///
    /// When the head does not decode.
    pub fn reopen(head: &mut Reader<'_>, keys: M) -> Result<Self, DecodeError> {
        let (retention, version, clock, locks, procedures) = read_head(head)?;
        Ok(Self {
            keys,
            version,
            retention,
            clock,
            locks,
            procedures,
            held: None,
            due: Due::Unknown,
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
        self.retention = state.retention;
        self.clock = state.clock;
        self.locks = state.locks;
        self.procedures = state.procedures;
        self.held = None;
        self.due = Due::Unknown;
        Ok(())
    }

    /// The checkpoints of the store the keys are kept in, if they are
    /// kept in one; see [`Medium::checkpoints`].
    ///
    /// # Errors
    ///
    /// When the medium fails to keep a key in the store.
    pub fn checkpoints(&mut self) -> Result<Option<Checkpoints<'_>>, M::Error>
    where
        M: Medium,
    {
        self.keys.checkpoints()
    }

    /// Moves keys a step towards where `layering` says they go; see
    /// [`Stratified::restrata`]. What the state holds and how it reads do
    /// not change.
    ///
    /// # Errors
    ///
    /// When the medium fails; the keys then read as they did.
    pub fn restrata(&mut self, layering: Layering<'_>) -> Result<Restrata, M::Error>
    where
        M: Stratified,
    {
        self.keys.restrata(layering, self.version)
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

/// Reads a head [`KvState::encode_head`] wrote: the retention, the
/// version, the clock and the locks.
/// What [`KvState::encode_head`] writes.
type Head = (Retention, Version, Clock, Locks, Procedures);

fn read_head(head: &mut Reader<'_>) -> Result<Head, DecodeError> {
    let retention = NonZeroU64::new(head.read()?).ok_or(DecodeError::Invalid)?;
    let version = Version::new(head.read()?);
    let clock = Clock::decode(head, version)?;
    let locks = Locks::decode(head, version)?;
    let procedures = Procedures::decode(head)?;
    Ok((Retention::new(retention), version, clock, locks, procedures))
}

/// Writes one key's record as [`KvState::encode`] writes it: the length
/// prefixed key, then its versions.
fn put_record(out: &mut (impl Write + ?Sized), key: &[u8], history: &Versions) -> io::Result<()> {
    put_bytes(out, key)?;
    history.encode(out)
}

/// Reads one record [`put_record`] wrote, none of its versions newer than
/// `newest`.
fn read_record(
    reader: &mut Reader<'_>,
    newest: Version,
) -> Result<(Vec<u8>, Versions), DecodeError> {
    let key = reader.bytes()?.to_vec();
    Ok((key, Versions::decode(reader, newest)?))
}

/// A version of a [`KvState`] held to be cut a chunk at a time: see
/// [`KvState::hold`].
#[derive(Debug)]
pub struct Held {
    at: Version,
    /// The keys the next chunk starts after; `None` once every chunk is
    /// cut.
    after: Option<Bound<Vec<u8>>>,
}

impl Held {
    /// The next chunk of the held version, cut by `cut` and encoded as
    /// [`Chunk::encode`] writes it, or `None` past the last, when the
    /// state lets the version go. Resuming after the last chunk's keys
    /// cuts as [`KvState::chunks`] would have at the held version.
    ///
    /// # Errors
    ///
    /// [`Uncut::Moved`] when `state` no longer holds the version: it split,
    /// was held again or is another state. [`Uncut::Io`] when a key or
    /// value is too long for its prefix, or the medium fails.
    pub fn next_chunk<M: Medium>(
        &mut self,
        state: &mut KvStateOn<M>,
        cut: Cut,
    ) -> Result<Option<Vec<u8>>, Uncut> {
        let Some(after) = &self.after else {
            return Ok(None);
        };
        if state.version != self.at && state.held != Some(self.at) {
            return Err(Uncut::Moved);
        }
        let after = after.as_ref().map(Vec::as_slice);
        let Some((bytes, last)) = cut_after(&state.keys, cut, (self.at, state.version), after)?
        else {
            self.after = None;
            if state.held == Some(self.at) {
                state.held = None;
            }
            return Ok(None);
        };
        self.after = Some(Bound::Excluded(last));
        Ok(Some(bytes))
    }
}

/// The state as it was at one version.
#[derive(Debug)]
pub struct View<'a, M = Memory> {
    state: &'a KvStateOn<M>,
    at: Version,
    /// The moment it judges deadlines at.
    moment: Deadline,
}

impl<M> Clone for View<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for View<'_, M> {}

/// A key and its value.
pub type Entry<'a> = (Cow<'a, [u8]>, Cow<'a, [u8]>);

/// The keys [`KvStateOn::expired`] found expired, and the key to look on
/// from.
pub type Expired = (Vec<Vec<u8>>, Option<Vec<u8>>);

impl<'a, M: Keys> View<'a, M> {
    /// The version it shows.
    #[must_use]
    pub const fn at(self) -> Version {
        self.at
    }

    /// The moment it judges deadlines at.
    #[must_use]
    pub const fn moment(self) -> Deadline {
        self.moment
    }

    /// The value of `key` at this version, if it is there at its moment.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn get(self, key: &[u8]) -> Result<Option<Cow<'a, [u8]>>, M::Error> {
        let versions = self.state.keys.versions(key, self.state.version)?;
        Ok(versions
            .and_then(|versions| value_at(versions, self.at))
            .and_then(|stored| alive(stored, self.moment)))
    }

    /// The entries with keys between `start` and `end` at this version
    /// whose values are there at its moment, in key order. An empty or
    /// reversed range yields nothing.
    pub fn range(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a {
        let moment = self.moment;
        self.stored_range(start, end)
            .filter_map(move |record| match record {
                Ok((key, stored)) => Some(Ok((key, alive(stored, moment)?))),
                Err(error) => Some(Err(error)),
            })
    }

    /// The entries as [`View::range`] reads them, but with their values
    /// as the state stores them, lifetime and all: alive or not.
    fn stored_range(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a {
        let at = self.at;
        self.state
            .histories(start, end)
            .filter_map(move |record| match record {
                Ok((key, history)) => Some(Ok((key, value_at(history, at)?))),
                Err(error) => Some(Err(error)),
            })
    }

    /// How many keys between `start` and `end` hold a value at this
    /// version, alive or not: as [`View::range`] reads them but for their
    /// lifetimes. At the newest version from the medium's tally, if it
    /// keeps one; at older ones by walking them.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn count_stored(self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, M::Error> {
        if self.at == self.state.version {
            return self.state.keys.holding(start, end, self.at);
        }
        self.stored_range(start, end)
            .try_fold(0_u64, |count, record| {
                record.map(|_| count.saturating_add(1))
            })
    }

    /// The key at `index`, from zero, among those [`View::count_stored`]
    /// counts between `start` and `end`.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn nth_stored(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Cow<'a, [u8]>>, M::Error> {
        if self.at == self.state.version {
            let found = self.state.keys.nth_holding(start, index, self.at)?;
            // Within the end as a range from just past the key would be.
            return Ok(found.filter(|key| is_ordered(Bound::Excluded(key), end)));
        }
        let skip = usize::try_from(index).unwrap_or(usize::MAX);
        let found = self.stored_range(start, end).nth(skip);
        found.map(|record| record.map(|(key, _)| key)).transpose()
    }
}

verus! {

/// The versions of one key's value that are still readable, oldest
/// first, each a value or a removal, each newer than the one before.
///
/// It encodes as the count of versions, `u32`, then each version, `u64`,
/// with tag `1` and a length prefixed value, or tag `0` for a removal.
///
/// Verus proves the reads and forgetting for histories of every length
/// (`verus/README.md`).
/// Next to them it keeps the bytes they encode to, as [`Footprint`] counts
/// them: a key written often keeps thousands, weighed on every write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Versions(Vec<(Version, Option<Vec<u8>>)>, u64);

/// The entries of `history` at or before version `at`, in proofs: a read
/// at `at` sees the last of them.
pub open spec fn seen(history: Seq<(Version, Option<Vec<u8>>)>, at: int) -> int
    decreases history.len(),
{
    if history.len() == 0 || history[0].0.raw() > at {
        0
    } else {
        1 + seen(history.drop_first(), at)
    }
}

impl Versions {
    /// The entries, in proofs.
    pub closed spec fn entries(self) -> Seq<(Version, Option<Vec<u8>>)> {
        self.0@
    }

    /// Each version is newer than the one before: what `decode` checks
    /// and `write` and `forget` keep.
    pub closed spec fn ordered(self) -> bool {
        forall|i: int, j: int|
            0 <= i < j < self.0.len() ==> #[trigger] self.0[i].0.raw() < #[trigger] self.0[j].0.raw()
    }

    /// The entry a read at `at` sees, in proofs: the last one written at or
    /// before it.
    pub closed spec fn visible(self, at: int) -> Option<(Version, Option<Vec<u8>>)> {
        let k = seen(self.0@, at);
        if k == 0 {
            None
        } else {
            Some(self.0@[k - 1])
        }
    }

    /// How many entries are at or before `at`: by bisection, as the
    /// versions are ordered.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        clippy::indexing_slicing,
        reason = "Verus proves every index in bounds and every step without overflow"
    )]
    fn written(&self, at: Version) -> (count: usize)
        requires
            self.ordered(),
        ensures
            count <= self.0.len(),
            forall|i: int| 0 <= i < count ==> #[trigger] self.0@[i].0.raw() <= at.raw(),
            forall|i: int| count <= i < self.0.len() ==> #[trigger] self.0@[i].0.raw() > at.raw(),
    {
        let (mut low, mut high) = (0_usize, self.0.len());
        while low < high
            invariant
                low <= high <= self.0.len(),
                forall|i: int| 0 <= i < low ==> #[trigger] self.0@[i].0.raw() <= at.raw(),
                forall|i: int| high <= i < self.0.len() ==> #[trigger] self.0@[i].0.raw() > at.raw(),
                forall|i: int, j: int|
                    0 <= i < j < self.0.len() ==> #[trigger] self.0[i].0.raw() < #[trigger] self.0[j].0.raw(),
            decreases high - low,
        {
            let middle = low + (high - low) / 2;
            if self.0[middle].0.get() <= at.get() {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    /// The entry a read at `at` sees: the last one written at or before it.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    fn entry(&self, at: Version) -> (entry: Option<&(Version, Option<Vec<u8>>)>)
        requires
            self.ordered(),
        ensures
            entry matches Some(e) ==> self.visible(at.raw()) == Some(*e),
            entry is None ==> self.visible(at.raw()) is None,
    {
        let count = self.written(at);
        proof { seen_is_counted(self.0@, at.raw(), count as int); }
        if count == 0 {
            None
        } else {
            Some(&self.0[count - 1])
        }
    }

    /// The value at version `at`: the one written last at or before it.
    #[must_use]
    #[verifier::external_body]
    pub fn at(&self, at: Version) -> Option<&[u8]> {
        self.entry(at).and_then(|(_, value)| value.as_deref())
    }

    /// The version that wrote the key last.
    #[expect(
        clippy::option_if_let_else,
        reason = "Verus has no specification of `map_or`"
    )]
    #[must_use]
    pub fn newest(&self) -> (newest: Version)
        ensures
            self.entries().len() == 0 ==> newest.raw() == 0,
            self.entries().len() > 0 ==> newest == self.entries().last().0,
    {
        match self.0.last() {
            Some(last) => last.0,
            None => Version::new(0),
        }
    }

    /// The versions as they were at `at`: those written at or before it,
    /// borrowed when that is all of them. `None` when all were written
    /// later.
    #[verifier::external]
    #[must_use]
    pub fn as_of(&self, at: Version) -> Option<Cow<'_, Self>> {
        if self.newest() <= at {
            return Some(Cow::Borrowed(self));
        }
        let written = self.0.iter().take_while(|(version, _)| *version <= at);
        let kept: Vec<_> = written.cloned().collect();
        (!kept.is_empty()).then_some(Cow::Owned(Self::holding(kept)))
    }

    /// The history of `entries`, oldest first, each newer than the one
    /// before.
    #[verifier::external]
    fn holding(entries: Vec<(Version, Option<Vec<u8>>)>) -> Self {
        let load = Footprint::of_versions(&entries);
        Self(entries, load)
    }

    /// Records `value` at `version`, the newest. A batch that writes a
    /// key twice keeps the last write.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    fn write(&mut self, version: Version, value: Option<Vec<u8>>)
        requires
            old(self).ordered(),
            old(self).0.len() > 0 ==> old(self).0@.last().0.raw() <= version.raw(),
        ensures
            final(self).ordered(),
            final(self).0.len() > 0,
            final(self).0@.last() == (version, value),
    {
        let len = self.0.len();
        if len > 0 && self.0[len - 1].0.get() == version.get() {
            let rewritten = self.0.pop();
            lighten(&mut self.1, rewritten.as_ref());
        }
        add_load(&mut self.1, value.as_ref());
        self.0.push((version, value));
    }

    /// Drops the versions no read at `horizon` or later can see: all but
    /// the newest at or before it. Says whether it dropped any. Every read
    /// at `horizon` or later sees what it saw before, the version that
    /// wrote the key last stays, and a history that was not empty stays so.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it cannot underflow"
    )]
    fn forget(&mut self, horizon: Version) -> (forgot: Forgot)
        requires
            old(self).ordered(),
        ensures
            final(self).ordered(),
            forall|at: int| at >= horizon.raw() ==> #[trigger] final(self).visible(at) == old(self).visible(at),
            final(self).entries().len() == 0 <==> old(self).entries().len() == 0,
            old(self).entries().len() > 0 ==> final(self).entries().last() == old(self).entries().last(),
    {
        let ghost before = self.0@;
        let kept = self.written(horizon);
        let dropped = if kept == 0 { 0 } else { kept - 1 };
        drop_front(&mut self.0, dropped, &mut self.1);
        proof {
            let after = self.0@;
            assert forall|at: int| at >= horizon.raw() implies #[trigger] self.visible(at) == old(self).visible(at) by {
                seen_partitions(before, at);
                let k = seen(before, at);
                if k < kept {
                    assert(before[k as int].0.raw() <= horizon.raw());
                }
                assert forall|i: int| 0 <= i < k - dropped implies #[trigger] after[i].0.raw() <= at by {
                    assert(after[i] == before[i + dropped]);
                }
                assert forall|i: int| k - dropped <= i < after.len() implies #[trigger] after[i].0.raw() > at by {
                    assert(after[i] == before[i + dropped]);
                }
                seen_is_counted(after, at, k - dropped);
            }
        }
        if dropped == 0 {
            Forgot::Nothing
        } else {
            Forgot::Some
        }
    }

    /// The oldest horizon at which forgetting changes these versions:
    /// where the second one was written, behind which the first is
    /// forgotten, or where a lone removal was, behind which the key goes.
    /// `None` when no horizon changes them: a lone value.
    #[verifier::external_body]
    fn due(&self) -> Option<Version> {
        match self.0.as_slice() {
            [(_, _), (second, _), ..] => Some(*second),
            [(removed, None)] => Some(*removed),
            [] | [(_, Some(_))] => None,
        }
    }

    /// Whether every readable version sees the key removed, so the key can
    /// go. A transaction that read it at a readable version cannot
    /// conflict with the removal either: the removal is not after it.
    #[expect(
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    fn is_gone(&self, horizon: Version) -> (gone: bool)
        requires
            self.ordered(),
        ensures
            gone ==> forall|at: int| at >= horizon.raw() ==> #[trigger] self.visible(at) matches Some((_, None)),
    {
        if self.0.len() != 1 {
            return false;
        }
        let (version, value) = &self.0[0];
        let gone = value.is_none() && version.get() <= horizon.get();
        proof {
            if gone {
                assert forall|at: int| at >= horizon.raw() implies #[trigger] self.visible(at) matches Some((_, None)) by {
                    seen_is_counted(self.0@, at, 1);
                }
            }
        }
        gone
    }

    /// Writes the versions.
    ///
    /// # Errors
    ///
    /// When `out` fails or there are too many versions, or a value is too
    /// long, for its prefix.
    #[verifier::external]
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for (version, value) in &self.0 {
            out.write_all(&version.get().to_le_bytes())?;
            match value {
                Some(value) => {
                    out.write_all(&[1])?;
                    put_bytes(out, value)?;
                }
                None => out.write_all(&[0])?,
            }
        }
        Ok(())
    }

    /// Reads versions [`Versions::encode`] wrote, none newer than
    /// `newest`.
    ///
    /// # Errors
    ///
    /// When the input ends early, a tag is unknown, or the versions are
    /// none, out of order or newer than `newest`.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let mut versions: Vec<(Version, Option<Vec<u8>>)> = Vec::new();
        for _ in 0..count {
            let version = Version::new(reader.read()?);
            let value = match reader.read::<u8>()? {
                0 => None,
                1 => Some(reader.bytes()?.to_vec()),
                other => return Err(DecodeError::Tag(other)),
            };
            let ordered = versions.last().is_none_or(|(last, _)| *last < version);
            if !ordered || version > newest {
                return Err(DecodeError::Invalid);
            }
            versions.push((version, value));
        }
        if versions.is_empty() {
            return Err(DecodeError::Invalid);
        }
        Ok(Self::holding(versions))
    }
}

/// `seen` counts the entries at or before `at` when they come first.
proof fn seen_is_counted(history: Seq<(Version, Option<Vec<u8>>)>, at: int, count: int)
    requires
        0 <= count <= history.len(),
        forall|i: int| 0 <= i < count ==> #[trigger] history[i].0.raw() <= at,
        forall|i: int| count <= i < history.len() ==> #[trigger] history[i].0.raw() > at,
    ensures
        seen(history, at) == count,
    decreases history.len(),
{
    if history.len() > 0 && count > 0 {
        let rest = history.drop_first();
        assert forall|i: int| 0 <= i < count - 1 implies #[trigger] rest[i].0.raw() <= at by {
            assert(rest[i] == history[i + 1]);
        }
        assert forall|i: int| count - 1 <= i < rest.len() implies #[trigger] rest[i].0.raw() > at by {
            assert(rest[i] == history[i + 1]);
        }
        seen_is_counted(rest, at, count - 1);
    }
}

/// In an ordered history, the entries `seen` counts come first.
proof fn seen_partitions(history: Seq<(Version, Option<Vec<u8>>)>, at: int)
    requires
        forall|i: int, j: int|
            0 <= i < j < history.len() ==> #[trigger] history[i].0.raw() < #[trigger] history[j].0.raw(),
    ensures
        0 <= seen(history, at) <= history.len(),
        forall|i: int| 0 <= i < seen(history, at) ==> #[trigger] history[i].0.raw() <= at,
        forall|i: int| seen(history, at) <= i < history.len() ==> #[trigger] history[i].0.raw() > at,
    decreases history.len(),
{
    if history.len() > 0 && history[0].0.raw() <= at {
        let rest = history.drop_first();
        assert forall|i: int, j: int| 0 <= i < j < rest.len() implies #[trigger] rest[i].0.raw() < #[trigger] rest[j].0.raw() by {
            assert(rest[i] == history[i + 1] && rest[j] == history[j + 1]);
        }
        seen_partitions(rest, at);
        assert forall|i: int| 0 <= i < seen(history, at) implies #[trigger] history[i].0.raw() <= at by {
            if i > 0 {
                assert(history[i] == rest[i - 1]);
            }
        }
        assert forall|i: int| seen(history, at) <= i < history.len() implies #[trigger] history[i].0.raw() > at by {
            assert(history[i] == rest[i - 1]);
        }
    } else if history.len() > 0 {
        assert forall|i: int| 0 <= i < history.len() implies #[trigger] history[i].0.raw() > at by {
            if i > 0 {
                assert(history[0].0.raw() < history[i].0.raw());
            }
        }
    }
}

/// Drops the first `count` entries of `entries`, keeping the rest in
/// order, and takes what they encode to off `load`. Trusted: it is
/// `Vec::drain`, which Verus has no specification of.
#[verifier::external_body]
fn drop_front(entries: &mut Vec<(Version, Option<Vec<u8>>)>, count: usize, load: &mut u64)
    requires
        count <= old(entries).len(),
    ensures
        final(entries)@ == old(entries)@.subrange(count as int, old(entries).len() as int),
{
    let dropped = Footprint::of_versions(entries.drain(..count).as_slice());
    *load = load.saturating_sub(dropped);
}

/// Takes what the version `entry` encodes to off `load`, if there is one.
/// Trusted: the load is outside what Verus proves of a history.
#[verifier::external_body]
fn lighten(load: &mut u64, entry: Option<&(Version, Option<Vec<u8>>)>) {
    if let Some((_, value)) = entry {
        *load = load.saturating_sub(Footprint::of_version(value.as_ref()));
    }
}

/// Adds what a version holding `value` encodes to to `load`. Trusted, as
/// [`lighten`].
#[verifier::external_body]
fn add_load(load: &mut u64, value: Option<&Vec<u8>>) {
    *load = load.saturating_add(Footprint::of_version(value));
}

/// Whether forgetting dropped any version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forgot {
    Nothing,
    Some,
}

} // verus!

/// The value `history` reads at `at`, lent when `history` is.
fn value_at(history: Cow<'_, Versions>, at: Version) -> Option<Cow<'_, [u8]>> {
    match history {
        Cow::Borrowed(history) => history.at(at).map(Cow::Borrowed),
        Cow::Owned(history) => history.at(at).map(|value| Cow::Owned(value.to_vec())),
    }
}

/// Forgets what `history` holds behind the horizon, if `forgetting` reaches it.
fn forget_reached(history: &mut Versions, forgetting: Forgetting) {
    if forgetting.reaches(history.due()) {
        let _forgot = history.forget(forgetting.horizon());
    }
}

/// Forgets what `history` holds behind the horizon as [`keeps`] does, if
/// `forgetting` reaches it, and says when what stays is due: see [`Due`].
fn sweeping(
    key: &[u8],
    history: &mut Versions,
    forgetting: Forgetting,
    noted: &mut impl FnMut(Noted<'_>),
) -> (Swept, Option<Version>) {
    if !forgetting.reaches(history.due()) {
        return (Swept::Same, history.due());
    }
    let horizon = forgetting.horizon();
    let swept = keeps(key, history, horizon, &mut |kept| noted(Noted::Key(kept)));
    let due = match swept {
        Swept::Gone => None,
        Swept::Same | Swept::Changed => history.due(),
    };
    (swept, due)
}

/// Forgets what `history` holds behind `horizon`, telling `noted` of
/// `key` if that changes it, and says whether the key stays.
fn keeps(
    key: &[u8],
    history: &mut Versions,
    horizon: Version,
    noted: &mut impl FnMut(&[u8]),
) -> Swept {
    let forgot = history.forget(horizon);
    if history.is_gone(horizon) {
        noted(key);
        Swept::Gone
    } else if forgot == Forgot::Some {
        noted(key);
        Swept::Changed
    } else {
        Swept::Same
    }
}

#[cfg(test)]
mod tests;
