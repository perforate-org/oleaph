//! What the errands of a shard's apps have its ledger do, and the timers of
//! those of the spaces that share it.

use std::ops::Bound::{self, Unbounded};

use oleaph_shard::Applied;
use oleaph_storage::{
    AppName, Call, Command, Deadline, FieldedState, Install, OutcallId, Outcalled, Replied,
    Unanswered, WriteBatch,
};

use super::{Ledger, Received};
use crate::rejection::{Fault, Undone};
use crate::replica::imports::moment;
use crate::replica::rules::apps::{self, Runs, Spent};
use crate::replica::rules::shared::timetable::{Appointment, Fires, again};
use crate::replica::rules::shared::{Quota, Tenant};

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

/// The moment the first timer that a shard holds in `state` is due at, if
/// spaces share it, as it has a `quota` for each.
pub(super) fn first_timer(state: &FieldedState, quota: Option<Quota>) -> Option<Deadline> {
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

    fn call(&mut self, tenant: Tenant, call: Command) -> Result<Replied, Fault> {
        let applied = self.write(call)?;
        self.count_burned(tenant)?;
        // No transaction prepares keys of a space that shares a shard, so
        // nothing is in the way of a delivery that would pass.
        let reply = applied.and_then(apps::replied);
        Ok(reply.unwrap_or(Err(Unanswered::Refused)))
    }
}
