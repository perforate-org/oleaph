//! What the errands of a shard's apps have its ledger do, and the timers of
//! those of the spaces that share it.

use std::ops::Bound::{self, Unbounded};

use oleaph_shard::Applied;
use oleaph_storage::{
    Abort, AppName, Call, Command, Deadline, FieldedState, Install, Letter, OutcallId, Outcalled,
    Outcome, Prefix, Unanswered, WriteBatch,
};

use super::beginning::{Begins as _, Begun};
use crate::rejection::{Fault, Undone};
use crate::replica::imports::moment;
use crate::replica::ledger::Ledger;
use crate::replica::ledger::brought::Shares as _;
use crate::replica::rules::apps::{self, Apps, Origin, Runs, Spent};
use crate::replica::rules::shared::timetable::{Appointment, Fired, Fires, again, put_off};
use crate::replica::rules::shared::{Quota, Tenant};

/// What came of a message an app here is sent.
pub(in crate::replica::ledger) enum Received {
    /// The call that delivers it ran, or cannot.
    Ran(Applied),
    /// It is not done yet.
    Halted,
    /// It is to wait, and there is no room for that: it is to come again.
    Full,
    /// It reaches other shards too: members are to run it across them.
    Apart,
}

impl Received {
    /// The call that delivers it cannot run, for `abort`.
    pub(in crate::replica::ledger) const fn refused(abort: Abort) -> Self {
        Self::Ran(Applied::Data(Outcome::Aborted(abort)))
    }

    /// Whether the call that delivers it ran, and reached keys that are not
    /// here.
    pub(in crate::replica::ledger) const fn is_beyond(&self) -> bool {
        matches!(
            self,
            Self::Ran(Applied::Data(Outcome::Aborted(Abort::Ungraphed)))
        )
    }
}

/// Has the shard's apps hear what came of what they asked for.
pub(in crate::replica::ledger) trait Tells {
    /// Makes `call` for `origin`, which delivers a message to an app whose first
    /// key is here, unless only members can, across the shards it reaches.
    /// `None` when the shard used every version there is.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn receive(&mut self, origin: Origin, call: &Call) -> Result<Option<Received>, Fault>;

    /// Hands `outcalled` to the handler that awaits it, here, or has the
    /// members run it across the shards its keys lie on. One that cannot run
    /// is dropped. `None` when the shard used every version there is.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn tell(&mut self, outcalled: Outcalled) -> Result<Option<()>, Fault>;

    /// What a daemon is told that brought `outcalled`, what came of a mail:
    /// its app has it now, or it is to try again. `None` when the shard used
    /// every version there is.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn tell_mailed(&mut self, outcalled: Outcalled) -> Result<Option<Outcome>, Fault>;
}

impl Tells for Ledger {
    fn receive(&mut self, origin: Origin, call: &Call) -> Result<Option<Received>, Fault> {
        if !call.fits(self.state.shard().keys()) {
            let kv = self.state.kv();
            let unmade = kv.resolve(call, kv.now())?.err();
            let unmade = unmade.or_else(|| (!self.proves()).then_some(Abort::Ungraphed));
            return Ok(Some(unmade.map_or(Received::Apart, Received::refused)));
        }
        let received = match self.begin(origin, (Command::Call(call.clone()), None))? {
            Begun::Came(applied) => Received::Ran(applied),
            Begun::Halted => Received::Halted,
            Begun::Full => Received::Full,
            Begun::Exhausted => return Ok(None),
        };
        Ok(Some(if received.is_beyond() && self.proves() {
            Received::Apart
        } else {
            received
        }))
    }

    fn tell(&mut self, outcalled: Outcalled) -> Result<Option<()>, Fault> {
        let id = outcalled.id();
        let Some(handler) = Apps::handing(self.state.kv(), &outcalled) else {
            return Ok(Some(()));
        };
        if self.apps.is_handling(id) {
            return Ok(Some(()));
        }
        let ran = if handler.fits(self.state.shard().keys()) {
            match self.begin(Origin::Answer(id), (Command::Call(handler), None))? {
                Begun::Came(Applied::Data(Outcome::Aborted(abort))) => Some(abort),
                Begun::Came(_) | Begun::Halted | Begun::Full => None,
                Begun::Exhausted => return Ok(None),
            }
        } else {
            Some(Abort::Ungraphed)
        };
        match ran {
            None => Ok(Some(())),
            Some(abort) if abort.is_passing() => Ok(Some(())),
            Some(Abort::Ungraphed) if self.proves() => {
                self.apps.owe(outcalled, moment(self.receipts.now()));
                Ok(Some(()))
            }
            Some(_) => Ok(self.write(Command::Outcalled(outcalled))?.map(drop)),
        }
    }

    fn tell_mailed(&mut self, outcalled: Outcalled) -> Result<Option<Outcome>, Fault> {
        let id = outcalled.id();
        if self.tell(outcalled)?.is_none() {
            return Ok(None);
        }
        Ok(Some(self.apps.mailed(self.state.kv(), id)))
    }
}

impl Runs for Ledger {
    fn carry_out(&mut self, command: Command) -> Result<Applied, Undone<Spent>> {
        if self.apps.rests() {
            return Err(Spent.into());
        }
        let applied = self.write(command).map_err(Undone::Fault)?;
        applied.ok_or_else(|| Spent.into())
    }

