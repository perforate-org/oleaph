//! A state's keys as a script that applies to it runs on them, and how
//! scripts apply: those of operations, and those of another language.

use std::borrow::Cow;
use std::ops::Bound;

use super::medium::is_ordered;
use super::{Keys, KvStateOn, Medium, Noted};
use crate::command::batch::{KvOp, WriteBatch};
use crate::command::call::{Call, Declared, Interpreted, Unread, interpreter};
use crate::command::script::{Holding, Script, Session};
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
    /// interpreter: its writes apply, with its body if it carries it,
    /// unless a prepared transaction holds a key it may touch, it touched
    /// a key of no name it declares, or it failed, when it writes only its
    /// body. A held key comes first, as for a [`Script`].
    pub(super) fn call(
        &mut self,
        version: Version,
        call: &Call,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Outcome, M::Error> {
        let Some(language) = interpreter() else {
            return Ok(Outcome::Aborted(Abort::Uninterpreted));
        };
        let mut holding = &*self;
        let script = match call.body() {
            Some(carried) => carried.to_vec(),
            None => match holding.held(&call.body_key())? {
                Some((kept, _lasting)) => kept,
                None => return Ok(Outcome::Aborted(Abort::Unscripted)),
            },
        };
        let mut declared = Declared::new(call, &mut holding);
        let keys: &mut (dyn Holding<Error = Unread> + Send) = &mut declared;
        let mut session = Session::new(self.clock.now(), keys);
        let interpreted = language.interpret(&script, call, &mut session);
        let batch = session.into_batch();
        let (failed, strayed) = declared.into_parts();
        if let Some(error) = failed {
            return Err(error);
        }
        let undeclared = batch
            .ops()
            .iter()
            .map(KvOp::key)
            .find(|key| !call.declares(key))
            .map(<[u8]>::to_vec);
        let (reply, mut writes) = match interpreted {
            Interpreted::Replied(reply) => (reply, batch),
            Interpreted::Failed(reply) => (reply, WriteBatch::new()),
        };
        if let Some(body) = call.body() {
            writes = writes.put(call.body_key(), body.to_vec());
        }
        if let Some(abort) = self.locks.conflict(&call.reads(), &writes) {
            return Ok(Outcome::Aborted(abort));
        }
        if let Some(key) = strayed.or(undeclared) {
            return Ok(Outcome::Aborted(Abort::Undeclared(key)));
        }
        if !writes.is_empty() {
            let _committed: Outcome = self.write(version, writes, noted)?;
        }
        Ok(Outcome::Called { at: version, reply })
    }
}
