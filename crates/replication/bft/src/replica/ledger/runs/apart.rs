//! Calls across shards that await the answers to requests to the web
//! (`specs/payments/apart.qnt`).
//!
//! Every shard that such a call touched holds its part as far as it came. The shard
//! of its first key is told to commit it, and shown that all others hold theirs:
//! then it has the requests sent, in place of committing anything. Nobody lets go
//! of the call until it is answered and was made again with that, which whoever
//! makes it has a while for.

use oleaph_shard::Applied;
use oleaph_storage::{
    Abort, Ahead, Call, Command, Deadline, Decide, Decision, Halting, Outcome, Prepare, Primary,
    TxnId,
};

use super::beginning::Begun;
use crate::order::IngressId;
use crate::rejection::Fault;
use crate::replica::imports::moment;
use crate::replica::ledger::{Ledger, Receipt};
use crate::replica::rules::apps::{Halted, Origin};
use crate::replica::rules::grounds;
use crate::replica::terms::Taking;
use crate::view::Time;

/// What a shard does for the calls across shards that await answers.
pub(in crate::replica::ledger) trait AsksApart {
    /// Why `command` is not to apply now, if it is not.
    fn held_back(&self, command: &Command) -> Option<Abort>;

    /// Has the requests sent of the call whose part `command` commits, if that
    /// stopped for some, as `ingress` asks, which expires then: what comes of
    /// that.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn ask_apart(
        &mut self,
        ingress: (IngressId, Time),
        command: &Command,
    ) -> Result<Option<Begun>, Fault>;

    /// Keeps what `halted` was answered, a call across shards, and tells whoever
    /// had it asked. Hands it back if it is none.
    fn told_apart(&mut self, halted: Halted) -> Option<Halted>;

    /// Keeps what `call` was answered, which was made for `origin` and may ask for
    /// more until `until`, as it reached keys that are not here, for whoever makes
    /// it across shards: whether that, or a member, is to. One that nothing says
    /// runs once would ask for the same again there.
    fn leaves_apart(&mut self, origin: &Origin, call: &Call, until: Deadline) -> bool;
}

/// The parts of [`AsksApart`].
trait Holds {
    /// Why the shard prepares no part of a transaction across shards for
    /// `command`: it could never tell how the transaction ended.
    fn unheard(&self, command: &Command) -> Option<Abort>;

    /// Why `ahead` is not prepared now.
    fn unowed(&self, ahead: &Ahead) -> Option<Abort>;

    /// Why `ahead` waits for another transaction of the same call, which whoever had
    /// it asked may still go on with: until when nobody else lets go of that.
    fn outdone(&self, ahead: &Ahead) -> Option<Abort>;

    /// Why `decide` lets go of nothing now: the keys are of a call that is to go
    /// on.
    fn held_on(&self, decide: &Decide) -> Option<Abort>;

    /// What the part of `txn` stopped for, if it did and the shard is shown what
    /// the others hold before it decides.
    fn halting(&self, txn: TxnId) -> Option<Halting>;
}

impl AsksApart for Ledger {
    fn held_back(&self, command: &Command) -> Option<Abort> {
        let of_apart = || {
            if let Command::Ahead(ahead) = command {
                self.unowed(ahead)
            } else if let Command::Decide(decide) = command {
                self.held_on(decide)
            } else if let Command::Call(call) = command {
                self.apps.asks(call).then_some(Abort::Crowded)
            } else {
                None
            }
        };
        self.unheard(command)
            .or_else(|| self.apps.holds_back(command))
            .or_else(of_apart)
    }