    fn hand(&mut self, outcalled: Outcalled) -> Result<(), Undone<Spent>> {
        if self.apps.rests() {
            return Err(Spent.into());
        }
        let told = self.tell(outcalled).map_err(Undone::Fault)?;
        told.ok_or_else(|| Spent.into())
    }

    fn deliver(&mut self, id: OutcallId, call: Box<Call>) -> Result<(), Undone<Spent>> {
        if self.apps.rests() {
            return Err(Spent.into());
        }
        let received = self
            .receive(Origin::Message(id), &call)
            .map_err(Undone::Fault)?;
        match received.ok_or(Spent)? {
            Received::Apart => {
                self.apps.owe_message(id, call);
                Ok(())
            }
            Received::Halted | Received::Full => Ok(()),
            Received::Ran(applied) => {
                let reply = apps::replied(applied);
                reply.map_or(Ok(()), |reply| self.hand(Outcalled::replied(id, reply)))
            }
        }
    }

    fn take_out(&mut self, app: AppName) -> Result<(), Undone<Spent>> {
        if self.state.kv().apps().any(|(name, _)| *name == app) {
            let _gone = self.carry_out(Command::Install(Install::Removal(app.clone())))?;
            self.apps.installed(self.state.kv(), None);
        }
        let _erased = self.carry_out(Command::Install(Install::Erasure(app.clone())))?;
        let area = app.area();
        let after = self
            .state
            .kv()
            .range(Bound::Included(&area), Unbounded)
            .next();
        let left = after
            .transpose()
            .map_err(|error| Undone::Fault(error.into()))?;
        if left.is_none_or(|(key, _)| !key.starts_with(&area)) {
            self.apps.forget(&app);
        }
        Ok(())
    }
}

/// Has the apps of the spaces that share a shard hear what came of their
/// messages.
pub(in crate::replica::ledger) trait Replies {
    /// Has the handler of a letter of `tenant`, which the shard held under that key,
    /// told what the call that delivered it came to, as `applied` says.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn reply(
        &mut self,
        tenant: Tenant,
        letter: (Vec<u8>, Letter),
        applied: Applied,
    ) -> Result<(), Fault>;
}

impl Replies for Ledger {
    fn reply(
        &mut self,
        tenant: Tenant,
        (key, letter): (Vec<u8>, Letter),
        applied: Applied,
    ) -> Result<(), Fault> {
        // What is no call, as a step of a rewriting is, replies nothing.
        let reply = apps::replied(applied).unwrap_or(Err(Unanswered::Refused));
        let outcalled = letter.outcalled(reply);
        // One too long to write down is dropped.
        let Ok(value) = letter.come_to(&outcalled) else {
            return Ok(());
        };
        let call = letter.handed(&outcalled);
        self.call(tenant, Fired::new((key, value), (call, None)))
    }
}

/// The moment the first timer that a shard holds in `state` is due at, if
/// spaces share it, as it has a `quota` for each.
pub(in crate::replica::ledger) fn first_timer(
    state: &FieldedState,
    quota: Option<Quota>,
) -> Option<Deadline> {
    let _shared = quota?;
    // One that cannot read its keys stops at the next height.
    let first = Appointment::first(state).ok()?;
    first.map(Appointment::at)
}

impl Fires for Ledger {
    fn held(&self) -> &FieldedState {
        self.state.kv()
    }

    fn rests(&self) -> bool {
        self.apps.rests()
    }

    fn admit(
        &mut self,
        call: &Command,
        length: usize,
    ) -> Result<Result<(), Option<Deadline>>, Fault> {
        let now = moment(self.receipts.now());
        if self.apps.holds_back(call).is_some() {
            return Ok(Err(Some(now.next())));
        }
        let Some(quota) = self.commands.quota() else {
            return Ok(Err(None));
        };
        let on = (self.state.kv(), now);
        let counted = self.spaces.charge(on, (quota, length), call)?;
        Ok(counted.map_err(|refused| again(&refused, now)))
    }

    fn write_down(&mut self, batch: WriteBatch) -> Result<(), Fault> {
        self.record(batch)
    }

    fn waits(&self, timer: (&Prefix, &[u8])) -> bool {
        self.apps.is_firing(timer)
    }

    fn waiting(&self, area: &Prefix) -> usize {
        self.apps.unfinished_of(area)
    }

    fn call(&mut self, tenant: Tenant, fired: Fired) -> Result<(), Fault> {
        let ((key, value), (call, letter)) = fired.into_parts();
        let begun = self.begin(Origin::Timer(key.clone()), (call, None))?;
        self.burn(tenant)?;
        let again = WriteBatch::new().put(key.clone(), value);
        let later = moment(self.receipts.now()).next();
        match (begun, letter) {
            (Begun::Halted, _) => self.record(again),
            (Begun::Full, _) => put_off(self, (tenant, later), again),
            (Begun::Came(Applied::Data(Outcome::Aborted(abort))), _) if abort.is_passing() => {
                put_off(self, (tenant, later), again)
            }
            (Begun::Came(applied), Some(letter)) => self.reply(tenant, (key, letter), applied),
            (Begun::Came(_), None) | (Begun::Exhausted, _) => Ok(()),
        }
    }
}
