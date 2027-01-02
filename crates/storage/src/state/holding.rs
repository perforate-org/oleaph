//! A state's keys as a script that applies to it runs on them, and how
//! scripts apply: those of operations, and those of another language, on
//! one shard or across several, in one thread or in several at once.

pub(super) mod charges;
mod lanes;
mod reading;
mod rewriting;
mod setup;
mod trial;

use std::borrow::Cow;
use std::io::{self, Write};
use std::mem;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Order, Reader};
use oleaph_crypto::Principal;
use oleaph_data::Format;
use oleaph_graph::Touched;
use oleaph_logs::Entry as LogEntry;

use self::charges::Charges;
pub use self::lanes::{Coming, Notes};
use self::rewriting::Turn;
use self::setup::Mark;
pub use self::trial::{Left, Trials, Tried};
use super::medium::leading;
use super::standing::{Fate, Lock, Sought};
use super::{Keys, KvStateOn, Medium, Noted, View};
use crate::across::{Deadline, Stamp};
use crate::command::Command;
use crate::command::ahead::Ahead;
use crate::command::app::AppName;
use crate::command::body::{Digest, Release};
use crate::command::call::{Call, Duty};
use crate::command::install::{Allowance, Config, Grants, Reads, Writers};
use crate::command::install::{
    Curb, DaemonName, Daemons, Destinations, Editions, Install, Pauses, Recording, Revision,
    Searchable, SignIns,
};
use crate::command::kept::area::asks::Asks;
use crate::command::kept::area::mails::{Mails, Posting};
use crate::command::kept::area::receipts::Receipts;
use crate::command::kept::area::requests::Inquiry;
use crate::command::kept::area::timers::{Timer, Timers};
use crate::command::kept::area::turns::Turns;
use crate::command::kept::area::{Installed, guarded};
use crate::command::kept::modules::Modules;
use crate::command::kept::rewriting::Rewriting;
use crate::command::kept::running::leaving::stays;
use crate::command::kept::running::{Kept, Ran};
use crate::command::kept::shadow::{Shadowing, Trying};
use crate::command::kept::usage::Spent;
use crate::command::outcall::cause::Cause;
use crate::command::outcall::journal::Told;
use crate::command::outcall::mail::{Mail, MailId, Mailed};
use crate::command::outcall::message::Delivery;
use crate::command::outcall::{OutcallId, Outcalled, Sent};
use crate::command::script::asked::Published;
use crate::command::script::{Graphing, Holding, Script};
use crate::command::two_phase::Part;
use crate::command::txn::{KeyRange, KvOp, WriteBatch, is_ordered};
use crate::group;
use crate::lifetime::Lifetime;
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::span::{End, Prefix, Span, Spans};
use crate::version::Version;

/// Whether a call may run, as [`KvStateOn::unmet`] says.
type Met = Result<Option<(Version, Interpreted)>, Abort>;

/// Where the keys of `holding` between `start` and `end` go on after the
/// first `skip`, if they do.
fn after<H: Holding>(
    holding: &mut H,
    start: Bound<&[u8]>,
    end: Bound<&[u8]>,
    skip: u64,
) -> Result<Option<Bound<Vec<u8>>>, H::Error> {
    if skip == 0 {
        return Ok(Some(start.map(<[u8]>::to_vec)));
    }
    Ok(holding.nth_between(start, end, skip)?.map(Bound::Included))
}

/// The newest version's keys, with what each holds: alive or not.
impl<M: Keys> Holding for &KvStateOn<M> {
    type Error = M::Error;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, M::Error> {
        self.stored(key)
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        self.some_between(start, end, 0, u64::MAX)
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, M::Error> {
        let found = self.keys.nth_holding(start, index, self.version)?;
        // Within the end as a range from just past the key would be.
        Ok(found
            .filter(|key| is_ordered(Bound::Excluded(key), end))
            .map(Cow::into_owned))
    }

    fn count_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, M::Error> {
        self.keys.holding(start, end, self.version)
    }

    fn some_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        let Some(from) = after(self, start, end, skip)? else {
            return Ok(Vec::new());
        };
        self.first_between(
            Order::Ascending,
            (from.as_ref().map(Vec::as_slice), end),
            take,
        )
    }

    fn first_between(
        &mut self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        take: u64,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        let range = KeyRange::new(start, end);
        leading(&self.keys, (order, range, take), self.version)
    }
}

/// The keys as of the view's version, with what each held: alive or not
/// at its moment.
impl<M: Keys> Holding for View<'_, M> {
    type Error = M::Error;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, M::Error> {
        self.stored(key)
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        self.some_between(start, end, 0, u64::MAX)
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, M::Error> {
        Ok(self.nth_stored(start, end, index)?.map(Cow::into_owned))
    }

    fn count_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, M::Error> {
        self.count_stored(start, end)
    }

    fn some_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        let Some(from) = after(self, start, end, skip)? else {
            return Ok(Vec::new());
        };
        self.first_between(
            Order::Ascending,
            (from.as_ref().map(Vec::as_slice), end),
            take,
        )
    }

    fn first_between(
        &mut self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        take: u64,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        self.first_stored(order, (start, end), take)
    }
}

impl<M> KvStateOn<M> {
    /// Writes what follows from the keys but takes reading them to find: a
    /// checkpoint holds it beside the head, for [`Self::remember`].
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode_found(&self, out: &mut impl Write) -> io::Result<()> {
        self.charges.encode(out)
    }

