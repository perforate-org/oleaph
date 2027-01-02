//! How what gathered at a height applies.
//!
//! Commands of keys alone apply in several threads, and so do calls that ran
//! before their turn ([`Tried`]). Which of those did differs from member to
//! member, so what one gathers shows nowhere. That a call would come to
//! something else in its turn is found as they apply: then none of them
//! counts as applied, and they apply one after another.

use std::mem;
use std::sync::Arc;

use oleaph_crypto::Principal;
use oleaph_shard::Applied;
use oleaph_storage::{Call, Command, Outcome, Tried, Version};

use super::Waits;
use crate::order::{Asked, IngressId};
use crate::rejection::Fault;
use crate::replica::imports::moment;
use crate::replica::ledger::Ledger;
use crate::replica::ledger::telling;
use crate::replica::receipts::Receipt;
use crate::replica::rules::Wanted;
use crate::replica::rules::calls::may;
use crate::replica::rules::shared::Grown;
use crate::view::Time;

/// The fewest calls worth several threads: with fewer, parting the keys takes
/// as long as is won.
const FEW: usize = if cfg!(test) { 4 } else { 40 };

/// What gathers commands, and applies those that did.
pub(in crate::replica::ledger) trait Writing {
    /// Has the call that `wanted` is, which an ingress of the sender carries,
    /// that asks `asked`, wait to apply with others if it may: else it is
    /// given back, to apply in its turn. Those that wait may apply first.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn gather(
        &mut self,
        by: (IngressId, Time, Principal),
        wanted: Wanted,
        asked: &Asked,
    ) -> Result<Option<Wanted>, Fault>;

    /// Applies the commands that gathered, in several threads, as
    /// [`Ledger::write`] does one, and keeps their receipts: before anything
    /// that goes by what they did.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn write_gathered(&mut self) -> Result<(), Fault>;
}

/// The ways it does that.
trait Ways {
    /// Applies `waits` in several threads: gives them back, and nothing changed,
    /// if they are to apply in turn.
    fn write_beside(&mut self, waits: Vec<Waits>) -> Result<Vec<Waits>, Fault>;

    /// Applies `waits` one after another.
    fn write_in_turn(&mut self, waits: Vec<Waits>) -> Result<(), Fault>;

    /// Applies `one` at the version after the last: `None` when there is none
    /// left.
    fn write_next(&mut self, one: Waits) -> Result<Option<Applied>, Fault>;

    /// Notes what became of `call`, which was `tried`.
    fn hear(&mut self, call: (&Command, &Tried), applied: &Applied);
}

impl Writing for Ledger {
    fn gather(
        &mut self,
        (id, expiry, sender): (IngressId, Time, Principal),
        wanted: Wanted,
        asked: &Asked,
    ) -> Result<Option<Wanted>, Fault> {
        let Wanted::Own(Command::Call(call)) = wanted else {
            return Ok(Some(wanted));
        };
        if self.group.calls() >= FEW && self.tries.awaits(id) {
            // The others do not wait for it too.
            self.write_gathered()?;
        }
        let Some(tried) = self.tries.take(id) else {
            return Ok(Some(Wanted::Own(Command::Call(call))));
        };
        let now = moment(self.receipts.now());
        let credence = self.credence(asked).owing(self.state.shard(), &self.apps);
        let may_wait = self.state.may_apart(&call, (&tried, self.chances.chance()))
            && !self.apps.is_spent_after(self.group.burned())
            && may(&call, sender, |asks| {
                credence.takes(self.state.kv(), asks, (sender, now))
            })
            .is_ok();
        let version = if may_wait { self.allot() } else { None };
        let Some(version) = version else {
            self.tries.put(id, tried);
            return Ok(Some(Wanted::Own(Command::Call(call))));
        };
        if let Some(request) = call.proof() {
            self.callers.hear_user(&request.keys(), self.receipts.now());
        }
        self.group.add_tried((id, expiry), (version, call), tried);
        Ok(None)
    }

    fn write_gathered(&mut self) -> Result<(), Fault> {
        let calls = self.group.calls();
        let waits = self.group.take();
        if calls == 0 {
            let _none = self.write_beside(waits)?;
            return Ok(());
        }
        if calls < FEW || self.hands.get() == 1 || !self.group.lets() {
            return self.write_in_turn(waits);
        }
        let left = self.write_beside(waits)?;
        self.group.learn(&left);
        self.write_in_turn(left)
    }
}

impl Ways for Ledger {
    fn write_beside(&mut self, mut waits: Vec<Waits>) -> Result<Vec<Waits>, Fault> {
        let coming = if waits.iter().any(Waits::is_call) {
            waits.iter().map(Waits::coming).collect()
        } else {
            waits.iter_mut().map(Waits::leave).collect()
        };
        let now = moment(self.receipts.now());
        let mut notes = (mem::take(&mut self.touched), Grown::default());
        let on = (&mut self.state, self.hands, &mut self.done);
        let applied = telling::apply_apart(on, (now, coming), &mut notes);
        let grown;
        (self.touched, grown) = notes;
        self.spaces.grew(grown);
        let Some(applied) = applied? else {
            return Ok(waits);
        };
        for (one, became) in waits.iter().zip(&applied) {
            if let Some(tried) = &one.tried {
                self.hear((&one.command, tried), became);
            }
            let (id, expiry) = one.ingress;
            self.keep(id, expiry, &Receipt::of(became));
        }
        self.group.keep(applied);
        // That takes a while, and nobody has to wait for it.
        oleaph_hands::start(move || drop(waits));
        Ok(Vec::new())
    }

    fn write_in_turn(&mut self, waits: Vec<Waits>) -> Result<(), Fault> {
        let Some(first) = waits.first() else {
            return Ok(());
        };
        // Each takes the version it does in turn.
        self.taken = first.version.get().checked_sub(1).map(Version::new);
        let mut all = Vec::with_capacity(waits.len());
        for one in waits {
            let (id, expiry) = one.ingress;
            // There are as many versions as it took before.
            let Some(applied) = self.write_next(one)? else {
                break;
            };
            self.keep(id, expiry, &Receipt::of(&applied));
            all.push(applied);
        }
        self.group.keep(all);
        Ok(())
    }

    fn write_next(&mut self, one: Waits) -> Result<Option<Applied>, Fault> {
        if let Some(abort) = self.apps.holds_back(&one.command) {
            return Ok(Some(Applied::Data(Outcome::Aborted(abort))));
        }
        self.write_tried(one.command, one.tried.map(Arc::unwrap_or_clone))
    }

    fn hear(&mut self, (call, tried): (&Command, &Tried), applied: &Applied) {
        self.apps.burn(None, tried.burned());
        let Applied::Data(Outcome::Called { reply, .. }) = applied else {
            return;
        };
        self.apps.reply(None, reply.bytes().len());
        let app = call.call().and_then(Call::app_name);
        if let Some((app, entry)) = app.zip(tried.logged()) {
            self.apps.log((None, app), entry);
        }
    }
}
