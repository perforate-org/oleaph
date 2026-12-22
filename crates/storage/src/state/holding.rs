//! A state's keys as a script that applies to it runs on them, and how
//! scripts apply: those of operations, and those of another language, on
//! one shard or across several.

use std::borrow::Cow;
use std::ops::Bound;
use std::sync::Arc;

use super::medium::is_ordered;
use super::{Entry, Keys, KvStateOn, Medium, Noted, View};
use crate::command::Command;
use crate::command::batch::WriteBatch;
use crate::command::call::ahead::{Ahead, Scout};
use crate::command::call::{Call, Kept};
use crate::command::digest::Digest;
use crate::command::install::{AppName, Fuel, Grants, Writers};
use crate::command::install::{Curb, Destinations, Searchable};
use crate::command::kept::charge::OBJECTS;
use crate::command::kept::usage::{Spent, Usage};
use crate::command::outcall::{OutcallId, Outcalled, Sent};
use crate::command::script::{Holding, Script};
use crate::draft::KeyValue;
use crate::group::APPS;
use crate::lifetime::Lifetime;
use crate::outcome::{Abort, Outcome};
use crate::span::{End, Span};
use crate::version::Version;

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
        let mut keys = Vec::new();
        for record in self.histories(start, end) {
            let (key, history) = record?;
            if history.at(self.version).is_some() {
                keys.push(key.into_owned());
            }
        }
        Ok(keys)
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
        self.stored_range(start, end)
            .map(|record| record.map(|(key, _)| key.into_owned()))
            .collect()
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
}

impl<M> KvStateOn<M> {
    /// What `call` runs with here: the body of the Wasm component it
    /// runs if a call that ran here carried it or an app installed it,
    /// and for a call of an app, the version installed.
    ///
    /// # Errors
    ///
    /// [`Abort::Uninstalled`] when it calls an app not installed here,
    /// and [`Abort::Misdigested`] when it calls an app and carries a
    /// body.
    pub fn resolve(&self, call: &Call) -> Result<Kept, Abort> {
        self.procedures.resolve(call)
    }

    /// `call` as it runs on this shard, whose keys are `span`: the call
    /// of an app's HTTP handler also reaches the keys its app's grants
    /// open there.
    #[must_use]
    pub fn opened<'call>(&self, call: &'call Call, span: &Span) -> Cow<'call, Call> {
        self.procedures.opening(call, span)
    }

    /// Whether `command` writes where its writer may not: anywhere but
    /// through an app on a shard only apps may write, or in the space of
    /// an app installed here.
    pub(super) fn guards(&self, command: &Command) -> bool {
        let writes = match command {
            Command::Kv(batch) => batch,
            Command::Txn(transaction) => transaction.writes(),
            // A part a call of an app wrote is checked as the app's, as is
            // one the shard finds a call writes.
            Command::Prepare(prepare) if prepare.part().writer().is_some() => return false,
            Command::Prepare(prepare) => prepare.transaction().writes(),
            Command::Ahead(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Script(_)
            | Command::Call(_)
            | Command::Install(_)
            | Command::Outcalled(_)
            | Command::Graph(_)
            | Command::Tick => return false,
        };
        self.procedures.guards(writes)
    }

    /// The body of the Wasm component of `digest`, if a call that ran here
    /// carried it or this process has it as an app's.
    #[must_use]
    pub fn procedure(&self, digest: Digest) -> Option<Arc<[u8]>> {
        self.procedures.get(digest)
    }

    /// The apps installed here, each with the digest of its version.
    pub fn apps(&self) -> impl Iterator<Item = (&AppName, Digest)> {
        self.procedures.apps()
    }

    /// The apps granted keys outside their spaces here, each with what it
    /// may reach.
    pub fn grants(&self) -> impl Iterator<Item = (&AppName, &Grants)> {
        self.procedures.grants()
    }

    /// The apps installed here that spent more than their namespace lets
    /// them, each with what curbs it.
    pub fn curbs(&self) -> impl Iterator<Item = (&AppName, Curb)> {
        self.procedures.curbs()
    }

    /// How much fuel a call may burn here.
    #[must_use]
    pub const fn fuel(&self) -> Fuel {
        self.procedures.fuel()
    }

    /// Where the apps here may call out to.
    #[must_use]
    pub const fn destinations(&self) -> &Destinations {
        self.procedures.destinations()
    }

    /// Whether replicas index the values here for search.
    #[must_use]
    pub const fn searchable(&self) -> Searchable {
        self.procedures.searchable()
    }

    /// Who may write the keys here.
    #[must_use]
    pub const fn writers(&self) -> Writers {
        self.procedures.writers()
    }
}

impl<M: Medium> KvStateOn<M> {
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

