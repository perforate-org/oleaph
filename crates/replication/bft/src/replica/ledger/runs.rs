//! What the errands of a shard's apps have its ledger do.

use oleaph_shard::Applied;
use oleaph_storage::{Call, Command, Deadline, OutcallId, Outcalled, Timer, WriteBatch};

use super::{Ledger, Received};
use crate::rejection::{Fault, Undone};
use crate::replica::imports::moment;
use crate::replica::rules::apps::{self, Runs, Spent};
use crate::replica::rules::shared::timetable::{self, Appointment};
use crate::replica::rules::shared::{Quota, Tenant};

/// The most timers of the apps of spaces that one height fires, however little
/// they burn: the rest wait for the next.
const TIMERS: usize = 256;

/// Those of the apps of the spaces that share the shard.
impl Ledger {
    /// Fires the timers of the apps of spaces that are due, the first first,
    /// as many as one height may.
    pub(super) fn run_timers(&mut self) -> Result<(), Fault> {
        let Some(quota) = self.commands.quota() else {
            return Ok(());
        };
        let now = moment(self.receipts.now());
        for _ in 0..TIMERS {
            let next = Appointment::first(self.state.kv())?;
            match next.filter(|next| next.at() <= now) {
                Some(due) if !self.apps.rests() => self.fire(due.tenant(), now, quota)?,
                _ => break,
            }
        }
        Ok(())
    }

    /// When the first of them is due, if there is one.
    pub(super) fn next_timer(&self) -> Option<Deadline> {
        let _is_shared = self.commands.quota()?;
        // One that cannot read its keys stops at the next height.
        let next = Appointment::first(self.state.kv()).ok()?;
        next.map(Appointment::at)
    }

    /// Fires the next timer of `tenant`, if it is due at `now` and `quota` lets
    /// its space call an app: it is gone then, whatever its call comes to. Else
    /// the shard looks again later.
    fn fire(&mut self, tenant: Tenant, now: Deadline, quota: Quota) -> Result<(), Fault> {
        let mut timers = self.state.kv().timers(&tenant.prefix(), 2)?.into_iter();
        let first = timers.next();
        let due = first.as_ref().map(Timer::due);
        let Some(timer) = first.filter(|timer| timer.due() <= now) else {
            return self.look_again(tenant, due);
        };
        let (key, length) = (timer.key().to_vec(), timer.length());
        let call = timer.into_call().map(Command::Call);
        if let Some(call) = &call {
            if self.apps.holds_back(call).is_some() {
                return self.look_again(tenant, Some(now.next()));
            }
            let on = (self.state.kv(), now);
            if let Err(refused) = self.spaces.charge(on, (quota, length), call)? {
                return self.look_again(tenant, timetable::again(&refused, now));
            }
        }
        let then = timers.next().map(|timer| timer.due());
        let gone = WriteBatch::new().delete(key);
        self.record(timetable::meet(self.state.kv(), (tenant, then), gone)?)?;
        if let Some(call) = call {
            let _came_to: Option<Applied> = self.write(call)?;
            self.count_burned(tenant)?;
        }
        Ok(())
    }

    /// Has the shard look at the timers of `tenant` at `at` next, or once
    /// something of it changed.
    fn look_again(&mut self, tenant: Tenant, at: Option<Deadline>) -> Result<(), Fault> {
        let batch = timetable::meet(self.state.kv(), (tenant, at), WriteBatch::new())?;
        self.record(batch)
    }

    /// Counts what the apps of `tenant` burned as a command ran.
    pub(super) fn count_burned(&mut self, tenant: Tenant) -> Result<(), Fault> {
        let fuel = self.apps.take_owed(&tenant.prefix());
        self.spaces.burn(self.state.kv(), (tenant, fuel))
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
        let received = self.receive(&call).map_err(Undone::Fault)?;
        match received.ok_or(Spent)? {
            Received::Apart => {
                self.apps.owe_message(id, call);
                Ok(())
            }
            Received::Ran(applied) => {
                let reply = apps::replied(applied);
                reply.map_or(Ok(()), |reply| self.hand(Outcalled::replied(id, reply)))
            }
        }
    }
}
