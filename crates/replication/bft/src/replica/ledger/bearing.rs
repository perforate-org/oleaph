//! How a ledger goes from one level to the next: by the change that ends an
//! epoch.

use crate::committee::Running;
use crate::committee::{Change, ChangeCertificate, Vouchers};
use crate::rejection::{Fault, Rejection};
use crate::replica::terms::Terms;

use super::Settled;

/// The release that a ledger's member runs, and how the epoch ended, if it just
/// did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Bearing {
    running: Running,
    /// The change that ended the epoch at the height applied last, if one did
    /// and nobody [took](Self::take_ended) it yet.
    ended: Option<Box<Change>>,
}

impl Bearing {
    /// That of a member that runs its release as `running` says.
    pub(super) const fn new(running: Running) -> Self {
        Self {
            running,
            ended: None,
        }
    }

    /// The release that the member runs.
    pub(super) const fn running(&self) -> Running {
        self.running
    }

    /// Checks that the member's release knows the level that `terms` are on.
    pub(super) fn follows(&self, terms: &Terms) -> Result<(), Fault> {
        Fault::ahead(self.running.release(), terms.course())
    }

    /// Begins a height by `terms`, if the release knows their level.
    pub(super) fn begin(&mut self, terms: &Terms) -> Result<(), Fault> {
        self.ended = None;
        self.follows(terms)
    }

    /// What becomes of `change`, of the committee that `vouchers` tell of: the
    /// first that the committee made ends its epoch, after this height.
    pub(super) fn end(&mut self, change: &ChangeCertificate, vouchers: &Vouchers) -> Settled {
        if self.ended.is_some() {
            return Settled::Refused(Rejection::Ended(vouchers.epoch()));
        }
        if let Err(rejection) = change.verify(vouchers) {
            return Settled::Refused(rejection);
        }
        self.ended = Some(Box::new(change.change().clone()));
        Settled::Change(change.epoch())
    }

    /// Has `terms` go on to the level that the change which ended the epoch at
    /// this height says, if one did: the next committee starts on it.
    pub(super) fn go_on(&self, terms: &mut Terms) -> Result<(), Fault> {
        let turn = self.ended.as_ref().and_then(|change| change.turn());
        if let Some(turn) = turn {
            terms.go_on(turn);
        }
        self.follows(terms)
    }

    /// The change that ended the epoch at the height applied last, if one did,
    /// once.
    pub(super) fn take_ended(&mut self) -> Option<Change> {
        self.ended.take().map(|change| *change)
    }
}
