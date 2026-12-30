//! What the errands of a shard's apps have its ledger do.

use oleaph_shard::Applied;
use oleaph_storage::{Abort, Call, Command, OutcallId, Outcalled, Outcome};

use super::Ledger;
use crate::rejection::Undone;
use crate::replica::rules::apps::{self, Runs, Spent};

/// What came of a message an app here is sent.
pub(super) enum Received {
    /// The call that delivers it ran, or cannot.
    Ran(Applied),
    /// It reaches other shards too: members are to run it across them.
    Apart,
}

impl Received {
    /// The call that delivers it cannot run, for `abort`.
    pub(super) const fn refused(abort: Abort) -> Self {
        Self::Ran(Applied::Data(Outcome::Aborted(abort)))
    }

    /// Whether the call that delivers it ran, and reached keys that are not
    /// here.
    pub(super) const fn is_beyond(&self) -> bool {
        matches!(
            self,
            Self::Ran(Applied::Data(Outcome::Aborted(Abort::Ungraphed)))
        )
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
