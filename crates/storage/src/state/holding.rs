//! A state's keys as a script that applies to it runs on them, and how
//! scripts apply: those of operations, and those of another language.

use std::borrow::Cow;
use std::ops::Bound;

use super::medium::is_ordered;
use super::{Keys, KvStateOn, Medium, Noted};
use crate::command::Command;
use crate::command::batch::WriteBatch;
use crate::command::call::{Call, Digest, Kept};
use crate::command::install::{AppName, Fuel, Grants, Writers};
use crate::command::install::{Destinations, Searchable};
use crate::command::outcall::{OutcallId, Outcalled, Sent};
use crate::command::script::{Holding, Script};
use crate::lifetime::Lifetime;
use crate::outcome::{Abort, Outcome};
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
    pub fn resolve(&self, call: &Call) -> Result<Kept<'_>, Abort> {
        self.procedures.resolve(call)
    }

    /// Whether `command` writes where its writer may not: anywhere but
    /// through an app on a shard only apps may write, or in the space of
    /// an app installed here.
    pub(super) fn guards(&self, command: &Command) -> bool {
        let writes = match command {
            Command::Kv(batch) => batch,
            Command::Txn(transaction) => transaction.writes(),
            Command::Prepare(prepare) => prepare.transaction().writes(),
            Command::Decide(_)
            | Command::Collect(_)
            | Command::Script(_)
            | Command::Call(_)
            | Command::Install(_)
            | Command::Outcalled(_) => return false,
        };
        self.procedures.guards(writes)
    }

    /// The body of the Wasm component of `digest`, if a call that ran here
    /// carried it or an app installed it.
    #[must_use]
    pub fn procedure(&self, digest: Digest) -> Option<&[u8]> {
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
        let by_app = call.app_name().cloned();
        let kept = match self.procedures.resolve(call) {
            Ok(resolved) => resolved,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let mut holding = &*self;
        let ran = match call.run(self.clock.now(), &mut holding, kept)? {
            Ok(ran) => ran,
            Err(abort) => return Ok(Outcome::Aborted(abort)),
        };
        let keeps = ran.keeps().map(Box::<[u8]>::from);
        let (reply, writes, outcalls, strayed) = ran.into_parts();
        if let Some(abort) = self.locks.conflict(&call.reads(), &writes) {
            return Ok(Outcome::Aborted(abort));
        }
        if let Some(key) = strayed {
            return Ok(Outcome::Aborted(Abort::Undeclared(key)));
        }
        if self.procedures.oversteps(call, &writes) {
            return Ok(Outcome::Aborted(Abort::Ungranted));
        }
        // A call of an app writes only its own space: it declares no
        // other key.
        if by_app.is_none() && self.procedures.guards(&writes) {
            return Ok(Outcome::Aborted(Abort::Guarded));
        }
        match (by_app, outcalls.is_empty()) {
            (_, true) => {}
            (Some(app), false) => self.procedures.send(version, &app, outcalls),
            (None, false) => return Ok(Outcome::Aborted(Abort::Unanswerable)),
        }
        if let (Some(body), Some(digest)) = (keeps, call.digest()) {
            self.procedures.keep(digest, &body);
        }
        if !writes.is_empty() {
            let _committed: Outcome = self.write(version, writes, noted)?;
        }
        Ok(Outcome::Called { at: version, reply })
    }

    /// Hands `outcalled` to the procedure that awaits it, at `version`.
    pub(super) fn answer(
        &mut self,
        version: Version,
        outcalled: &Outcalled,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        self.procedures.answered(outcalled.id()).map_or_else(
            || Ok(Outcome::Aborted(Abort::Unawaited)),
            |sent| self.call(version, &Call::answering(outcalled, sent), noted),
        )
    }

    /// The outcalls the shard awaits answers to, in the order they were
    /// asked for.
    pub fn outbox(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.procedures.outbox()
    }
}