    /// Reads what [`Self::encode_found`] wrote of a state that held the same.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn remember(&mut self, found: &mut Reader<'_>) -> Result<(), DecodeError> {
        self.charges = Charges::decode(found)?;
        Ok(())
    }

    /// The locks of the parts prepared here that a read of the
    /// newest values of `sought` is to know of: one whose transaction
    /// committed already, which this shard has not been told, makes the
    /// read too old (`specs/glance`).
    pub fn beside(&self, sought: Sought<'_>) -> impl Iterator<Item = Lock> {
        let pending = self.locks.pending();
        pending
            .filter(move |prepare| sought.changes_with(prepare))
            .map(Lock::of)
    }

    /// The keys in `span` that the parts prepared here are to change, each
    /// with the lock on it.
    ///
    /// Unlike what [`KvStateOn::beside`] finds, no answer depends on it: it
    /// tells who is about to change them that it would be refused.
    pub fn locked(&self, span: &Span) -> impl Iterator<Item = (Vec<u8>, Lock)> {
        let pending = self.locks.pending();
        pending.flat_map(move |prepare| {
            let written = prepare.transaction().writes().ops().iter().map(KvOp::key);
            let within = written.filter(|key| span.contains(key));
            within.map(|key| (key.to_vec(), Lock::of(prepare)))
        })
    }

    /// What became of the transaction that holds `lock` on another shard,
    /// and is decided here.
    ///
    /// # Errors
    ///
    /// With what is in the way, when the decision may be on its way to
    /// another shard, with the span of the primary key.
    pub fn fate(&self, lock: &Lock) -> Result<Fate, Abort> {
        if let Some(decided) = self.locks.decided(lock.id()) {
            return Ok(Fate::Decided(decided));
        }
        if self.locks.is_prepared(lock.id()) {
            return Ok(Fate::Open);
        }
        if let Some(abort) = self.locks.gives(lock.primary().key()) {
            return Err(abort);
        }
        Ok(if self.locks.is_forgotten(lock.deadline()) {
            Fate::Forgotten
        } else {
            Fate::Open
        })
    }

    /// `call` as it runs on this shard, whose keys are `held`: the call
    /// of an app's HTTP handler also reaches the keys its app's grants
    /// open there.
    #[must_use]
    pub fn opened<'call>(&self, call: &'call Call, held: &Spans) -> Cow<'call, Call> {
        self.procedures.opening(call, held)
    }

    /// Whether `command` writes where its writer may not: anywhere but
    /// through an app on a shard only apps may write, or in the area of
    /// an app installed here.
    pub(super) fn guards(&self, command: &Command) -> bool {
        let writes = match command {
            Command::Kv(batch) => batch,
            Command::Txn(transaction) => transaction.writes(),
            Command::Prepare(prepare) => return self.guards_part(prepare.part()),
            // One that is all here is looked at as it is decided.
            Command::Whole(_)
            | Command::Ahead(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Script(_)
            | Command::Call(_)
            | Command::Install(_)
            | Command::Outcalled(_)
            | Command::Mailed(_)
            | Command::Graph(_)
            | Command::Hand(_)
            | Command::Tick => return false,
        };
        self.procedures.guards(writes)
    }

    /// Likewise, whether `part` does. One a call of an app wrote is checked
    /// as the app's, as is one the shard finds a call writes.
    pub(super) fn guards_part(&self, part: &Part) -> bool {
        part.writer().is_none() && self.procedures.guards(part.transaction().writes())
    }

    /// The body of the Wasm component of `digest`, if a call that ran here
    /// carried it or this process has it as an app's.
    #[must_use]
    pub fn procedure(&self, digest: Digest) -> Option<Arc<[u8]>> {
        self.procedures.get(digest)
    }

    /// The apps installed here, each with the versions of it kept.
    pub fn apps(&self) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.procedures.apps()
    }

    /// Whether the version of `digest`, which `app` keeps here, can run for some
    /// people beside the one that the others get: each has to read what the
    /// other writes.
    ///
    /// # Errors
    ///
    /// [`Abort::Outdated`] when it does not read all that the app may keep here,
    /// [`Abort::Parting`] when it cannot write the format of now, and why its
    /// formats cannot be told.
    pub fn fits_beside(&self, app: &AppName, digest: Digest) -> Result<(), Abort> {
        reading::beside(&self.procedures, app, digest)
    }

    /// The revision of the space's records that the apps installed here are
    /// as: none is of a version that they named only before.
    #[must_use]
    pub const fn revision(&self) -> Revision {
        self.procedures.revision()
    }

    /// This state, which gets the bodies of its apps from `source`, and not
    /// where its process does: `source` has one at once or not at all.
    #[must_use]
    pub fn reading_from(mut self, source: Arc<dyn Modules>) -> Self {
        self.procedures.read_from(source);
        self
    }

    /// The first body that a call here needed and the source that the state
    /// [reads from](Self::reading_from) did not have: the state is not what
    /// it was from that call on.
    #[must_use]
    pub fn lacked(&self) -> Option<Digest> {
        self.procedures.lacked()
    }

    /// What `app`, of an area or of the shard's own, answered HTTP requests in
    /// this process, which is no part of the state: another replica tells
    /// otherwise.
    #[must_use]
    pub fn told(&self, app: (Option<&Prefix>, &AppName)) -> Told {
        self.procedures.told(app)
    }

    /// The next request that an app answered in this process and that the
    /// version to replace the one that did is to be tried on, which is no
    /// part of the state either. It is told once.
    #[must_use]
    pub fn shadowing(&self) -> Option<Shadowing> {
        self.procedures.shadowing()
    }

    /// Notes that `reply` answered `call`, run with `kept`, as of `at`, away from the log, as
    /// the state does itself of those that go through it: another version may
    /// have to be tried on it, see [`KvStateOn::shadowing`].
    pub fn answered(&self, call: (&Call, &Kept), reply: &Interpreted, at: Deadline) {
        self.procedures.answered(call, reply, at);
    }

    /// The apps granted keys outside their areas here, each with what it
    /// may reach.
    pub fn grants(&self) -> impl Iterator<Item = (&AppName, &Grants)> {
        self.procedures.grants()
    }

    /// The apps whose setups are told anything here, each with what.
    pub fn configs(&self) -> impl Iterator<Item = (&AppName, &Config)> {
        self.procedures.configs()
    }

    /// How far the shard is with the values of `app` that may be in a format of
    /// before, if any may.
    #[must_use]
    pub fn rewriting(&self, app: &AppName) -> Option<&Rewriting> {
        self.procedures.rewriting(app)
    }

    /// The apps whose values here may be in a format of before, each with how
    /// far the shard is with them.
    pub fn rewritings(&self) -> impl Iterator<Item = (&AppName, &Rewriting)> {
        self.procedures.rewritings()
    }

    /// The apps installed here that spent more than their space lets
    /// them, each with what curbs it.
    pub fn curbs(&self) -> impl Iterator<Item = (&AppName, Curb)> {
        self.procedures.curbs()
    }

    /// What nobody may ask each app for a while, for those with any such here.
    pub fn pauses(&self) -> impl Iterator<Item = (&AppName, &Pauses)> {
        self.procedures.pauses()
    }

    /// What nobody may ask `app` for a while.
    #[must_use]
    pub fn pauses_of(&self, app: &AppName) -> Pauses {
        self.procedures.pauses_of(app)
    }

    /// How many nodes answer the calls of `app` here that only read.
    #[must_use]
    pub fn reads(&self, app: &AppName) -> Reads {
        self.procedures.reads(app)
    }

    /// What a call may use here.
    #[must_use]
    pub const fn allowance(&self) -> Allowance {
        self.procedures.allowance()
    }

    /// Where the apps here may call out to.
    #[must_use]
    pub const fn destinations(&self) -> &Destinations {
        self.procedures.destinations()
    }

    /// The daemons of other spaces that may call the shard's apps.
    #[must_use]
    pub const fn outsiders(&self) -> &Daemons {
        self.procedures.outsiders()
    }

    /// The apps whose sign-ins the shard's apps take.
    #[must_use]
    pub const fn sign_ins(&self) -> &SignIns {
        self.procedures.sign_ins()
    }

    /// Whether a call that `cause` brought may run now: `None` when it may,
    /// or the version and reply of the call that it is again.
    ///
    /// # Errors
    ///
    /// As [`Procedures::unmet`](crate::command::kept::Procedures::unmet)
    /// says; and before that [`Abort::Held`] while a part prepared
    /// here is of a call the same brought: a message whose moment passed since
    /// may yet turn out to have been taken in time.
    pub(super) fn unmet(&self, cause: &Cause) -> Met {
        if let Some(held) = self.locks.meets(cause) {
            return Err(held);
        }
        self.procedures.unmet(cause, self.clock.now())
    }

    /// What the message of `delivery`, which the shard holds the first key of,
    /// came to at `now`: the reply of the call that took it, or that it came
    /// too late, as [`KvState::apply`](super::KvState::apply) of a call that
    /// delivers it says. `None` while that is open: it may still run, or a
    /// part prepared here is of a call that takes it.
    #[must_use]
    pub fn became(&self, delivery: Delivery, now: Deadline) -> Option<Outcome> {
        if self.locks.meets(&Cause::Message(delivery)).is_some() {
            return None;
        }
        match self.procedures.admit(delivery, now) {
            Ok(taken) => taken.map(|(at, reply)| {
                let at = Stamp::new(at, now);
                Outcome::Called {
                    at,
                    reply,
                    burned: 0,
                }
            }),
            Err(abort) => Some(Outcome::Aborted(abort)),
        }
    }

    /// What a call that runs once came to, as `command` makes it again, if the
    /// shard remembers: so the shard of its first key tells even once its
    /// other keys lie on others.
    #[must_use]
    pub fn recalled(&self, command: &Command) -> Option<Outcome> {
        let Command::Call(call) = command else {
            return None;
        };
        self.replied(call)
    }

    /// What `call` came to when it ran before, if it runs once and the shard
    /// remembers.
    #[must_use]
    pub fn replied(&self, call: &Call) -> Option<Outcome> {
        let (at, reply) = self.procedures.recall(call.cause()?)?;
        let at = Stamp::new(at, self.clock.now());
        Some(Outcome::Called {
            at,
            reply,
            burned: 0,
        })
    }

    /// What becomes of `call`, which runs once, as [`KvState::apply`](super::KvState::apply)
    /// says of it now whatever it does: what it came to, or why it cannot run.
    /// `None` while it may run.
    #[must_use]
    pub fn comes_to(&self, call: &Call) -> Option<Outcome> {
        match self.unmet(call.cause()?) {
            Ok(None) => None,
            Ok(Some((at, reply))) => Some(Outcome::Called {
                at: Stamp::new(at, self.clock.now()),
                reply,
                burned: 0,
            }),
            Err(abort) => Some(Outcome::Aborted(abort)),
        }
    }

    /// Whether `call`, which runs once, ran, as far as the shard remembers.
    #[must_use]
    pub fn has_run(&self, call: &Call) -> bool {
        let brought = call.cause();
        brought.is_some_and(|cause| self.procedures.recall(cause).is_some())
    }

    /// Whether replicas index the values here for search.
    #[must_use]
    pub const fn searchable(&self) -> Searchable {
        self.procedures.searchable()
    }

    /// Whether replicas keep what each write here changed.
    #[must_use]
    pub const fn recording(&self) -> Recording {
        self.procedures.recording()
    }

    /// Who may write the keys here.
    #[must_use]
    pub const fn writers(&self) -> Writers {
        self.procedures.writers()
    }
}