    /// Runs `call` at `version` on the newest values, with the process's
    /// interpreter: its writes apply, with its body if it carries it
    /// (among the keys for a script, beside them for a Wasm component),
    /// unless a prepared transaction holds a key it may touch, it touched
    /// a key of no name it declares, or it failed, when it writes only its
    /// body. A held key comes first, as for a [`Script`].
    pub(super) fn call(
        &mut self,
        version: Version,
        call: &Call,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        match self.procedures.admit(call, self.clock.now()) {
            Ok(None) => {}
            Ok(Some((at, reply))) => return Ok(Outcome::Called { at, reply }),
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        }
        let kept = match self.procedures.resolve(call) {
            Ok(resolved) => resolved,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let mut holding = &*self;
        let ran = match call.run(self.clock.now(), &mut holding, &kept)? {
            Ok(ran) => ran,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let burned = ran.burned();
        noted(Noted::Burned(burned));
        let (reply, writes, asked, strayed) = ran.into_parts();
        if let Some(abort) = self.locks.conflict(&call.reads(), &writes) {
            return Ok(Outcome::Aborted(abort));
        }
        if let Some(key) = strayed {
            return Ok(Outcome::Aborted(Abort::Undeclared(key)));
        }
        let asks = !asked.is_empty();
        let published =
            match self
                .procedures
                .ran((version, self.clock.now()), call, (&reply, &writes), asked)
            {
                Ok(published) => published,
                Err(abort) => return Ok(Outcome::Aborted(abort)),
            };
        if let Some(app) = call.app_name() {
            self.procedures.burned(app, burned);
        }
        // What it asked for is named by its version, which no later call's
        // may be.
        if asks || !writes.is_empty() {
            let _committed: Outcome = self.write(version, writes, noted)?;
        }
        if let Some(app) = call.app_name() {
            for message in &published {
                noted(Noted::Published(app, message));
            }
        }
        Ok(Outcome::Called { at: version, reply })
    }

    /// Hands `outcalled` to the procedure that awaits it, at `version`. A
    /// procedure that meets a prepared transaction's keys awaits it still.
    pub(super) fn answer(
        &mut self,
        version: Version,
        outcalled: &Outcalled,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let sent = match self.procedures.answered(outcalled.id(), self.clock.now()) {
            Ok(sent) => sent,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let outcome = self.call(version, &Call::answering(outcalled, sent.clone()), noted)?;
        if let Outcome::Aborted(Abort::Held { .. } | Abort::Locked { .. }) = outcome {
            self.procedures.unanswered(outcalled.id(), sent);
        }
        Ok(outcome)
    }

    /// Runs the call of `ahead` on what its coordinator says it read, at
    /// `version`, and prepares this shard's part of what it wrote, as
    /// [`Prepare`](crate::Prepare) would, if the shard's keys hold what the
    /// coordinator says of them.
    pub(super) fn run_ahead(
        &mut self,
        version: Version,
        ahead: Ahead,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let id = ahead.id();
        if let Some(outcome) = self.settled(version, (id, ahead.deadline())) {
            return Ok(outcome);
        }
        if !ahead.now().is_near(self.clock.now()) {
            return Ok(Outcome::Aborted(Abort::Unfounded(id)));
        }
        let kept = match self.procedures.resolve(ahead.call()) {
            Ok(kept) if kept.digest() == Some(ahead.digest()) => kept,
            Ok(_) => return Ok(Outcome::Aborted(Abort::Reinstalled)),
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let app = ahead.call().app_name().cloned();
        let founded = ahead.run(&kept);
        let burned = founded.burned();
        noted(Noted::Burned(burned));
        let (prepare, read) = match founded.into_part() {
            Ok(part) => part,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        // A write since it read comes first: that is no lie.
        if let Err(abort) = self.check(version, prepare.transaction())? {
            return Ok(Outcome::Aborted(abort));
        }
        if !self.bears_out(&read)? {
            return Ok(Outcome::Aborted(Abort::Unfounded(id)));
        }
        let outcome = self.prepare(version, prepare)?;
        if let (Some(app), Outcome::Prepared(_)) = (app, &outcome) {
            self.procedures.burned(&app, burned);
        }
        Ok(outcome)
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

    /// What each app spent on the shard, in name order, for the apps that
    /// spent anything: see [`Spent`].
    pub fn usage(&self) -> impl Iterator<Item = (&AppName, Spent)> {
        self.procedures.usage()
    }

    /// The outcalls the shard awaits answers to, in the order they were
    /// asked for.
    pub fn outbox(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.procedures.outbox()
    }
}

/// Whether `held`, the entries of a span in order, are those `said` holds:
/// looks no further than the first that is not.
fn holds_just<'state, E>(
    held: impl Iterator<Item = Result<Entry<'state>, E>>,
    said: &[KeyValue],
) -> Result<bool, E> {
    let mut said = said.iter();
    for entry in held {
        let (key, value) = entry?;
        let alike = said.next().is_some_and(|(k, v)| *k == *key && *v == *value);
        if !alike {
            return Ok(false);
        }
    }
    Ok(said.next().is_none())
}

/// The bytes each app's space holds among `keys`, whose newest version is
/// `newest`, and those the catalog of objects charges each app: what a
/// half of a split counts.
pub(super) fn spaces_held<M: Medium>(keys: &M, newest: Version) -> Result<Usage, M::Error> {
    let mut usage = Usage::EMPTY;
    for prefix in [APPS, OBJECTS] {
        let past = End::past_prefix(prefix);
        for record in keys.range(Bound::Included(prefix), past.bound(), newest) {
            let (key, history) = record?;
            usage.wrote(&key, None, history.at(history.newest()));
        }
    }
    Ok(usage)
}