    fn ask_apart(
        &mut self,
        (id, expiry): (IngressId, Time),
        command: &Command,
    ) -> Result<Option<Begun>, Fault> {
        let Command::Decide(decide) = command else {
            return Ok(None);
        };
        let (Decision::Commit(_), Some(halting)) = (decide.decision(), self.halting(decide.id()))
        else {
            return Ok(None);
        };
        let Some(version) = self.allot() else {
            return Ok(Some(Begun::Exhausted));
        };
        let call = halting.call();
        if self.apps.asks_until(call).is_some() && self.apps.mishears(call) {
            // It was answered since, which whoever asks did not hear.
            return Ok(Some(Begun::aborted(Abort::Answered)));
        }
        // What can be asked for again holds nothing.
        let holds = (!halting.wanted().only_reads()).then_some(decide.id());
        let origin = Origin::Apart(id, expiry, holds);
        let now = moment(self.receipts.now());
        if let Err(abort) = self.apps.ask_apart(&halting, (origin, version, now)) {
            return Ok(Some(Begun::aborted(abort)));
        }
        if holds.is_none() {
            let (primary, deadline) = (decide.primary().clone(), decide.deadline());
            let lets_go = Decide::new(decide.id(), primary, deadline, Decision::Abort);
            let _aborted = self.write(Command::Decide(lets_go))?;
        }
        Ok(Some(Begun::Halted))
    }

    fn told_apart(&mut self, halted: Halted) -> Option<Halted> {
        let Origin::Apart(id, expiry, txn) = halted.origin() else {
            return Some(halted);
        };
        let now = moment(self.receipts.now());
        self.apps
            .hear_apart(halted.call(), (halted.until(), now), txn);
        let answered = Applied::Data(Outcome::Aborted(Abort::Answered));
        self.keep(id, expiry, &Receipt::of(&answered));
        None
    }

    fn leaves_apart(&mut self, origin: &Origin, call: &Call, until: Deadline) -> bool {
        match origin {
            Origin::Message(sent) | Origin::Brought(sent) => {
                let plain = call.clone().unanswered();
                self.apps.owe_message(*sent, Box::new(plain));
            }
            Origin::Ingress(..) | Origin::Answer(_) => {}
            Origin::Apart(..) | Origin::Timer(_) => return false,
        }
        let now = moment(self.receipts.now());
        self.apps.hear_apart(call.clone(), (until, now), None);
        self.apps.asks_until(call).is_some()
    }
}

impl Holds for Ledger {
    fn unheard(&self, command: &Command) -> Option<Abort> {
        let here = self.state.shard();
        let decides = command.decided_elsewhere(here.space(), here.keys())?;
        (!grounds::hears(&self.terms, decides)).then_some(Abort::Unheard(decides))
    }

    fn unowed(&self, ahead: &Ahead) -> Option<Abort> {
        let (here, call) = (self.state.shard(), ahead.call());
        let first = Primary::new(here.space(), call.home());
        if first.elsewhere(here.space(), here.keys()).is_some() {
            // It is shown what the shard of that key holds.
            return None;
        }
        let goes_on = ahead.turn() == 0 || self.apps.goes_on(call, ahead.id());
        let unfounded = (!goes_on).then_some(Abort::Unfounded(ahead.id()));
        let mishears = || self.apps.asks(call) || self.apps.mishears(call);
        unfounded
            .or_else(|| mishears().then_some(Abort::Crowded))
            .or_else(|| self.outdone(ahead))
    }

    fn outdone(&self, ahead: &Ahead) -> Option<Abort> {
        let (txn, until) = self.apps.holder(ahead.call())?;
        let prepared = self.state.kv().prepared(txn)?;
        (txn != ahead.id()).then(|| held(prepared, until))
    }

    fn held_on(&self, decide: &Decide) -> Option<Abort> {
        let prepared = self.state.kv().prepared(decide.id())?;
        let now = moment(self.receipts.now());
        let lets_go = decide.decision() == Decision::Abort;
        (lets_go && self.apps.holds(decide.id(), now)).then(|| held(prepared, prepared.deadline()))
    }

    fn halting(&self, txn: TxnId) -> Option<Halting> {
        let prepared = self.state.kv().prepared(txn)?;
        let is_shown = matches!(
            self.terms.taking(prepared.primary().space()),
            Taking::Proven(_)
        );
        prepared.halting().filter(|_| is_shown).cloned()
    }
}

/// That `prepared` is in the way, which anyone may let go of from `deadline` on.
fn held(prepared: &Prepare, deadline: Deadline) -> Abort {
    Abort::Held {
        by: prepared.id(),
        primary: prepared.primary().clone(),
        deadline,
    }
}