/// The same as [`KvStateOn::fits_beside`], of an app of `apps`, those of an area.
///
/// # Errors
///
/// As there.
pub fn fits_in_area(apps: &Installed, app: &AppName, digest: Digest) -> Result<(), Abort> {
    reading::beside(apps.procedures(), app, digest)
}

impl<M: Medium> KvStateOn<M> {
    /// What `call` runs with here: the body of the Wasm component it
    /// runs if a call that ran here carried it or an app installed it,
    /// and for a call of an app, the version installed.
    ///
    /// # Errors
    ///
    /// When the medium fails. The inner error is [`Abort::Uninstalled`] when
    /// it calls an app not installed here, [`Abort::Paused`] when nobody may
    /// ask that of the app at `now`, and [`Abort::Misdigested`] when it
    /// calls an app and carries a body.
    pub fn resolve(&self, call: &Call, now: Deadline) -> Result<Result<Kept, Abort>, M::Error> {
        Ok(match call.place() {
            Some(area) => self.installed(area)?.into_procedures().resolve(call, now),
            None => self.procedures.resolve(call, now),
        })
    }

    /// The apps installed in `area`, rather than for the whole shard.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn installed(&self, area: &Prefix) -> Result<Installed, M::Error> {
        let record = self.latest().get(&Installed::key(area))?;
        Ok(Installed::read(area, record.as_deref()).noting_as(&self.procedures))
    }

    /// What to run `shadowing` with for it to be tried as `trying` says, or
    /// nothing when there is no more to be learnt from it.
    #[must_use]
    pub fn in_shadow(&self, shadowing: &Shadowing, trying: Trying) -> Option<Kept> {
        let Some(area) = shadowing.call().place() else {
            return self.procedures.in_shadow(shadowing, trying);
        };
        let apps = self.installed(area).ok()?.into_procedures();
        apps.in_shadow(shadowing, trying)
    }

    /// Whether a writer of `area` may ask `command` of its keys, as only their
    /// own calls change what the apps installed there keep.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn lets(&self, area: &Prefix, command: &Command) -> Result<bool, M::Error> {
        let mut changed = guarded(area, command).peekable();
        if changed.peek().is_none() {
            return Ok(true);
        }
        let apps = self.installed(area)?;
        Ok(!changed.any(|key| apps.keeps(key)))
    }

    /// Runs `script` at `version` on the newest values: its writes apply
    /// unless a prepared transaction holds one of its keys, a read of the
    /// keys it watches at their version does not stand, or an operation
    /// fails. A held key comes first: the script waits for the
    /// transaction even when it would fail on the value before it. A
    /// stale watch comes next: the client decided on what it read then.
    pub(super) fn run(
        &mut self,
        version: Version,
        script: &Script,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error>
    where
        M: Medium,
    {
        let effect = script.run(self.clock.now(), &mut &*self)?;
        let nothing = WriteBatch::new();
        let writes = effect.as_ref().map_or(&nothing, |(batch, _)| batch);
        if self.procedures.guards(writes) {
            return Ok(Outcome::Aborted(Abort::Guarded));
        }
        if let Some(abort) = self.locks.conflict(&script.reads(), writes) {
            return Ok(Outcome::Aborted(abort));
        }
        if let Some(watch) = script.watch()
            && let Err(stale) = self.validate(version, watch.at(), &watch.reads())?
        {
            return Ok(Outcome::Aborted(Abort::Watched(stale)));
        }
        let (batch, answers) = match effect {
            Ok(effect) => effect,
            Err(failure) => return Ok(Outcome::Aborted(Abort::Failed(failure))),
        };
        let _committed: Outcome = self.write(version, batch, noted)?;
        Ok(Outcome::Ran {
            at: version,
            answers,
        })
    }

    /// Makes the change `install` says at `version`, and runs the setup of the
    /// app that it installs if that is this shard's to do and never ran.
    ///
    /// The app takes calls here from then on. One whose setup fails is as it
    /// was before.
    pub(super) fn change_apps(
        &mut self,
        version: Version,
        install: Install,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        if let Install::Within { area, install } = install {
            return self.change_within(version, (&area, *install), graph, noted);
        }
        if let Install::Erasure(app) = install {
            return self.erase(version, app, noted);
        }
        if !self.procedures.meets(&install) {
            return Ok(Outcome::Aborted(Abort::Uninstalled));
        }
        if let Install::Rewriting(app) = &install {
            return self.rewrite((app, version), graph, noted);
        }
        if let Install::Format { app, with } = &install {
            let format = match reading::format_with(&self.procedures, app, *with) {
                Ok(format) => format,
                Err(abort) => return Ok(Outcome::Aborted(abort)),
            };
            self.procedures.write_in(app, format);
            return self.write(version, WriteBatch::new(), noted);
        }
        let turning = match reading::turning(&self.procedures, &install) {
            Ok(turning) => turning,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let ended = self.change_version(version, install, graph, noted)?;
        if let (Some((app, format)), Outcome::Committed(_)) = (turning, &ended) {
            self.procedures.write_in(&app, format);
        }
        Ok(ended)
    }

    /// Makes the change `install` says to the apps of `area`, as
    /// [`Self::change_apps`] does, and keeps the record of them in its keys.
    ///
    /// An area says there too which of them are to go on with their data. A
    /// step that something is in the way of changes nothing but the moment of
    /// the next.
    fn change_within(
        &mut self,
        version: Version,
        (area, install): (&Prefix, Install),
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let left_out = if let Install::Daemons(daemons) = &install {
            self.left_out(area, daemons)?
        } else {
            Vec::new()
        };
        let (ended, record, begun) = self.amid(area, |state| {
            let mut waiting = state.procedures.going_on();
            if let Install::Rewriting(app) = &install {
                // Its moment came: that is said no more.
                let _was = waiting.remove(app);
            }
            let ended = state.change_apps(version, install, graph, noted)?;
            let mut going_on = state.procedures.going_on();
            going_on.retain(|app| !waiting.contains(app));
            Ok((ended, state.procedures.record(), going_on))
        })?;
        let Ok(record) = record else {
            return Ok(Outcome::Aborted(Abort::Full));
        };
        if begun.is_empty() && matches!(ended, Outcome::Aborted(_)) {
            return Ok(ended);
        }
        let next = self.clock.now().next();
        let batch = begun.iter().fold(WriteBatch::new(), |batch, app| {
            Asks::of(area).go_on(batch, (app, next))
        });
        let batch = Timers::of(area).give_up(batch, left_out, next);
        self.write(version, batch.put(Installed::key(area), record), noted)
    }

    /// The mails that the apps of `area` sent daemons which are none of
    /// `daemons`, and await answers to, each with what its timer holds: the
    /// first that a change may give up at once.
    fn left_out(
        &self,
        area: &Prefix,
        daemons: &Daemons,
    ) -> Result<Vec<(Posting, Vec<u8>)>, M::Error> {
        let before = self.installed(area)?;
        let gone = before.outsiders().names();
        let gone = gone.filter(|name| daemons.principal(name).is_none());
        let mut found = Vec::new();
        for span in gone.filter_map(|daemon| area.span(&Posting::span(daemon, None)?)) {
            let most = Timers::GIVEN_UP.saturating_sub(found.len());
            let ends = (span.start().to_vec(), span.end().clone());
            for posting in self.first_of(ends, most, |(_, value)| Posting::read(value))? {
                let timer = self.get(&Timers::of(area).giving_up(&posting))?;
                found.extend(timer.map(|held| (posting, held.to_vec())));
            }
        }
        Ok(found)
    }

    /// Makes the change `install` says, as [`Self::change_apps`] does.
    fn change_version(
        &mut self,
        version: Version,
        install: Install,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        // All of an area is on the shard that has it.
        let held = graph.keys().filter(|_| !self.procedures.are_of_area());
        let Some(app) = setup::begun_by(&install, held).cloned() else {
            self.procedures.install(install);
            return self.write(version, WriteBatch::new(), noted);
        };
        let mark = self.procedures.place(group::setup_of(app.as_str()));
        let (begun, setup) = self.procedures.begin(app, install);
        let failed = if self.latest().get(&mark)?.is_none() {
            self.set_up(version, (setup, mark), graph, noted)?
        } else {
            let _committed: Outcome = self.write(version, WriteBatch::new(), noted)?;
            None
        };
        self.procedures.settle(begun, failed.as_ref());
        Ok(failed.map_or(Outcome::Committed(version), Outcome::Aborted))
    }

    /// Has `run` find the apps of `area` in place of the shard's.
    fn amid<T>(
        &mut self,
        area: &Prefix,
        run: impl FnOnce(&mut Self) -> Result<T, M::Error>,
    ) -> Result<T, M::Error> {
        let apps = self.installed(area)?.into_procedures();
        let own = mem::replace(&mut self.procedures, apps);
        let ran = run(self);
        self.procedures = own;
        ran
    }

    /// Runs `setup` at `version`, with the `mark` that it ran: why it did not,
    /// if it did not. An app with none gets its mark all the same, so that a
    /// setup it has later does not run over its data.
    fn set_up(
        &mut self,
        version: Version,
        (setup, mark): (Call, Vec<u8>),
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Option<Abort>, M::Error> {
        let call = match graph.keys() {
            Some(held) => self.opened(&setup, held).into_owned(),
            None => setup,
        };
        let ended = self.call(version, (call, None), graph, noted)?;
        let failed = setup::failed(ended);
        if failed != Some(Abort::Uninterpreted) {
            return Ok(failed);
        }
        // A process that runs no apps' components runs no setup either.
        let batch = WriteBatch::new().put(mark, Mark::new(Format::FIRST).bytes());
        let _committed: Outcome = self.write(version, batch, noted)?;
        Ok(None)
    }

    /// Runs `call` at `version` on the newest values, with the process's
    /// interpreter: its writes apply, with its body if it carries it
    /// (among the keys for a script, beside them for a Wasm component),
    /// unless a prepared transaction holds a key it may touch, it touched
    /// a key of no name it declares, or it failed, when it writes only its
    /// body. A held key comes first, as for a [`Script`]. One that was
    /// `tried` does not run again if that still tells what it comes to.
    pub(super) fn call(
        &mut self,
        version: Version,
        (call, tried): (Call, Option<Tried>),
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let area = call.place().filter(|_| !self.procedures.are_of_area());
        if let Some(area) = area.cloned() {
            // What it changes besides its keys, an area does not keep.
            return self.amid(&area, |state| {
                state.call(version, (call, tried), graph, noted)
            });
        }
        match call
            .cause()
            .map_or(Ok(Ok(None)), |cause| self.met(cause, version))?
        {
            Ok(None) => {}
            Ok(Some((at, reply))) => {
                let at = Stamp::new(at, self.clock.now());
                return Ok(Outcome::Called {
                    at,
                    reply,
                    burned: 0,
                });
            }
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        }
        let now = self.clock.now();
        let call = &call.placed(version, now);
        let kept = match self.procedures.resolve(call, now) {
            Ok(resolved) => resolved.drawing_from(call.chance_or(self.chance)),
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let mut holding = &*self;
        let known = match tried {
            Some(tried) => tried.come_to((call, now), &kept, (&mut holding, graph.keys()))?,
            None => None,
        };
        let ran = match known.map_or_else(
            || kept.run_beside(call, now, (&mut holding, &mut *graph)),
            |ran| Ok(Ok(ran)),
        )? {
            Ok(ran) => ran,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        self.take_in(version, (call, &kept, ran), graph, noted)
    }

    /// Makes at `version` the changes of `call`, which `ran` with `kept` on the
    /// keys as they are, and tells what became of it, as [`KvStateOn::call`] says.
    fn take_in(
        &mut self,
        version: Version,
        (call, kept, ran): (&Call, &Kept, Ran),
        graph: &(dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let taken = match self.admit_ran(version, (call, kept, ran), graph, noted)? {
            Ok(taken) => taken,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        if let Some(writes) = taken.writes {
            let _committed: Outcome = self.write(version, writes, noted)?;
        }
        if let Some(app) = call.app_name() {
            tell_left(app, (&taken.published, taken.logged.as_ref()), noted);
        }
        Ok(taken.outcome)
    }

    /// Takes in all of `call`, which `ran` with `kept` on the keys as they are,
    /// but what it writes: that is left to [write](Self::write) at `version`,
    /// with its outcome. The inner error is why it comes to nothing.
    pub(super) fn admit_ran(
        &mut self,
        version: Version,
        (call, kept, ran): (&Call, &Kept, Ran),
        graph: &(dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Result<Taken, Abort>, M::Error> {
        let now = self.clock.now();
        let burned = ran.burned();
        noted(Noted::Burned(burned));
        let mut reads = call.reads();
        ran.add_reads(&mut reads);
        let logged = ran.logged().cloned();
        let (reply, writes, asked, stopped) = ran.into_parts();
        let barred = self
            .locks
            .bars(&call.home(), (&reads, &writes), graph.touched());
        if let Some(abort) = barred {
            return Ok(Err(abort));
        }
        if let Some(abort) = stopped {
            return Ok(Err(abort));
        }
        // What it asks for is awaited where its handler runs.
        let by_app = call.app_name();
        if !by_app.is_none_or(|app| {
            // All of an area is on the shard that has it.
            self.procedures.are_of_area() || stays(app, &asked, graph.keys())
        }) {
            return Ok(Err(Abort::Ungraphed));
        }
        // A call that failed changes nothing.
        let touched = match reply {
            Interpreted::Replied(_) => graph.touched(),
            Interpreted::Failed(_) => &Touched::NONE,
        };
        let asks = !asked.is_empty();
        // Up to which format an app did now what each change does once.
        let done = match (call.duty(), &reply) {
            (Some(Duty::Setup), Interpreted::Replied(_)) => kept.release().map(Release::writing),
            (Some(Duty::Change), Interpreted::Replied(_)) => call.changes_to(),
            _ => None,
        };
        let (published, timers) = match self.procedures.ran(
            (version, self.clock.now()),
            call,
            (&reply, &writes, touched),
            asked,
        ) {
            Ok(left) => left,
            Err(abort) => return Ok(Err(abort)),
        };
        if let Some(app) = by_app {
            self.procedures.burned(app, burned);
        }
        let done = by_app.zip(done);
        let writes = match self.noting(writes, done, (call, &reply), (version, timers))? {
            Ok(written) => written,
            Err(abort) => return Ok(Err(abort)),
        };
        self.procedures.answered((call, kept), &reply, now);
        // What it asked for is named by its version, which no later call's
        // may be; what it changed in the graph, it changed at its version.
        let is_made = asks || !writes.is_empty() || !touched.is_read_only();
        Ok(Ok(Taken {
            writes: is_made.then_some(writes),
            published,
            logged,
            outcome: Outcome::Called {
                at: Stamp::new(version, now),
                reply,
                burned,
            },
        }))
    }

    /// `writes`, of `call`, which replied `reply`, with what else the shard
    /// notes among its keys: up to which format an app did now what each change
    /// does once, if it `did`, and of one of an area that it took a message, and
    /// the timers it set, and the messages and requests it sent, at a version.
    fn noting(
        &self,
        writes: WriteBatch,
        did: Option<(&AppName, Format)>,
        (call, reply): (&Call, &Interpreted),
        timers: (Version, Vec<Sent>),
    ) -> Result<Result<WriteBatch, Abort>, M::Error> {
        let writes = match did {
            Some((app, format)) => {
                let mark = self.procedures.place(group::setup_of(app.as_str()));
                writes.put(mark, Mark::new(format).bytes())
            }
            None => writes,
        };
        let taken = match self.procedures.receipts().zip(call.delivery()) {
            Some((receipts, delivery)) => receipts.note(writes, (delivery, reply)),
            None => self.heard(writes, (call, reply))?,
        };
        match (taken, self.procedures.asks()) {
            (Ok(noted), Some(asks)) => {
                let held = |key: &[u8]| Ok(self.latest().get(key)?.map(|held| held.to_vec()));
                let (at, asked) = timers;
                if !self.has_room(asks, &asked)? {
                    return Ok(Err(Abort::Overposted));
                }
                let asked = ((at, self.clock.now()), asked);
                asks.note(noted, asked, (self.outsiders(), held))
            }
            (taken, _) => Ok(taken),
        }
    }

    /// `writes`, of `call`, which replied `reply`, with that the apps of an area
    /// ran it, if a daemon made it.
    fn heard(
        &self,
        writes: WriteBatch,
        (call, reply): (&Call, &Interpreted),
    ) -> Result<Result<WriteBatch, Abort>, M::Error> {
        let (Some(turns), Some(Cause::Daemon(made))) = (self.procedures.turns(), call.cause())
        else {
            return Ok(Ok(writes));
        };
        let latest = self.latest().get(&turns.latest(made))?;
        let over = if Turns::is_over(made, latest.as_deref()) {
            let (first, end) = turns.replies(made);
            let kept = self.latest().range(Bound::Included(&first), end.bound());
            kept.map(|entry| entry.map(|(key, _)| key.into_owned()))
                .collect::<Result<_, _>>()?
        } else {
            Vec::new()
        };
        Ok(turns.note(writes, (made, reply), (latest.as_deref(), over)))
    }

    /// The next `most` timers to fire of those that the apps of `area` set, in
    /// their order.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn timers(&self, area: &Prefix, most: usize) -> Result<Vec<Timer>, M::Error> {
        let asks = Asks::of(area);
        let mut timers = Vec::new();
        for span in asks.timers() {
            timers.extend(self.first_of(span, most, |entry| asks.timer(entry))?);
        }
        timers.sort_by_key(Timer::due);
        timers.truncate(most);
        Ok(timers)
    }

    /// The one of those that `key`, one of the shard's, is of.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn timer(&self, area: &Prefix, key: &[u8]) -> Result<Option<Timer>, M::Error> {
        let held = self.get(key)?;
        Ok(held.and_then(|value| Asks::of(area).timer((key, &value))))
    }

    /// The first `most` requests to the web that the apps of `area` await
    /// answers to, in the order they were asked for.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn requests(&self, area: &Prefix, most: usize) -> Result<Vec<Inquiry>, M::Error> {
        let asks = Asks::of(area);
        self.first_of(asks.requests(), most, |entry| asks.request(entry))
    }

    /// The one of those that `key`, one of the shard's, is of.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn request(&self, area: &Prefix, key: &[u8]) -> Result<Option<Inquiry>, M::Error> {
        let held = self.get(key)?;
        Ok(held.and_then(|value| Asks::of(area).request((key, &value))))
    }

    /// What has the shard tell the app of `area` that sent the mail to `daemon`
    /// that `mailed` names, at `now`, what came of it: `None` when none awaits
    /// that.
    ///
    /// # Errors
    ///
    /// When the medium fails. The inner error is [`Abort::Full`] when it is too
    /// long to write down.
    pub fn mailed_within(
        &self,
        (area, daemon): (&Prefix, &DaemonName),
        mailed: Mailed,
        now: Deadline,
    ) -> Result<Result<Option<WriteBatch>, Abort>, M::Error> {
        let timers = Timers::of(area);
        let posting = self.get(&Mails::of(area).key(daemon, mailed.id()))?;
        let Some(posting) = posting.and_then(|value| Posting::read(&value)) else {
            return Ok(Ok(None));
        };
        let Some(held) = self.get(&timers.giving_up(&posting))? else {
            return Ok(Ok(None));
        };
        let answered = timers.answered((&posting, held.to_vec()), mailed, now);
        Ok(answered.map_err(|_too_long| Abort::Full))
    }

    /// The first `most` that `read` makes of what the keys in a span hold.
    fn first_of<T>(
        &self,
        (first, end): (Vec<u8>, End),
        most: usize,
        read: impl Fn((&[u8], &[u8])) -> Option<T>,
    ) -> Result<Vec<T>, M::Error> {
        let held = self.range(Bound::Included(&first), end.bound());
        let found = held.filter_map(|entry| {
            let read = entry.map(|(key, value)| read((&key, &value)));
            read.transpose()
        });
        found.take(most).collect()
    }

    /// Whether the area of `asks` may await answers to what `asked` has the web
    /// asked, beside what it does.
    fn has_room(&self, asks: Asks<'_>, asked: &[Sent]) -> Result<bool, M::Error> {
        let web = asked
            .iter()
            .filter(|sent| sent.outcall().request().is_some());
        let more = web.count();
        // One that asks for nothing need not be looked up.
        if more == 0 {
            return Ok(true);
        }
        let awaited = self.first_of(asks.requests(), Asks::MOST, |entry| asks.request(entry))?;
        Ok(awaited.len().saturating_add(more) <= Asks::MOST)
    }

    /// Whether nothing would be [in the way](KvStateOn::contends) of a call that
    /// only reads, whatever it read.
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.locks.is_clear()
    }

    /// What is in the way of `call`, which only read, `ran` so, and `touched`
    /// the graph so: a transaction prepared here changes what it read, and
    /// whether it commits is not known here yet.
    #[must_use]
    pub fn contends(&self, call: &Call, ran: &Ran, touched: &Touched) -> Option<Abort> {
        let mut reads = call.reads();
        ran.add_reads(&mut reads);
        let conflict = self.locks.conflict(&reads, &WriteBatch::new());
        conflict.or_else(|| self.locks.holds_touched(touched))
    }

    /// As [`KvStateOn::unmet`], of the apps of an area too, which say in its
    /// keys what they took: what such a call replied is told as of `version`.
    fn met(&self, cause: &Cause, version: Version) -> Result<Met, M::Error> {
        let procedures = &self.procedures;
        let taken = match (procedures.receipts(), procedures.turns(), cause) {
            (Some(receipts), _, Cause::Message(delivery)) => {
                let held = self.latest().get(&receipts.key(*delivery))?;
                Receipts::admit(*delivery, self.clock.now(), held.as_deref())
            }
            (_, Some(turns), Cause::Daemon(call)) => {
                let latest = self.latest().get(&turns.latest(call))?;
                let held = self.latest().get(&turns.reply(call))?;
                Turns::admit(call, latest.as_deref(), held.as_deref())
            }
            _ => return Ok(self.unmet(cause)),
        };
        Ok(taken.map(|taken| taken.map(|reply| (version, reply))))
    }

    /// Hands `outcalled` to the procedure that awaits it, at `version`. A
    /// procedure that meets a prepared transaction's keys awaits it still. One
    /// that may touch what the shard does not hold runs across shards or not
    /// at all, so here it is dropped.
    pub(super) fn answer(
        &mut self,
        version: Version,
        outcalled: &Outcalled,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let id = outcalled.id();
        let call = match self.procedures.awaiting(id, self.clock.now()) {
            Ok(sent) => Call::answering(outcalled, sent),
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let outcome = if graph.keys().is_none_or(|held| call.fits(held)) {
            self.call(version, (call, None), graph, noted)?
        } else {
            let met = self.unmet(&Cause::Answer(id)).err();
            Outcome::Aborted(met.unwrap_or(Abort::Ungraphed))
        };
        // One that cannot run, now or later, is not awaited for ever.
        if !matches!(&outcome, Outcome::Aborted(abort) if abort.is_passing()) {
            self.procedures.forget(id);
        }
        Ok(outcome)
    }

    /// Runs the call of `ahead` on what its coordinator says it read, at
    /// `version`, and prepares this shard's part of what it wrote, as
    /// [`Prepare`](crate::Prepare) would, if the shard's keys hold what the
    /// coordinator says of them. It takes the place of the part held for an
    /// earlier turn of its transaction, which is held on if this one is not
    /// prepared.
    pub(super) fn run_ahead(
        &mut self,
        version: Version,
        ahead: Ahead,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let id = ahead.id();
        let before = self.locks.lift(id, ahead.stands());
        let outcome = self.prepare_ahead(version, ahead, graph, noted);
        if let Some(before) = before
            && !matches!(outcome, Ok(Outcome::Prepared { .. }))
        {
            self.locks.restore(before);
        }
        outcome
    }

    /// [`Self::run_ahead`], where no part is held for an earlier turn.
    fn prepare_ahead(
        &mut self,
        version: Version,
        ahead: Ahead,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let id = ahead.id();
        if let Some(outcome) = self.locks.settled(version, (id, ahead.deadline())) {
            return Ok(outcome);
        }
        let app = ahead.call().app_name().cloned();
        let now = self.clock.now();
        let mut founded = ahead.run(now, |call| self.procedures.resolve(call, now));
        let burned = founded.burned();
        noted(Noted::Burned(burned));
        let logged = founded.take_logged();
        let (prepare, read) = match founded.into_part() {
            Ok(part) => part,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        // A write since it read comes first: that is no lie.
        if let Err(abort) = self.check(version, prepare.transaction())? {
            return Ok(Outcome::Aborted(abort));
        }
        if !self.latest().bears_out(&read)? {
            return Ok(Outcome::Aborted(Abort::Unfounded(id)));
        }
        let outcome = self.prepare(version, prepare, graph)?;
        if let (Some(app), Outcome::Prepared { .. }) = (app, &outcome) {
            self.procedures.burned(&app, burned);
            if let Some(entry) = &logged {
                noted(Noted::Logged(&app, entry));
            }
        }
        Ok(outcome)
    }

    /// Takes over what `giver`, all of whose keys the state just took, kept
    /// for its apps, which no handover carries: the bodies of its calls, the
    /// outcalls it awaited, the messages it took and the fuel its apps
    /// burned. The outcalls get ids of the version the keys came at; the
    /// messages they carry keep theirs.
    pub fn inherit(&mut self, giver: &Self) {
        self.procedures.join(giver.procedures.clone(), self.version);
    }

    /// What each app spent on the shard, in name order, for the apps that
    /// spent anything: see [`Spent`].
    pub fn usage(&self) -> impl Iterator<Item = (&AppName, Spent)> {
        self.procedures.usage()
    }

    /// Has `app` rewrite some of the values that may be in a format of
    /// before, if any are left and it did not stop at one.
    fn rewrite(
        &mut self,
        (app, version): (&AppName, Version),
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let state = (&self.latest(), &self.locks);
        let turn = match Turn::next(state, &self.procedures, app, graph.keys())? {
            Ok(Some(turn)) => turn,
            Ok(None) => return self.write(version, WriteBatch::new(), noted),
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let Some(call) = turn.call(&self.procedures) else {
            turn.done(&mut self.procedures, 0);
            return self.write(version, WriteBatch::new(), noted);
        };
        let (failed, burned) = self.have(&call, version, graph, noted)?;
        match failed {
            None => {
                match turn.missed(&self.latest(), &self.procedures)? {
                    None => turn.done(&mut self.procedures, burned),
                    Some(stopped) => self.procedures.faltered(app, 1, stopped),
                }
                Ok(Outcome::Committed(version))
            }
            Some(Abort::Unstarted(reason)) => {
                turn.failed(&mut self.procedures, reason);
                self.write(version, WriteBatch::new(), noted)
            }
            // This may pass.
            Some(abort) => Ok(Outcome::Aborted(abort)),
        }
    }

    /// Has an app do what `call` says at `version`: why it did not, if it did
    /// not, and the fuel that it burned.
    fn have(
        &mut self,
        call: &Call,
        version: Version,
        graph: &mut (dyn Graphing + Send),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<(Option<Abort>, u64), M::Error> {
        let call = graph
            .keys()
            .map_or_else(|| call.clone(), |held| self.opened(call, held).into_owned());
        let mut burned = 0;
        let ended = self.call(version, (call, None), graph, &mut |note| {
            if let Noted::Burned(fuel) = note {
                burned = fuel;
            }
            noted(note);
        })?;
        let failed = setup::failed(ended);
        if failed.is_none() {
            // What the shard knows of it changes, also when it wrote nothing.
            let _committed: Outcome = self.write(version, WriteBatch::new(), noted)?;
        }
        Ok((failed, burned))
    }

    /// The outcalls the shard awaits answers to, in the order they were
    /// asked for.
    pub fn outbox(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.procedures.outbox()
    }

    /// The daemons whose mailboxes may hold something that the shard's apps
    /// asked, or what came of it.
    pub fn asked_daemons(&self) -> impl Iterator<Item = &DaemonName> {
        self.procedures.daemons()
    }

    /// The outcall that is the mail `id`, if the shard awaits an answer to
    /// it, and the mail.
    #[must_use]
    pub fn posted(&self, id: MailId) -> Option<(OutcallId, &Mail)> {
        self.procedures.posted(id)
    }

    /// Whom a daemon signs as that `mail` is for, if the space lets it in.
    #[must_use]
    pub fn addressee(&self, mail: &Mail) -> Option<Principal> {
        mail.addressee(self.outsiders())
    }

    /// The outcall `id`, if it is a mail, as it is shown to its daemon: a
    /// [`Dispatch`](crate::Dispatch) as it encodes.
    #[must_use]
    pub fn dispatched(&self, id: OutcallId) -> Option<Vec<u8>> {
        let sent = self.awaited(id)?;
        sent.outcall().mail()?.shown(Call::handling(sent).home())
    }

    /// `mailed`, for the outcall that awaits it.
    ///
    /// # Errors
    ///
    /// [`Abort::Unawaited`] when none does.
    pub fn mailed(&self, mailed: Mailed) -> Result<Outcalled, Abort> {
        let (id, mail) = self.posted(mailed.id()).ok_or(Abort::Unawaited)?;
        Ok(mailed.outcalled(id, mail))
    }

    /// The outcall `id`, if the shard awaits an answer to it.
    #[must_use]
    pub fn awaited(&self, id: OutcallId) -> Option<&Sent> {
        self.procedures.awaited(id)
    }
}

/// What a call that ran leaves to do once it is taken in.
pub(super) struct Taken {
    /// What it writes, if its version is to be made.
    writes: Option<WriteBatch>,
    published: Vec<Published>,
    logged: Option<LogEntry>,
    outcome: Outcome,
}

/// Tells `noted` what a call of `app` `published`, and what it leaves to be
/// `logged`.
fn tell_left(
    app: &AppName,
    (published, logged): (&[Published], Option<&LogEntry>),
    noted: &mut impl FnMut(Noted<'_>),
) {
    for message in published {
        noted(Noted::Published(app, message));
    }
    if let Some(entry) = logged {
        noted(Noted::Logged(app, entry));
    }
}
