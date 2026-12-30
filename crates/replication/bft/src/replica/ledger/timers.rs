//! What the timers of the apps of the spaces that share a shard have its ledger
//! do.

use oleaph_storage::{Command, Deadline, FieldedState, Replied, Unanswered, WriteBatch};

use super::Ledger;
use crate::rejection::Fault;
use crate::replica::imports::moment;
use crate::replica::rules::apps::replied;
use crate::replica::rules::shared::timetable::{Appointment, Fires, again};
use crate::replica::rules::shared::{Quota, Tenant};

/// The moment the first of them that a shard holds in `state` is due at, if
/// spaces share it, as it has a `quota` for each.
pub(super) fn first(state: &FieldedState, quota: Option<Quota>) -> Option<Deadline> {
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
        let reply = applied.and_then(replied);
        Ok(reply.unwrap_or(Err(Unanswered::Refused)))
    }
}
