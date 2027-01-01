//! The calls of a height, run before their turn on a ledger.

use std::num::NonZeroUsize;

use oleaph_storage::{Call, Deadline};

use super::{Hurry, Tries};
use crate::order::{Asked, Docket, Ingress, Order};
use crate::replica::imports::moment;
use crate::replica::ledger::Ledger;
use crate::replica::rules::Commands;
use crate::replica::rules::calls::may;
use crate::replica::rules::writers::Admit;
use crate::view::Time;

/// What runs the calls of a height before their turn.
pub(in crate::replica::ledger) trait Trying {
    /// Runs the calls that those of a height, in a block made at the time
    /// with them, ask of apps, on what the tries beside the hurry left, but
    /// those that they hold: nothing changes.
    fn try_calls(&self, height: (Time, &[&Docket]), earlier: (&Tries, Hurry)) -> Tries;

    /// Whether the call is likely to run at the moment beside it, its turn: the
    /// ingress that carries it, with what that asks, did not yet, and its
    /// sender may ask it.
    fn is_open_to(&self, by: (&Ingress, &Asked), turn: (&Call, Deadline)) -> bool;
}

impl Trying for Ledger {
    fn try_calls(
        &self,
        (time, dockets): (Time, &[&Docket]),
        (earlier, hurry): (&Tries, Hurry),
    ) -> Tries {
        if self.hands == NonZeroUsize::MIN || self.commands != Commands::KeyValue {
            return Tries::default();
        }
        let gists = dockets.iter().filter_map(|docket| {
            let gist = docket.read(&self.callers).ok()?;
            matches!(**gist, Order::Command(_) | Order::Batch(_)).then_some(gist)
        });
        let gists: Vec<_> = gists.collect();
        let spoken = gists.iter().filter_map(|gist| {
            let spoken = gist.spoken((self.state.shard(), &self.callers), time, &self.trust);
            spoken.ok()
        });
        let asks: Vec<_> = spoken
            .flatten()
            .filter(|(ingress, _)| !earlier.holds(ingress.id()))
            .filter_map(|(ingress, asked)| Some((ingress, asked, asked.call()?)))
            .filter(|(_, _, call)| !call.awaits_draw())
            .collect();
        let calls = asks.iter().map(|(ingress, _, call)| (ingress.id(), *call));
        let now = moment(self.receipts.now().max(time));
        let at = (now, self.chances.chance());
        let trials = self.state.kv().trials_after(at, earlier.left());
        let tries = Tries::of(&calls.collect::<Vec<_>>(), (self.hands, hurry), |place| {
            let (ingress, asked, call) = asks.get(place)?;
            let open = self.is_open_to((ingress, asked), (call, now));
            open.then(|| self.state.try_call(&trials, call))?
        });
        tries.leaving(trials.into_left())
    }

    fn is_open_to(
        &self,
        (ingress, asked): (&Ingress, &Asked),
        (call, now): (&Call, Deadline),
    ) -> bool {
        let sender = ingress.sender();
        let credence = self.credence(asked).owing(self.shard(), &self.apps);
        let vouched = |asks: &Call| credence.takes(self.state.kv(), asks, (sender, now));
        self.writers.admit(sender) != Admit::Forbidden
            && self.fresh(ingress).is_ok()
            && may(call, sender, vouched).is_ok()
    }
}
